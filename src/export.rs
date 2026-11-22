//! CSV export for completed snapshots.

use crate::db::{map_db_err, read_tx};
use crate::exit::{Error, Result};
use crate::fmt::join_display;
use crate::top::{normalize_extension_filter, require_complete_snapshot};
use rusqlite::{params, Connection};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct ExportOptions {
    pub dirs: bool,
    pub min_size: i64,
    /// Filter file rows by extension. An empty string or `(none)` selects extensionless files.
    pub ext: Option<String>,
    pub limit: Option<usize>,
}

impl ExportOptions {
    fn validate(&self) -> Result<()> {
        if self.dirs && self.ext.is_some() {
            return Err(Error::Cli("--ext cannot be combined with --dirs".into()));
        }
        Ok(())
    }
}

/// Write the header and matching rows from a completed snapshot, returning the data row count.
pub fn write_csv<W: Write>(
    conn: &Connection,
    snapshot_id: i64,
    opts: &ExportOptions,
    out: W,
) -> Result<u64> {
    opts.validate()?;
    read_tx(conn, || {
        require_complete_snapshot(conn, snapshot_id)?;
        write_csv_rows(conn, snapshot_id, opts, out)
    })
}

/// Create and fill a new CSV file, returning an error if the destination already exists.
pub fn export_csv_file(
    conn: &Connection,
    snapshot_id: i64,
    opts: &ExportOptions,
    out_path: &Path,
) -> Result<u64> {
    opts.validate()?;
    read_tx(conn, || {
        require_complete_snapshot(conn, snapshot_id)?;
        let out = File::create_new(out_path).map_err(|source| {
            if source.kind() == io::ErrorKind::AlreadyExists {
                Error::Refused(format!("CSV output already exists: {}", out_path.display()))
            } else {
                Error::Io {
                    context: "create CSV output",
                    source,
                }
            }
        })?;
        write_csv_rows(conn, snapshot_id, opts, BufWriter::new(out))
    })
}

fn write_csv_rows(
    conn: &Connection,
    snapshot_id: i64,
    opts: &ExportOptions,
    mut out: impl Write,
) -> Result<u64> {
    let limit = opts
        .limit
        .map_or(-1, |n| i64::try_from(n).unwrap_or(i64::MAX));
    let extension = opts.ext.as_deref().and_then(normalize_extension_filter);
    let (sql, header) = if opts.dirs {
        (
            "SELECT path, bytes, mtime, files, depth
             FROM arkos_dirs WHERE snapshot_id = ?1 AND bytes >= ?2
             ORDER BY bytes DESC, path ASC LIMIT ?3"
                .to_owned(),
            "path,bytes,files,depth,mtime\r\n",
        )
    } else {
        let extension_clause = if opts.ext.is_some() {
            "AND f.ext IS ?4"
        } else {
            ""
        };
        (
            format!(
                "SELECT d.path, f.size, f.mtime, f.name, f.ext
                 FROM arkos_files f JOIN arkos_dirs d ON d.id = f.dir_id
                 WHERE f.snapshot_id = ?1 AND f.size >= ?2 {extension_clause}
                 ORDER BY f.size DESC, d.path ASC, f.name ASC LIMIT ?3"
            ),
            "path,size,mtime,ext\r\n",
        )
    };
    let mut stmt = conn.prepare(&sql).map_err(map_db_err)?;
    let mut rows = if !opts.dirs && opts.ext.is_some() {
        stmt.query(params![snapshot_id, opts.min_size, limit, extension])
    } else {
        stmt.query(params![snapshot_id, opts.min_size, limit])
    }
    .map_err(map_db_err)?;

    out.write_all(header.as_bytes()).map_err(csv_error)?;
    let mut count = 0;
    while let Some(row) = rows.next().map_err(map_db_err)? {
        let path: String = row.get(0).map_err(map_db_err)?;
        let bytes = row.get::<_, i64>(1).map_err(map_db_err)?;
        let mtime = row.get::<_, Option<i64>>(2).map_err(map_db_err)?;
        let mtime = mtime.map_or_else(String::new, |time| time.to_string());
        if opts.dirs {
            let files = row.get::<_, i64>(3).map_err(map_db_err)?;
            let depth = row.get::<_, i64>(4).map_err(map_db_err)?;
            write_csv_field(&mut out, &path).map_err(csv_error)?;
            write!(out, ",{bytes},{files},{depth},{mtime}\r\n").map_err(csv_error)?;
        } else {
            let name: String = row.get(3).map_err(map_db_err)?;
            let ext: Option<String> = row.get(4).map_err(map_db_err)?;
            write_csv_field(&mut out, &join_display(&path, &name)).map_err(csv_error)?;
            write!(out, ",{bytes},{mtime},").map_err(csv_error)?;
            write_csv_field(&mut out, ext.as_deref().unwrap_or_default()).map_err(csv_error)?;
            out.write_all(b"\r\n").map_err(csv_error)?;
        }
        count += 1;
    }
    out.flush().map_err(csv_error)?;
    Ok(count)
}

fn write_csv_field(out: &mut impl Write, field: &str) -> io::Result<()> {
    if field.contains([',', '"', '\r', '\n']) {
        write!(out, "\"{}\"", field.replace('"', "\"\""))
    } else {
        out.write_all(field.as_bytes())
    }
}

fn csv_error(source: io::Error) -> Error {
    Error::Io {
        context: "write CSV output",
        source,
    }
}
