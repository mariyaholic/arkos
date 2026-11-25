//! Age and type heat for treemap tiles.
//!
//! A treemap shows a bounded set of folders (the "mapped" folders). Every file in the snapshot
//! belongs to the nearest mapped folder at or above it, so one pass over `arkos_files` gives each
//! mapped folder the bytes, the byte-weighted age and the bytes per file type of everything it
//! holds that no mapped subfolder shows. [`HeatMap::cumulative`] adds those up the mapped tree.

use crate::db::map_db_err;
use crate::exit::Result;
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};

/// A coarse file type, from the extension Arkos stores (lowercase, no dot).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TypeGroup {
    Video,
    Images,
    Audio,
    Archives,
    Documents,
    Code,
    Programs,
    #[default]
    Other,
}

impl TypeGroup {
    pub const ALL: [TypeGroup; 8] = [
        TypeGroup::Video,
        TypeGroup::Images,
        TypeGroup::Audio,
        TypeGroup::Archives,
        TypeGroup::Documents,
        TypeGroup::Code,
        TypeGroup::Programs,
        TypeGroup::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TypeGroup::Video => "Video",
            TypeGroup::Images => "Images",
            TypeGroup::Audio => "Audio",
            TypeGroup::Archives => "Archives and disk images",
            TypeGroup::Documents => "Documents",
            TypeGroup::Code => "Code and data",
            TypeGroup::Programs => "Programs",
            TypeGroup::Other => "Other",
        }
    }

    /// The short name used on the command line.
    pub fn key(self) -> &'static str {
        match self {
            TypeGroup::Video => "video",
            TypeGroup::Images => "images",
            TypeGroup::Audio => "audio",
            TypeGroup::Archives => "archives",
            TypeGroup::Documents => "documents",
            TypeGroup::Code => "code",
            TypeGroup::Programs => "programs",
            TypeGroup::Other => "other",
        }
    }

    fn index(self) -> usize {
        self as usize
    }

    pub fn from_ext(ext: Option<&str>) -> TypeGroup {
        let Some(ext) = ext else {
            return TypeGroup::Other;
        };
        match ext {
            "mp4" | "mkv" | "mov" | "avi" | "webm" | "wmv" | "m4v" | "flv" | "mpg" | "mpeg"
            | "ts" | "m2ts" | "vob" => TypeGroup::Video,
            "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "heic" | "heif" | "tif" | "tiff"
            | "raw" | "cr2" | "cr3" | "nef" | "arw" | "dng" | "psd" | "svg" | "ico" | "avif" => {
                TypeGroup::Images
            }
            "mp3" | "flac" | "wav" | "aac" | "ogg" | "opus" | "m4a" | "wma" | "aiff" | "alac" => {
                TypeGroup::Audio
            }
            "zip" | "7z" | "rar" | "gz" | "bz2" | "xz" | "zst" | "tar" | "tar.gz" | "tar.bz2"
            | "tar.xz" | "tar.zst" | "tar.lz" | "tar.lzma" | "tar.z" | "iso" | "img" | "vhd"
            | "vhdx" | "vmdk" | "qcow2" | "dmg" | "cab" => TypeGroup::Archives,
            "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "odp"
            | "txt" | "md" | "rtf" | "epub" | "csv" => TypeGroup::Documents,
            "rs" | "c" | "h" | "cpp" | "hpp" | "cs" | "py" | "js" | "mjs" | "ts.map" | "tsx"
            | "jsx" | "java" | "kt" | "go" | "rb" | "php" | "html" | "css" | "json" | "toml"
            | "yaml" | "yml" | "xml" | "sql" | "sqlite" | "db" | "lock" | "pdb" | "o" | "obj"
            | "rlib" | "rmeta" | "class" | "jar" | "pyc" | "wasm" => TypeGroup::Code,
            "exe" | "dll" | "msi" | "sys" | "so" | "dylib" | "appx" | "msix" | "pak" | "bin" => {
                TypeGroup::Programs
            }
            _ => TypeGroup::Other,
        }
    }
}

/// How the treemap colours its tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MapColor {
    /// Alternate shades by folder depth (no heat).
    #[default]
    Depth,
    /// Byte-weighted age of the files: recent in gold, old in the panel shade.
    Age,
    /// Share of the tile's bytes in one file type.
    Type(TypeGroup),
}

impl MapColor {
    /// Parse `depth`, `age`, or a type group key such as `video`.
    pub fn parse(value: &str) -> std::result::Result<MapColor, String> {
        let value = value.trim().to_ascii_lowercase();
        match value.as_str() {
            "depth" => Ok(MapColor::Depth),
            "age" => Ok(MapColor::Age),
            _ => TypeGroup::ALL
                .into_iter()
                .find(|group| group.key() == value)
                .map(MapColor::Type)
                .ok_or_else(|| {
                    let keys: Vec<&str> = TypeGroup::ALL.iter().map(|g| g.key()).collect();
                    format!(
                        "unknown treemap colour {value:?}; use depth, age, or one of {}",
                        keys.join(", ")
                    )
                }),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            MapColor::Depth => "Depth",
            MapColor::Age => "Age",
            MapColor::Type(group) => group.label(),
        }
    }

    pub fn needs_heat(self) -> bool {
        self != MapColor::Depth
    }

    /// Heat from 0 to 1 for a tile, or `None` when the tile holds no files.
    pub fn heat(self, tile: &TileHeat) -> Option<f64> {
        match self {
            MapColor::Depth => None,
            MapColor::Age => tile.mean_age_days().map(age_heat),
            MapColor::Type(group) => (tile.bytes > 0).then(|| tile.share(group)),
        }
    }
}

/// What one mapped folder holds, for colouring.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TileHeat {
    pub bytes: i64,
    /// Sum of `size * age in days`; divided by `bytes` it is the byte-weighted mean age.
    age_byte_days: f64,
    group_bytes: [i64; 8],
}

impl TileHeat {
    fn add_file(&mut self, size: i64, age_days: f64, group: TypeGroup) {
        self.bytes += size;
        self.age_byte_days += size as f64 * age_days;
        self.group_bytes[group.index()] += size;
    }

    fn add(&mut self, other: &TileHeat) {
        self.bytes += other.bytes;
        self.age_byte_days += other.age_byte_days;
        for (a, b) in self.group_bytes.iter_mut().zip(other.group_bytes) {
            *a += b;
        }
    }

    /// Byte-weighted mean age in days, or `None` when the tile holds no bytes.
    pub fn mean_age_days(&self) -> Option<f64> {
        (self.bytes > 0).then(|| self.age_byte_days / self.bytes as f64)
    }

    /// Share of the tile's bytes in `group`, from 0 to 1.
    pub fn share(&self, group: TypeGroup) -> f64 {
        if self.bytes <= 0 {
            return 0.0;
        }
        self.group_bytes[group.index()] as f64 / self.bytes as f64
    }
}

/// Heat from 0 (old) to 1 (new) for a byte-weighted mean age. Recent changes matter more than the
/// difference between three and four years, so the scale is logarithmic, flat past three years.
pub fn age_heat(mean_age_days: f64) -> f64 {
    const SPAN_DAYS: f64 = 3.0 * 365.0;
    let age = mean_age_days.clamp(0.0, SPAN_DAYS);
    1.0 - (1.0 + age).ln() / (1.0 + SPAN_DAYS).ln()
}

/// Per-folder heat for the mapped folders of one snapshot.
#[derive(Debug, Default)]
pub struct HeatMap {
    /// What each mapped folder holds outside its mapped subfolders.
    pub own: HashMap<i64, TileHeat>,
    /// What each mapped folder holds in total, its mapped subfolders included.
    pub cumulative: HashMap<i64, TileHeat>,
}

/// Build the heat for `mapped` (folder ids in `snapshot`, each with its parent id; the root's
/// parent is `None`). Ages are measured from the snapshot's start, so an old snapshot reads the
/// same way it did on the day it was taken.
pub fn heat_map(
    conn: &Connection,
    snapshot: i64,
    mapped: &[(i64, Option<i64>)],
) -> Result<HeatMap> {
    let started_at: i64 = conn
        .query_row(
            "SELECT started_at FROM arkos_snapshots WHERE id = ?1",
            [snapshot],
            |r| r.get(0),
        )
        .map_err(map_db_err)?;
    let mapped_ids: HashSet<i64> = mapped.iter().map(|(id, _)| *id).collect();

    // Nearest mapped folder at or above every folder of the snapshot.
    let mut parent: HashMap<i64, Option<i64>> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT id, parent_id FROM arkos_dirs WHERE snapshot_id = ?1")
            .map_err(map_db_err)?;
        let rows = stmt
            .query_map([snapshot], |r| Ok((r.get::<_, i64>(0)?, r.get(1)?)))
            .map_err(map_db_err)?;
        for row in rows {
            let (id, p) = row.map_err(map_db_err)?;
            parent.insert(id, p);
        }
    }
    let mut owner: HashMap<i64, Option<i64>> = HashMap::with_capacity(parent.len());
    let mut chain = Vec::new();
    for &start in parent.keys() {
        let mut at = Some(start);
        let found = loop {
            let Some(id) = at else { break None };
            if mapped_ids.contains(&id) {
                break Some(id);
            }
            if let Some(known) = owner.get(&id) {
                break *known;
            }
            chain.push(id);
            at = parent.get(&id).copied().flatten();
        };
        for id in chain.drain(..) {
            owner.insert(id, found);
        }
        owner.insert(start, found);
    }

    let mut own: HashMap<i64, TileHeat> = HashMap::with_capacity(mapped.len());
    let mut stmt = conn
        .prepare("SELECT dir_id, ext, size, mtime FROM arkos_files WHERE snapshot_id = ?1")
        .map_err(map_db_err)?;
    let mut rows = stmt.query([snapshot]).map_err(map_db_err)?;
    while let Some(row) = rows.next().map_err(map_db_err)? {
        let dir_id: i64 = row.get(0).map_err(map_db_err)?;
        let Some(Some(tile)) = owner.get(&dir_id) else {
            continue;
        };
        let ext: Option<String> = row.get(1).map_err(map_db_err)?;
        let size: i64 = row.get(2).map_err(map_db_err)?;
        let mtime: i64 = row.get(3).map_err(map_db_err)?;
        let age_days = (started_at - mtime).max(0) as f64 / 86_400.0;
        own.entry(*tile)
            .or_default()
            .add_file(size, age_days, TypeGroup::from_ext(ext.as_deref()));
    }

    // Children before parents: a mapped folder's depth order is not known here, so walk each
    // folder's own heat up through its mapped ancestors.
    let mapped_parent: HashMap<i64, Option<i64>> = mapped.iter().copied().collect();
    let mut cumulative: HashMap<i64, TileHeat> = HashMap::with_capacity(mapped.len());
    for (id, heat) in &own {
        let mut at = Some(*id);
        while let Some(current) = at {
            cumulative.entry(current).or_default().add(heat);
            at = mapped_parent.get(&current).copied().flatten();
        }
    }
    Ok(HeatMap { own, cumulative })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_fall_into_groups() {
        assert_eq!(TypeGroup::from_ext(Some("mkv")), TypeGroup::Video);
        assert_eq!(TypeGroup::from_ext(Some("tar.gz")), TypeGroup::Archives);
        assert_eq!(TypeGroup::from_ext(Some("dll")), TypeGroup::Programs);
        assert_eq!(TypeGroup::from_ext(Some("heic")), TypeGroup::Images);
        assert_eq!(TypeGroup::from_ext(Some("weird")), TypeGroup::Other);
        assert_eq!(TypeGroup::from_ext(None), TypeGroup::Other);
        for (i, group) in TypeGroup::ALL.iter().enumerate() {
            assert_eq!(group.index(), i);
        }
    }

    #[test]
    fn map_colours_parse_by_key() {
        assert_eq!(MapColor::parse("Age"), Ok(MapColor::Age));
        assert_eq!(MapColor::parse("depth"), Ok(MapColor::Depth));
        assert_eq!(
            MapColor::parse("video"),
            Ok(MapColor::Type(TypeGroup::Video))
        );
        for group in TypeGroup::ALL {
            assert_eq!(MapColor::parse(group.key()), Ok(MapColor::Type(group)));
        }
        assert!(MapColor::parse("rainbow").unwrap_err().contains("programs"));
    }

    #[test]
    fn age_heat_is_one_for_new_and_zero_past_three_years() {
        assert!((age_heat(0.0) - 1.0).abs() < 1e-9);
        assert!(age_heat(30.0) > age_heat(365.0));
        assert!(age_heat(5000.0).abs() < 1e-9);
        assert!(age_heat(-3.0) <= 1.0);
    }

    #[test]
    fn tile_heat_weights_age_by_bytes_and_tracks_shares() {
        let mut t = TileHeat::default();
        t.add_file(300, 10.0, TypeGroup::Video);
        t.add_file(100, 50.0, TypeGroup::Other);
        assert_eq!(t.mean_age_days(), Some(20.0));
        assert!((t.share(TypeGroup::Video) - 0.75).abs() < 1e-9);
        assert_eq!(TileHeat::default().mean_age_days(), None);
        assert_eq!(TileHeat::default().share(TypeGroup::Video), 0.0);
    }
}
