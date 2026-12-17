//! Bounded-worker iterative directory walker streaming batches into SQLite.

use super::{interrupted, SnapshotWriter};
use crate::db::map_db_err;
use crate::exit::{Error, Result};
use crate::progress::Reporter;
use crate::scan::paths::{
    is_path_glob, matches_any_exclude, normalize_display_path, normalize_ext, to_os_open_path,
};
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::fs::{self, Metadata};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{mpsc, Condvar, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

const WORKER_COUNT: usize = 4;
const WRITER_QUEUE_CAPACITY: usize = 128;
pub(crate) const BATCH_COMMIT_ENTRIES: usize = 50_000;
pub(crate) const BATCH_COMMIT_INTERVAL: Duration = Duration::from_secs(2);

pub(crate) fn commit_due(ops: usize, since: Instant) -> bool {
    ops >= BATCH_COMMIT_ENTRIES || since.elapsed() >= BATCH_COMMIT_INTERVAL
}

/// Most non-Unicode names kept for the scan log; the rest are only counted.
pub(crate) const MAX_LOGGED_NAMES: usize = 50;

#[derive(Debug, Default, Clone)]
pub struct WalkStats {
    pub dirs: u64,
    pub files: u64,
    pub bytes: u64,
    pub denied: u64,
    pub skipped: u64,
    /// Cloud placeholder files (recall or offline attribute), counted with their logical size.
    pub placeholders: u64,
    /// Lossy forms of entries skipped because their names are not valid Unicode (capped).
    pub non_unicode: Vec<String>,
    /// How many entries were skipped for non-Unicode names, including those not listed.
    pub non_unicode_total: u64,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ScanFilter<'a> {
    pub globs: &'a [String],
    pub exact_dirs: &'a [PathBuf],
}

impl ScanFilter<'_> {
    pub(crate) fn excludes_exact(&self, path: &Path) -> bool {
        self.exact_dirs.iter().any(|p| same_path(p, path))
    }
}

#[cfg(windows)]
fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

#[cfg(not(windows))]
fn same_path(a: &Path, b: &Path) -> bool {
    a == b
}

#[derive(Debug)]
struct WorkItem {
    token: u64,
    parent_token: Option<u64>,
    path: PathBuf,
    name: String,
    depth: i32,
}

#[derive(Debug)]
struct FileEntry {
    name: String,
    size: i64,
    mtime: i64,
    ext: Option<String>,
}

struct WorkQueue {
    state: Mutex<QueueState>,
    cv: Condvar,
}

struct QueueState {
    queued: Vec<WorkItem>,
    active: usize,
    cancelled: bool,
}

struct ActiveWork<'a>(&'a WorkQueue);

impl Drop for ActiveWork<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().expect("work queue lock");
        state.active -= 1;
        if state.active == 0 && state.queued.is_empty() {
            self.0.cv.notify_all();
        }
    }
}

impl WorkQueue {
    fn new(root: WorkItem) -> Self {
        Self {
            state: Mutex::new(QueueState {
                queued: vec![root],
                active: 0,
                cancelled: false,
            }),
            cv: Condvar::new(),
        }
    }

    fn push_children(&self, children: Vec<WorkItem>) {
        if children.is_empty() {
            return;
        }
        let mut state = self.state.lock().expect("work queue lock");
        if !state.cancelled {
            if children.len() == 1 {
                self.cv.notify_one();
            } else {
                self.cv.notify_all();
            }
            state.queued.extend(children);
        }
    }

    fn pop(&self) -> Option<(WorkItem, ActiveWork<'_>)> {
        let mut state = self.state.lock().expect("work queue lock");
        loop {
            if state.cancelled {
                return None;
            }
            if let Some(item) = state.queued.pop() {
                state.active += 1;
                return Some((item, ActiveWork(self)));
            }
            if state.active == 0 {
                return None;
            }
            state = self.cv.wait(state).expect("work queue wait");
        }
    }

    fn cancel(&self) {
        let mut state = self.state.lock().expect("work queue lock");
        state.cancelled = true;
        state.queued.clear();
        self.cv.notify_all();
    }
}

pub fn walk_into_snapshot(
    conn: &mut Connection,
    snapshot_id: i64,
    root: &Path,
    filter: ScanFilter<'_>,
    progress: &mut Reporter,
) -> Result<WalkStats> {
    fs::symlink_metadata(to_os_open_path(root)).map_err(Error::io("stat scan root"))?;
    let root_name = root_name(root, &normalize_display_path(root));
    let ctx = WalkCtx {
        queue: WorkQueue::new(WorkItem {
            token: 1,
            parent_token: None,
            path: root.to_path_buf(),
            name: root_name,
            depth: 0,
        }),
        next_token: AtomicU64::new(2),
        non_unicode: Mutex::default(),
        filter,
        has_path_globs: filter.globs.iter().any(|p| is_path_glob(p)),
        root: root.to_path_buf(),
    };
    let (tx, rx) = mpsc::sync_channel(WRITER_QUEUE_CAPACITY);
    let mut stats = std::thread::scope(|scope| {
        for _ in 0..WORKER_COUNT {
            let (ctx, tx) = (&ctx, tx.clone());
            scope.spawn(move || ctx.work(&tx));
        }
        drop(tx);
        let result = consume_and_insert(conn, snapshot_id, rx, progress);
        if result.is_err() {
            ctx.queue.cancel();
        }
        result
    })?;
    (stats.non_unicode_total, stats.non_unicode) =
        ctx.non_unicode.into_inner().expect("non-unicode list");
    stats.non_unicode.sort();
    Ok(stats)
}

struct WalkCtx<'a> {
    queue: WorkQueue,
    next_token: AtomicU64,
    non_unicode: Mutex<(u64, Vec<String>)>,
    filter: ScanFilter<'a>,
    has_path_globs: bool,
    root: PathBuf,
}

fn root_unavailable(root: &Path) -> bool {
    match fs::metadata(to_os_open_path(root)) {
        Ok(meta) => !meta.is_dir(),
        Err(_) => true,
    }
}

fn root_lost(root: &Path) -> Error {
    Error::Input(format!(
        "scan root became unavailable during scan: {}",
        normalize_display_path(root)
    ))
}

impl WalkCtx<'_> {
    fn work(&self, tx: &mpsc::SyncSender<Result<DirBatch>>) {
        let worker = std::panic::catch_unwind(|| {
            while let Some((item, _active)) = self.queue.pop() {
                let (batch, children) = self.read(item)?;
                // The writer receives a parent before its children become available to workers.
                if tx.send(Ok(batch)).is_err() {
                    break;
                }
                self.queue.push_children(children);
            }
            Ok(())
        });
        let result = worker.unwrap_or_else(|_| {
            Err(Error::io("walk directory worker")(io::Error::other(
                "worker panicked",
            )))
        });
        if let Err(error) = result {
            self.queue.cancel();
            let _ = tx.send(Err(error));
        }
    }

    fn read(&self, item: WorkItem) -> Result<(DirBatch, Vec<WorkItem>)> {
        let open_path = to_os_open_path(&item.path);
        let mut batch = DirBatch {
            mtime: fs::symlink_metadata(&open_path)
                .ok()
                .and_then(|m| modified_epoch(&m)),
            item,
            files: Vec::new(),
            children: 0,
            denied: 0,
            skipped: 0,
            placeholders: 0,
        };
        let item = &batch.item;
        let read_dir = match fs::read_dir(&open_path) {
            Ok(rd) => rd,
            Err(e) => {
                if item.depth == 0 {
                    if e.kind() == ErrorKind::NotFound {
                        return Err(root_lost(&item.path));
                    }
                    return Err(Error::io("read scan root")(e));
                }
                match e.kind() {
                    ErrorKind::NotFound => {
                        // A vanished subtree is skipped, unless the scan root itself went away.
                        if root_unavailable(&self.root) {
                            return Err(root_lost(&self.root));
                        }
                        batch.skipped += 1;
                        return Ok((batch, Vec::new()));
                    }
                    ErrorKind::PermissionDenied => {
                        batch.denied += 1;
                        return Ok((batch, Vec::new()));
                    }
                    _ => {
                        if root_unavailable(&self.root) {
                            return Err(root_lost(&self.root));
                        }
                        batch.denied += 1;
                        return Ok((batch, Vec::new()));
                    }
                }
            }
        };

        let mut children = Vec::new();
        for entry_res in read_dir {
            if interrupted() {
                return Err(Error::Busy("scan interrupted".into()));
            }
            let Ok(entry) = entry_res else {
                batch.denied += 1;
                continue;
            };
            // Lossy names can collide with real names in the ledger.
            let entry_name = match entry.file_name().into_string() {
                Ok(name) => name,
                Err(raw) => {
                    batch.skipped += 1;
                    let mut names = self.non_unicode.lock().expect("non-unicode list");
                    names.0 += 1;
                    if names.1.len() < MAX_LOGGED_NAMES {
                        names.1.push(format!(
                            "{}{}{}",
                            normalize_display_path(&item.path),
                            std::path::MAIN_SEPARATOR,
                            raw.to_string_lossy()
                        ));
                    }
                    continue;
                }
            };
            let child_path = (self.has_path_globs || !self.filter.exact_dirs.is_empty())
                .then(|| item.path.join(&entry_name));
            let excluded = child_path
                .as_deref()
                .is_some_and(|p| self.filter.excludes_exact(p));
            if excluded
                || matches_any_exclude(
                    &entry_name,
                    &child_path
                        .as_deref()
                        .filter(|_| self.has_path_globs)
                        .map_or_else(String::new, normalize_display_path),
                    self.filter.globs,
                )
            {
                batch.skipped += 1;
                continue;
            }

            // Windows supplies the attributes in the directory listing. Unix reads link metadata.
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    // The entry was deleted after its directory was listed.
                    if root_unavailable(&self.root) {
                        return Err(root_lost(&self.root));
                    }
                    batch.skipped += 1;
                    continue;
                }
                Err(_) => {
                    if root_unavailable(&self.root) {
                        return Err(root_lost(&self.root));
                    }
                    batch.denied += 1;
                    continue;
                }
            };
            let attrs = attributes(&meta);
            let placeholder = !meta.is_dir() && super::paths::attrs_are_placeholder(attrs);
            if placeholder {
                batch.placeholders += 1;
            }
            // Store links with size zero and no extension.
            let link = !placeholder && (meta.file_type().is_symlink() || attrs & 0x0400 != 0);
            if meta.is_dir() && !link {
                let token = self.next_token.fetch_add(1, Relaxed);
                children.push(WorkItem {
                    token,
                    parent_token: Some(item.token),
                    path: child_path.unwrap_or_else(|| item.path.join(&entry_name)),
                    name: entry_name,
                    depth: item.depth + 1,
                });
            } else {
                let ext = (!link).then(|| normalize_ext(&entry_name)).flatten();
                batch.files.push(FileEntry {
                    name: entry_name,
                    size: if link { 0 } else { meta.len() as i64 },
                    mtime: modified_epoch(&meta).unwrap_or(0),
                    ext,
                });
            }
        }

        batch.children = children.len();
        Ok((batch, children))
    }
}

fn consume_and_insert(
    conn: &mut Connection,
    snapshot_id: i64,
    rx: mpsc::Receiver<Result<DirBatch>>,
    progress: &mut Reporter,
) -> Result<WalkStats> {
    let mut stats = WalkStats::default();
    let mut token_to_id: HashMap<u64, (i64, usize)> = HashMap::with_capacity(WRITER_QUEUE_CAPACITY);

    loop {
        if interrupted() {
            return Err(Error::Busy("scan interrupted".into()));
        }
        let tx = conn.transaction().map_err(map_db_err)?;
        let since = Instant::now();
        let mut ops = 0;
        let finished = {
            let mut writer = SnapshotWriter::new(&tx)?;
            loop {
                let Ok(batch) = rx.recv() else { break true };
                let batch = batch?;
                if interrupted() {
                    return Err(Error::Busy("scan interrupted".into()));
                }
                let parent_id = batch.item.parent_token.map(|token| {
                    let (id, remaining) = token_to_id
                        .get_mut(&token)
                        .expect("parent batch precedes its children");
                    let id = *id;
                    *remaining -= 1;
                    if *remaining == 0 {
                        token_to_id.remove(&token);
                    }
                    id
                });
                let dir_bytes: i64 = batch.files.iter().map(|f| f.size).sum();
                let dir_files = batch.files.len();
                let item = batch.item;
                let path = normalize_display_path(&item.path);
                let dir_id = writer.insert_dir(params![
                    snapshot_id,
                    parent_id,
                    path,
                    item.name,
                    item.depth,
                    batch.mtime,
                    dir_bytes,
                    dir_files as i64,
                ])?;
                if batch.children > 0 {
                    token_to_id.insert(item.token, (dir_id, batch.children));
                }
                for f in batch.files {
                    writer.insert_file(params![
                        snapshot_id,
                        dir_id,
                        f.name,
                        f.size,
                        f.mtime,
                        f.ext
                    ])?;
                }
                stats.denied += batch.denied;
                stats.skipped += batch.skipped;
                stats.placeholders += batch.placeholders;
                stats.dirs += 1;
                stats.files += dir_files as u64;
                stats.bytes += dir_bytes as u64;
                progress.tick(stats.files, stats.dirs, stats.bytes);
                ops += 1 + dir_files;
                if commit_due(ops, since) {
                    break false;
                }
            }
        };
        if interrupted() {
            return Err(Error::Busy("scan interrupted".into()));
        }
        progress.verify_lock()?;
        tx.commit().map_err(map_db_err)?;
        if finished {
            return Ok(stats);
        }
    }
}

#[derive(Debug)]
struct DirBatch {
    item: WorkItem,
    denied: u64,
    skipped: u64,
    placeholders: u64,
    mtime: Option<i64>,
    files: Vec<FileEntry>,
    children: usize,
}

pub(super) fn root_name(root: &Path, display: &str) -> String {
    root.file_name()
        .filter(|s| !s.is_empty())
        .map_or_else(|| display.to_owned(), |s| s.to_string_lossy().into_owned())
}

pub(super) fn modified_epoch(meta: &Metadata) -> Option<i64> {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
}

#[cfg(windows)]
fn attributes(meta: &Metadata) -> u32 {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes()
}

#[cfg(not(windows))]
fn attributes(_: &Metadata) -> u32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn work_queue_takes_descendants_before_older_siblings() {
        let item = |token, parent_token, depth| WorkItem {
            token,
            parent_token,
            path: PathBuf::new(),
            name: String::new(),
            depth,
        };
        let queue = WorkQueue::new(item(1, None, 0));
        let (root, _root_active) = queue.pop().unwrap();
        queue.push_children(vec![
            item(2, Some(root.token), 1),
            item(3, Some(root.token), 1),
        ]);

        let (child, _child_active) = queue.pop().unwrap();
        queue.push_children(vec![item(4, Some(child.token), 2)]);

        let (grandchild, _grandchild_active) = queue.pop().unwrap();
        assert_eq!(grandchild.parent_token, Some(child.token));
        assert_eq!(grandchild.depth, 2);
        assert_eq!(queue.pop().unwrap().0.depth, 1);
    }

    #[test]
    fn worker_unwind_releases_active_work() {
        let queue = Arc::new(WorkQueue::new(WorkItem {
            token: 1,
            parent_token: None,
            path: PathBuf::new(),
            name: String::new(),
            depth: 0,
        }));
        let (_item, active) = queue.pop().unwrap();
        let (done, finished) = mpsc::channel();
        let waiting_queue = Arc::clone(&queue);
        let waiter = std::thread::spawn(move || done.send(waiting_queue.pop().is_none()).unwrap());

        let panicked = std::panic::catch_unwind(move || {
            let _active = active;
            panic!("injected worker panic");
        });
        assert!(panicked.is_err());
        assert!(finished.recv_timeout(Duration::from_secs(5)).unwrap());
        waiter.join().unwrap();
    }
}
