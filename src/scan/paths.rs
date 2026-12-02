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

/// Offline files and files recalled on open or read retain their logical size.
pub fn attrs_are_placeholder(attrs: u32) -> bool {
    attrs & (0x0000_1000 | 0x0004_0000 | 0x0040_0000) != 0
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

pub fn normalize_ext(file_name: &str) -> Option<String> {
    let (stem, ext) = file_name.rsplit_once('.')?;
    if stem.is_empty() || ext.is_empty() {
        return None;
    }
    let ext = ext.to_ascii_lowercase();
    if matches!(
        ext.as_str(),
        "gz" | "bz2" | "xz" | "zst" | "lz" | "lzma" | "z"
    ) && stem
        .rsplit_once('.')
        .is_some_and(|(base, kind)| !base.is_empty() && kind.eq_ignore_ascii_case("tar"))
    {
        return Some(format!("tar.{ext}"));
    }
    Some(ext)
}

pub(crate) fn is_path_glob(pattern: &str) -> bool {
    pattern.contains(['\\', '/'])
}

/// Simple case-insensitive `*` / `?` glob matching for `--exclude`.
pub fn matches_any_exclude(name: &str, full_path: &str, patterns: &[String]) -> bool {
    patterns
        .iter()
        .any(|pat| glob_match_ci(pat, if is_path_glob(pat) { full_path } else { name }))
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

    fn verbatim(input: String, expected: String) {
        assert_eq!(normalize_windows_verbatim_path(&input), expected);
    }

    #[test]
    fn long_drive_paths_use_backslashes_and_resolve_dot_segments() {
        let name = "x".repeat(230);
        verbatim(
            format!(r"C:/../folder/.\other\../{name}/"),
            format!(r"\\?\C:\folder\{name}\"),
        );
    }

    #[test]
    fn long_unc_paths_resolve_dot_segments_within_the_share() {
        let name = "x".repeat(230);
        verbatim(
            format!(r"//server\share/../folder\./../{name}"),
            format!(r"\\?\UNC\server\share\{name}"),
        );
    }

    #[test]
    fn verbatim_prefix_threshold_uses_utf16_path_length() {
        let short = format!("C:/{}", "é".repeat(236));
        verbatim(short.clone(), short);
        let name = "é".repeat(237);
        verbatim(format!("C:/{name}"), format!(r"\\?\C:\{name}"));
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
        for (attrs, expected) in [
            (0x40_0000, true),
            (0x4_0020, true),
            (0x1000, true),
            (0x20, false),
            (0x410, false),
        ] {
            assert_eq!(attrs_are_placeholder(attrs), expected);
        }
    }

    #[test]
    fn ext_normalizes_lowercase_and_ignores_dotfiles() {
        for (name, ext) in [
            ("Photo.JPG", Some("jpg")),
            ("archive.tar.GZ", Some("tar.gz")),
            ("Makefile", None),
            (".gitignore", None),
            ("trailing.", None),
        ] {
            assert_eq!(normalize_ext(name).as_deref(), ext, "{name}");
        }
    }

    #[test]
    fn compound_archive_extensions_are_stored_whole() {
        for (name, want) in [
            ("a.tar.gz", Some("tar.gz")),
            ("a.tar.bz2", Some("tar.bz2")),
            ("a.TAR.XZ", Some("tar.xz")),
            ("a.tar.zst", Some("tar.zst")),
            ("a.tar.lz", Some("tar.lz")),
            ("a.tar.lzma", Some("tar.lzma")),
            ("a.tar.z", Some("tar.z")),
            ("many.dots.in.name.tar.gz", Some("tar.gz")),
            ("a.tar.7z", Some("7z")),
            ("atar.gz", Some("gz")),
            ("a.tgz", Some("tgz")),
            (".tar.gz", Some("gz")),
            ("tar.gz", Some("gz")),
            ("x.tar.gz.", None),
            ("archive.tar", Some("tar")),
        ] {
            assert_eq!(normalize_ext(name).as_deref(), want, "{name}");
        }
    }

    #[test]
    fn glob_matches_case_insensitively() {
        for (name, path, pattern, expected) in [
            (
                "node_modules",
                r"C:\proj\node_modules",
                "node_modules",
                true,
            ),
            ("foo.tmp", r"C:\foo.tmp", "*.TMP", true),
            ("main.rs", r"C:\src\main.rs", "*.tmp", false),
        ] {
            assert_eq!(matches_any_exclude(name, path, &[pattern.into()]), expected);
        }
    }
}
