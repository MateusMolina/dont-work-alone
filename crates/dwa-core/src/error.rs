use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    /// The command can't be done in the current state, or its arguments are wrong.
    #[error("{0}")]
    Invalid(String),
    #[error("storage error: {0}")]
    Storage(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn invalid(what: impl Into<String>) -> Self {
        Error::Invalid(what.into())
    }
}
