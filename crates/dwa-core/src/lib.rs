//! Core logic of Don't Work Alone.
//!
//! This crate performs no I/O. Storage ([`store::Store`]), time ([`time::Clock`]) and the
//! agent ([`agent::AgentBackend`]) are traits implemented by other crates, so every frontend
//! (CLI today; phone/Steam later) shares the same behaviour through [`service::Service`].

pub mod agent;
pub mod error;
pub mod focusmd;
pub mod model;
pub mod service;
pub mod store;
pub mod strategy;
pub mod time;
pub mod timer;

pub use error::{Error, Result};
