//! Exit taxonomy (0..=6) and unified error type for Arkos.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Exit {
    Ok = 0,
    Io = 1,
    Cli = 2,
    Input = 3,
    Refused = 4,
    Unsupported = 5,
    Busy = 6,
}

impl Exit {
    pub fn code(self) -> i32 {
        self as i32
    }

    pub fn all() -> [Exit; 7] {
        [
            Exit::Ok,
            Exit::Io,
            Exit::Cli,
            Exit::Input,
            Exit::Refused,
            Exit::Unsupported,
            Exit::Busy,
        ]
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Cli(String),
    #[error("{0}")]
    Input(String),
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Unsupported(String),
    #[error("{0}")]
    Busy(String),
    #[error("I/O during {context}: {source}")]
    Io {
        context: &'static str,
        #[source]
        source: std::io::Error,
    },
    #[error("database: {0}")]
    Db(#[from] rusqlite::Error),
}

impl Error {
    pub fn exit(&self) -> Exit {
        match self {
            Self::Cli(_) => Exit::Cli,
            Self::Input(_) => Exit::Input,
            Self::Refused(_) => Exit::Refused,
            Self::Unsupported(_) => Exit::Unsupported,
            Self::Busy(_) => Exit::Busy,
            Self::Io { .. } | Self::Db(_) => Exit::Io,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Exit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}({})", self, self.code())
    }
}

#[cfg(test)]
mod tests {
    use super::Exit;

    #[test]
    fn exit_codes_are_unique_0_to_6() {
        let mut codes = Exit::all().map(Exit::code);
        codes.sort_unstable();
        assert_eq!(codes, [0, 1, 2, 3, 4, 5, 6]);
    }
}
