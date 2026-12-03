//! Core logic of Don't Work Alone (spec/session.medl).
//!
//! This crate performs no I/O. Storage ([`store::Store`]) and time ([`time::Clock`]) are
//! traits implemented elsewhere, so every frontend shares the same behaviour through
//! [`service::Service`].

pub mod error;
pub mod model;
pub mod project;
pub mod service;
pub mod store;
pub mod time;

pub use error::{Error, Result};
