//! The error type every command returns.

use std::fmt;

/// A user-facing failure. `field` names the form field at fault, for `--json` callers.
#[derive(Debug)]
pub struct Error {
    /// What went wrong, in one line.
    pub msg: String,
    /// The `add`/`edit` field at fault, if any.
    pub field: Option<&'static str>,
}

/// Shorthand for results that fail with [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// A failure not tied to a field.
    pub fn new(msg: impl Into<String>) -> Self {
        Error {
            msg: msg.into(),
            field: None,
        }
    }

    /// A failure caused by one input field.
    pub fn field(field: &'static str, msg: impl Into<String>) -> Self {
        Error {
            msg: msg.into(),
            field: Some(field),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::new(e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::new(e.to_string())
    }
}

impl From<inquire::InquireError> for Error {
    fn from(e: inquire::InquireError) -> Self {
        Error::new(e.to_string())
    }
}
