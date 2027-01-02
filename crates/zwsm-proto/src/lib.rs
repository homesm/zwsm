//! zwsm-proto: the Z-Wave Serial API, command classes and security, without I/O.
//!
//! Everything here is pure: bytes in, typed messages out, and back. The driver crate owns
//! timing, ports and state.

pub mod cc;
pub mod frame;
pub mod func;
pub mod registry;
// Written by tools/gen_*.py as they make it; rustfmt leaves it so.
#[rustfmt::skip]
mod registry_gen;
pub mod security;
pub mod serialapi;
pub mod value;
