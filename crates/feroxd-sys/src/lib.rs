//! Reads the state of a Linux machine for Feroxd.
//!
//! Only stable, documented interfaces are used: `/proc`, `/sys` and on-disk binary formats.
//! Text meant for humans is never parsed. Every parser is a pure function over its input so it
//! can be tested with recorded fixtures on any host.

pub mod blockdev;
pub mod exec;
pub mod ext4;
pub mod guard;
pub mod mbr;
pub mod mounts;
pub mod procfs;
pub mod raid;
pub mod sensors;
pub mod signature;
pub mod source;
