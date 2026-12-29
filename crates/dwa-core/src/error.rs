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

impl From<dwa_route::Error> for Error {
    fn from(e: dwa_route::Error) -> Self {
        match e {
            dwa_route::Error::Invalid(s) => Error::Invalid(s),
            dwa_route::Error::Storage(s) => Error::Storage(s),
        }
    }
}
