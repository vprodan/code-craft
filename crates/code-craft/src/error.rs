// One error type for the whole program: a readable message and a kind. The
// message may hold paths and git's own words and goes only to stderr (facts);
// the kind is built from the program's own words and numbers, never from text
// that comes from the workspace, and is all that errors.log receives.
use std::fmt;

#[derive(Debug)]
pub struct Error {
    pub msg: String,
    pub kind: String,
}

pub type Res<T> = Result<T, Error>;

impl Error {
    pub fn new(msg: impl Into<String>) -> Error {
        Error {
            msg: msg.into(),
            kind: "check failed".into(),
        }
    }

    pub fn with_kind(kind: impl Into<String>, msg: impl Into<String>) -> Error {
        Error {
            msg: msg.into(),
            kind: kind.into(),
        }
    }

    /// A child process ran out of time (`proc::run`'s kind, with or without the git subcommand in front).
    pub fn is_timeout(&self) -> bool {
        self.kind == "timeout" || self.kind.ends_with(" timeout")
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error {
            kind: format!("io {:?}", e.kind()),
            msg: e.to_string(),
        }
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error {
            kind: "json".into(),
            msg: format!("JSON: {e}"),
        }
    }
}

#[macro_export]
macro_rules! fail {
    ($($arg:tt)*) => { return Err($crate::error::Error::new(format!($($arg)*))) };
}
