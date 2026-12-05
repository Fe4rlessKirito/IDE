//! Daemon-side library: the transport used to talk to `rushd`.
//!
//! The GUI still constructs `Core` in-process; this is the seam for moving it
//! out of process later.

pub mod transport;
