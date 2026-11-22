//! Path normalization, `\\?\` long-path support, extension extraction, and glob exclusions.

use std::path::{Path, PathBuf};

/// Convert a path to an extended-length `\\?\` path on Windows when needed.
pub fn to_os_open_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(text) = path.to_str() {
        return PathBuf::from(normalize_windows_verbatim_path(text));
    }
    path.to_path_buf()
}

/// Convert long absolute Windows paths to verbatim form after resolving separators and dot segments.
pub fn normalize_windows_verbatim_path(path: &str) -> String {
    if path.len() < 240
        || path.starts_with(r"\\?\")
        || path.starts_with(r"\\.\")
        || path.encode_utf16().count() < 240
    {
        return path.to_owned();
    }

    let separators = ['\\', '/'];
    let (mut verbatim, tail) = match path.as_bytes() {
        [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic() => {
            (format!(r"\\?\{}\", &path[..2]), &path[3..])
        }
        [b'\\' | b'/', b'\\' | b'/', ..] => {
            let mut parts = path[2..].splitn(3, separators);
            let server = parts.next().unwrap_or_default();
            let share = parts.next().unwrap_or_default();
            if matches!(server, "" | "." | ".." | "?") || matches!(share, "" | "." | "..") {
                return path.to_owned();
            }
            (
                format!(r"\\?\UNC\{server}\{share}\"),
                parts.next().unwrap_or_default(),
            )
        }
        _ => return path.to_owned(),
    };

    let mut components = Vec::new();
    for component in tail.split(separators) {
        match component {
            "" | "." => {}
            ".." => {
                components.pop();
            }
            name => components.push(name),
        }
    }
    verbatim.push_str(&components.join(r"\"));
    if path.ends_with(separators) && !verbatim.ends_with('\\') {
        verbatim.push('\\');
    }
    verbatim
}

/// `FILE_ATTRIBUTE_OFFLINE`: the data is not available locally.
const ATTR_OFFLINE: u32 = 0x0000_1000;
/// `FILE_ATTRIBUTE_RECALL_ON_OPEN`: opening the file brings the data back.
const ATTR_RECALL_ON_OPEN: u32 = 0x0004_0000;
/// `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`: reading the data brings it back (cloud placeholders).
const ATTR_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

/// True when Windows file attributes mark a cloud placeholder: a file whose data lives online.
/// Its logical size is still reported, so the scan counts the file and keeps that size.
pub fn attrs_are_placeholder(attrs: u32) -> bool {
    attrs & (ATTR_OFFLINE | ATTR_RECALL_ON_OPEN | ATTR_RECALL_ON_DATA_ACCESS) != 0
}

/// Strip Windows `\\?\` display prefix so stored `arkos_dirs.path` stays human-readable.
pub fn normalize_display_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc}");
        }
        if let Some(local) = raw.strip_prefix(r"\\?\") {
            return local.to_owned();
        }
    }
    raw.into_owned()
}

/// Archive suffixes kept whole, so `backup.tar.gz` groups as `tar.gz` and not `gz`.
const COMPOUND_EXTS: [&str; 7] = [
    "tar.gz", "tar.bz2", "tar.xz", "tar.zst", "tar.lz", "tar.lzma", "tar.z",
];

/// Extract the lowercased extension without a dot (`None` for extensionless names, leading-dot
/// dotfiles and a trailing dot).
///
/// A fixed list of compound archive suffixes is stored whole; every other name keeps the text
/// after its last dot. A name must be longer than the suffix plus its dot to count, so a file
/// named exactly `.tar.gz` is treated as the dotfile it is and falls through to the last dot.
pub fn normalize_ext(file_name: &str) -> Option<String> {
    let (stem, ext) = file_name.rsplit_once('.')?;
    if stem.is_empty() || ext.is_empty() {
        return None;
    }
    if let Some((base, archive)) = stem.rsplit_once('.') {
        if !base.is_empty() && archive.eq_ignore_ascii_case("tar") {
            for suffix in COMPOUND_EXTS {
                if ext.eq_ignore_ascii_case(&suffix["tar.".len()..]) {
                    return Some(suffix.to_owned());
                }
            }
        }
    }
    Some(ext.to_ascii_lowercase())
}

pub(crate) fn is_path_glob(pattern: &str) -> bool {
    pattern.contains(['\\', '/'])
}

/// Simple case-insensitive `*` / `?` glob matching for `--exclude`.
pub fn matches_any_exclude(name: &str, full_path: &str, patterns: &[String]) -> bool {
    patterns.iter().any(|pat| {
        if is_path_glob(pat) {
            glob_match_ci(pat, full_path)
        } else {
            glob_match_ci(pat, name)
        }
    })
}

fn glob_match_ci(pattern: &str, text: &str) -> bool {
    let mut pattern = pattern.chars();
    let mut text = text.chars();
    let mut star = None;

    while let Some(next) = text.clone().next() {
        match pattern.next() {
            Some(c) if c == '?' || c.eq_ignore_ascii_case(&next) => {
                text.next();
            }
            Some('*') => star = Some((pattern.clone(), text.clone())),
            _ => {
                let Some((after_star, retry)) = &mut star else {
                    return false;
                };
                retry.next();
                text = retry.clone();
                pattern = after_star.clone();
            }
        }
    }
    pattern.all(|c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_drive_paths_use_backslashes_and_resolve_dot_segments() {
        let name = "x".repeat(230);
        let path = format!(r"C:/../folder/.\other\../{name}/");
        assert_eq!(
            normalize_windows_verbatim_path(&path),
            format!(r"\\?\C:\folder\{name}\")
        );
    }

    #[test]
    fn long_unc_paths_resolve_dot_segments_within_the_share() {
        let name = "x".repeat(230);
        let path = format!(r"//server\share/../folder\./../{name}");
        assert_eq!(
            normalize_windows_verbatim_path(&path),
            format!(r"\\?\UNC\server\share\{name}")
        );
    }

    #[test]
    fn verbatim_prefix_threshold_uses_utf16_path_length() {
        let short = format!("C:/{}", "é".repeat(236));
        assert_eq!(normalize_windows_verbatim_path(&short), short);
        let boundary = format!("C:/{}", "é".repeat(237));
        assert_eq!(
            normalize_windows_verbatim_path(&boundary),
            format!(r"\\?\C:\{}", "é".repeat(237))
        );
    }

    #[test]
    fn existing_verbatim_device_and_relative_paths_keep_their_form() {
        let name = "x".repeat(241);
        for path in [
            format!(r"\\?\C:\{name}"),
            format!(r"\\?\UNC\server\share\{name}"),
            format!(r"\\.\{name}"),
            format!(r"C:folder\{name}"),
            format!(r"\folder\{name}"),
        ] {
            assert_eq!(normalize_windows_verbatim_path(&path), path);
        }
    }

    #[test]
    fn placeholder_attributes_are_recognised() {
        assert!(attrs_are_placeholder(0x0040_0000)); // RECALL_ON_DATA_ACCESS
        assert!(attrs_are_placeholder(0x0004_0000 | 0x20)); // RECALL_ON_OPEN, archive
        assert!(attrs_are_placeholder(0x1000)); // OFFLINE
        assert!(!attrs_are_placeholder(0x20)); // archive only
        assert!(!attrs_are_placeholder(0x400 | 0x10)); // reparse directory
    }

    #[test]
    fn ext_normalizes_lowercase_and_ignores_dotfiles() {
        assert_eq!(normalize_ext("Photo.JPG").as_deref(), Some("jpg"));
        assert_eq!(normalize_ext("archive.tar.GZ").as_deref(), Some("tar.gz"));
        assert_eq!(normalize_ext("Makefile"), None);
        assert_eq!(normalize_ext(".gitignore"), None);
        assert_eq!(normalize_ext("trailing."), None);
    }

    #[test]
    fn compound_archive_extensions_are_stored_whole() {
        for (name, want) in [
            ("a.tar.gz", "tar.gz"),
            ("a.tar.bz2", "tar.bz2"),
            ("a.TAR.XZ", "tar.xz"),
            ("a.tar.zst", "tar.zst"),
            ("a.tar.lz", "tar.lz"),
            ("a.tar.lzma", "tar.lzma"),
            ("a.tar.z", "tar.z"),
            ("many.dots.in.name.tar.gz", "tar.gz"),
        ] {
            assert_eq!(normalize_ext(name).as_deref(), Some(want), "{name}");
        }
        // Not on the list, or no separating dot, or nothing before the suffix.
        assert_eq!(normalize_ext("a.tar.7z").as_deref(), Some("7z"));
        assert_eq!(normalize_ext("atar.gz").as_deref(), Some("gz"));
        assert_eq!(normalize_ext("a.tgz").as_deref(), Some("tgz"));
        assert_eq!(normalize_ext(".tar.gz").as_deref(), Some("gz"));
        assert_eq!(normalize_ext("tar.gz").as_deref(), Some("gz"));
        assert_eq!(normalize_ext("x.tar.gz.").as_deref(), None);
        assert_eq!(normalize_ext("archive.tar").as_deref(), Some("tar"));
    }

    #[test]
    fn glob_matches_case_insensitively() {
        assert!(matches_any_exclude(
            "node_modules",
            r"C:\proj\node_modules",
            &["node_modules".into()]
        ));
        assert!(matches_any_exclude(
            "foo.tmp",
            r"C:\foo.tmp",
            &["*.TMP".into()]
        ));
        assert!(!matches_any_exclude(
            "main.rs",
            r"C:\src\main.rs",
            &["*.tmp".into()]
        ));
    }
}
