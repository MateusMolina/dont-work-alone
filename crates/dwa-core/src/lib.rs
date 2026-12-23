//! Core logic of Don't Work Alone (spec/*.medl).
//!
//! This crate performs no I/O. Storage ([`store::Store`]) and time ([`time::Clock`]) are
//! traits implemented elsewhere, so every frontend shares the same behaviour through
//! [`service::Service`].

pub mod error;
pub mod model;
pub mod project;
pub mod revert;
pub mod route;
pub mod service;
pub mod stats;
pub mod store;
pub mod time;
pub mod timeline;

pub use error::{Error, Result};
