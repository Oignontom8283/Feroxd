//! Platform-independent building blocks of Feroxd.
//!
//! Nothing in this crate touches the operating system directly: it holds the rules
//! (what a tool version is allowed to do, how long logs are kept, how tasks are tracked)
//! that every platform backend shares.

pub mod journal;
pub mod tasks;
pub mod time;
pub mod tools;
