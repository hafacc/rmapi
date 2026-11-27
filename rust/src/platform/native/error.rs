//! the error of a native platform

use crate::error::Cause;
use std::fmt::{self, Display, Formatter};
use std::path::PathBuf;

/// an error of a native platform
#[derive(Debug)]
#[non_exhaustive]
pub enum NativeError {
    /// the request got no response, for the reason its `source` gives
    Http(Cause),
    /// a file could not be read or written
    Io(std::io::Error),
    /// the notification socket failed, for the reason its `source` gives
    Socket(Cause),
    /// the notification socket stopped answering pings
    PingTimeout,
    /// the notification socket did not open in time
    OpenTimeout,
    /// a file to write has no parent directory
    NoParentDirectory {
        /// the file
        path: PathBuf,
    },
    /// another [`StateDir`](super::StateDir) has the state directory open
    StateInUse,
    /// a record of saved state is longer than its four-byte length can say
    RecordTooLong {
        /// the record's length
        length: usize,
    },
}

impl Display for NativeError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http(_) => formatter.write_str("the http request failed"),
            Self::Socket(_) => formatter.write_str("the notification socket failed"),
            Self::Io(_) => formatter.write_str("a file could not be read or written"),
            Self::PingTimeout => {
                formatter.write_str("the notification socket stopped answering pings")
            }
            Self::OpenTimeout => {
                formatter.write_str("the notification socket did not open in time")
            }
            Self::NoParentDirectory { path } => {
                write!(formatter, "'{}' has no parent directory", path.display())
            }
            Self::StateInUse => {
                formatter.write_str("the state directory is open in another StateDir")
            }
            Self::RecordTooLong { .. } => {
                formatter.write_str("a record of saved state is over 4 GiB and was not written")
            }
        }
    }
}

impl std::error::Error for NativeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Http(cause) | Self::Socket(cause) => Some(cause.error()),
            Self::Io(error) => Some(error),
            Self::PingTimeout
            | Self::OpenTimeout
            | Self::NoParentDirectory { .. }
            | Self::StateInUse
            | Self::RecordTooLong { .. } => None,
        }
    }
}

impl NativeError {
    pub(crate) fn http(error: reqwest::Error) -> Self {
        Self::Http(Cause::of(error))
    }

    pub(crate) fn socket(error: tokio_tungstenite::tungstenite::Error) -> Self {
        Self::Socket(Cause::of(error))
    }

    /// the kind of a file read or write that failed, or `None` for an error of another kind
    #[must_use]
    pub fn io_kind(&self) -> Option<std::io::ErrorKind> {
        match self {
            Self::Io(error) => Some(error.kind()),
            _ => None,
        }
    }
}

impl From<std::io::Error> for NativeError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}
