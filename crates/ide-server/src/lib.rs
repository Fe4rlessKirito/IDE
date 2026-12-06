//! Daemon-side library: the transport and wire protocol used to talk to `rushd`.
//!
//! The GUI still constructs `Core` in-process; `proto` is the typed method layer
//! that lets it move out of process, and `transport` carries it over a pipe.

pub mod proto;
pub mod transport;
pub mod turns;
