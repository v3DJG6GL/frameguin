//! Shared D-Bus daemon internals used by both the real and fake binaries.

pub mod curve;
pub mod fingerprint;
mod interface;
pub mod root;
mod served;
mod service;
pub mod stop;
pub mod watchdog;
