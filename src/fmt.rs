//! Text formatting shared by the CLI and the HTML report: sizes and display paths.

/// How sizes are counted, printed with every report. Schema 0001 stores logical size only.
pub const SIZE_NOTE: &str = "Sizes are logical and counted per name. Hardlinked files may be \
counted more than once, and allocated size may be smaller for compressed, sparse or cloud \
placeholder files.";

/// Value of the `size_basis` field in JSON scan output.
pub const SIZE_BASIS: &str = "logical_per_name";

/// Format a signed byte count in binary units, with one decimal above 1 KiB.
pub fn format_size(bytes: i64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    if bytes.unsigned_abs() < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value.abs() >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Like [`format_size`] with an explicit `+` on positive values, for deltas.
pub fn format_delta(bytes: i64) -> String {
    if bytes > 0 {
        format!("+{}", format_size(bytes))
    } else {
        format_size(bytes)
    }
}

/// Join a stored directory path and a file name with the platform separator.
pub fn join_display(dir: &str, name: &str) -> String {
    if dir.ends_with(std::path::is_separator) {
        format!("{dir}{name}")
    } else {
        format!("{dir}{}{name}", std::path::MAIN_SEPARATOR)
    }
}

/// Seconds since the Unix epoch, the unit every timestamp column in the ledger uses. A clock set
/// before 1970 reads as 0.
pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_size_uses_signed_binary_units() {
        for (bytes, expected) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1.0 KiB"),
            (5 * 1024 * 1024 + 512 * 1024, "5.5 MiB"),
            (3 * 1024_i64.pow(4), "3.0 TiB"),
            (-1536, "-1.5 KiB"),
            (-(1024_i64.pow(3) * 3 / 2), "-1.5 GiB"),
            (-5, "-5 B"),
        ] {
            assert_eq!(format_size(bytes), expected);
        }
        assert_eq!(format_delta(2048), "+2.0 KiB");
        assert_eq!(format_delta(-2048), "-2.0 KiB");
    }

    #[test]
    fn join_display_uses_the_platform_separator() {
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(join_display("a", "b.txt"), format!("a{sep}b.txt"));
        assert_eq!(
            join_display(&format!("a{sep}"), "b.txt"),
            format!("a{sep}b.txt")
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn join_display_uses_slash_on_unix() {
        assert_eq!(join_display("/tmp/x", "f"), "/tmp/x/f");
        assert_eq!(join_display("/", "f"), "/f");
    }
}
