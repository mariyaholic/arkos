//! Bounded-worker iterative directory walker streaming batches into SQLite.

use crate::db::map_db_err;
use crate::exit::{Error, Result};
use crate::progress::Reporter;
use crate::scan::paths::{
    is_path_glob, matches_any_exclude, normalize_display_path, normalize_ext, to_os_open_path,
};
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::fs::{self, Metadata};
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

/// Summary returned after streaming scan rows for a snapshot.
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

/// What the walk leaves out: name or path globs, and exact directories.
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

/// Walk `root` with bounded workers and stream entries into `conn` under `snapshot_id`.
pub fn walk_into_snapshot(
    conn: &mut Connection,
    snapshot_id: i64,
    root: &Path,
    filter: ScanFilter<'_>,
    progress: &mut Reporter,
) -> Result<WalkStats> {
    fs::symlink_metadata(to_os_open_path(root)).map_err(|source| Error::Io {
        context: "stat scan root",
        source,
    })?;
    let root_name = root
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| normalize_display_path(root));

    let ctx = WalkCtx {
        queue: WorkQueue::new(WorkItem {
            token: 1,
            parent_token: None,
            path: root.to_path_buf(),
            name: root_name,
            depth: 0,
        }),
        next_token: AtomicU64::new(2),
        denied: AtomicU64::new(0),
        placeholders: AtomicU64::new(0),
        skipped: AtomicU64::new(0),
        non_unicode: Mutex::default(),
        filter,
        has_path_globs: filter.globs.iter().any(|p| is_path_glob(p)),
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
    stats.denied = ctx.denied.into_inner();
    stats.skipped = ctx.skipped.into_inner();
    stats.placeholders = ctx.placeholders.into_inner();
    Ok(stats)
}

struct WalkCtx<'a> {
    queue: WorkQueue,
    next_token: AtomicU64,
    denied: AtomicU64,
    skipped: AtomicU64,
    placeholders: AtomicU64,
    non_unicode: Mutex<(u64, Vec<String>)>,
    filter: ScanFilter<'a>,
    has_path_globs: bool,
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
            Err(Error::Io {
                context: "walk directory worker",
                source: std::io::Error::other("worker panicked"),
            })
        });
        if let Err(error) = result {
            self.queue.cancel();
            let _ = tx.send(Err(error));
        }
    }

    fn read(&self, item: WorkItem) -> Result<(DirBatch, Vec<WorkItem>)> {
        let open_path = to_os_open_path(&item.path);
        let mut batch = DirBatch {
            token: item.token,
            parent_token: item.parent_token,
            path: normalize_display_path(&item.path),
            name: item.name,
            depth: item.depth,
            mtime: fs::symlink_metadata(&open_path)
                .ok()
                .and_then(|m| modified_epoch(&m)),
            files: Vec::new(),
            children: 0,
        };
        let read_dir = match fs::read_dir(&open_path) {
            Ok(rd) => rd,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotFound
                ) =>
            {
                self.denied.fetch_add(1, Relaxed);
                return Ok((batch, Vec::new()));
            }
            Err(source) => {
                return Err(Error::Io {
                    context: "read directory",
                    source,
                });
            }
        };

        let mut children = Vec::new();
        for entry_res in read_dir {
            let entry = match entry_res {
                Ok(e) => e,
                Err(_) => {
                    self.denied.fetch_add(1, Relaxed);
                    continue;
                }
            };
            // Lossy names can collide with real names in the ledger.
            let entry_name = match entry.file_name().into_string() {
                Ok(name) => name,
                Err(raw) => {
                    self.skipped.fetch_add(1, Relaxed);
                    let mut names = self.non_unicode.lock().expect("non-unicode list");
                    names.0 += 1;
                    if names.1.len() < MAX_LOGGED_NAMES {
                        names.1.push(format!(
                            "{}{}{}",
                            batch.path,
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
                self.skipped.fetch_add(1, Relaxed);
                continue;
            }

            // Windows supplies the attributes in the directory listing. Unix reads link metadata.
            let meta = match entry.metadata() {
                Ok(m) => m,
                Err(_) => {
                    self.denied.fetch_add(1, Relaxed);
                    continue;
                }
            };

            let placeholder = !meta.is_dir() && is_placeholder(&meta);
            if placeholder {
                self.placeholders.fetch_add(1, Relaxed);
            }
            // Store links with size zero and no extension.
            let link = !placeholder && is_reparse_or_symlink(&meta);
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
                let ext = if link {
                    None
                } else {
                    normalize_ext(&entry_name)
                };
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

pub(super) const INSERT_DIR: &str =
    "INSERT INTO arkos_dirs(snapshot_id, parent_id, path, name, depth, mtime, bytes, files)
     VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)";
pub(super) const INSERT_FILE: &str =
    "INSERT INTO arkos_files(snapshot_id, dir_id, name, size, mtime, ext) VALUES(?1, ?2, ?3, ?4, ?5, ?6)";

fn consume_and_insert(
    conn: &mut Connection,
    snapshot_id: i64,
    rx: mpsc::Receiver<Result<DirBatch>>,
    progress: &mut Reporter,
) -> Result<WalkStats> {
    let mut stats = WalkStats::default();
    let mut token_to_id = HashMap::<u64, (i64, usize)>::with_capacity(WRITER_QUEUE_CAPACITY);

    loop {
        let tx = conn.transaction().map_err(map_db_err)?;
        let since = Instant::now();
        let mut ops = 0;
        let finished = {
            let mut insert_dir = tx.prepare_cached(INSERT_DIR).map_err(map_db_err)?;
            let mut insert_file = tx.prepare_cached(INSERT_FILE).map_err(map_db_err)?;
            loop {
                let Ok(batch) = rx.recv() else { break true };
                let batch = batch?;
                let parent_id = batch.parent_token.map(|token| {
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
                insert_dir
                    .execute(params![
                        snapshot_id,
                        parent_id,
                        batch.path,
                        batch.name,
                        batch.depth,
                        batch.mtime,
                        dir_bytes,
                        dir_files as i64
                    ])
                    .map_err(map_db_err)?;
                let dir_id = tx.last_insert_rowid();
                if batch.children > 0 {
                    token_to_id.insert(batch.token, (dir_id, batch.children));
                }
                for f in batch.files {
                    insert_file
                        .execute(params![snapshot_id, dir_id, f.name, f.size, f.mtime, f.ext])
                        .map_err(map_db_err)?;
                }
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
        tx.commit().map_err(map_db_err)?;
        if finished {
            return Ok(stats);
        }
    }
}

#[derive(Debug)]
struct DirBatch {
    token: u64,
    parent_token: Option<u64>,
    path: String,
    name: String,
    depth: i32,
    mtime: Option<i64>,
    files: Vec<FileEntry>,
    children: usize,
}

pub(super) fn modified_epoch(meta: &Metadata) -> Option<i64> {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
}

#[cfg(windows)]
fn is_placeholder(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    crate::scan::paths::attrs_are_placeholder(meta.file_attributes())
}

#[cfg(not(windows))]
fn is_placeholder(_meta: &Metadata) -> bool {
    false
}

fn is_reparse_or_symlink(meta: &Metadata) -> bool {
    meta.file_type().is_symlink() || has_reparse_attr(meta)
}

#[cfg(windows)]
fn has_reparse_attr(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn has_reparse_attr(_meta: &Metadata) -> bool {
    false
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
