use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
    #[error("storage error: {0}")]
    Storage(String),
    #[error("agent error: {0}")]
    Agent(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl From<dwa_tickets::Error> for Error {
    fn from(e: dwa_tickets::Error) -> Self {
        match e {
            dwa_tickets::Error::NotFound(m) => Error::NotFound(m),
            dwa_tickets::Error::Invalid(m) => Error::Invalid(m),
            dwa_tickets::Error::Board(m) => Error::Storage(m),
        }
    }
}

impl Error {
    pub fn not_found(what: impl Into<String>) -> Self {
        Error::NotFound(what.into())
    }
    pub fn invalid(what: impl Into<String>) -> Self {
        Error::Invalid(what.into())
    }
}
