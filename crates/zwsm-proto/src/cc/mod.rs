//! Command classes: their IDs, names and the specification's command list.

pub mod names;
pub mod spec;
// Written by tools/gen_*.py as they make it; rustfmt leaves it so.
#[rustfmt::skip]
mod spec_gen;

pub use names::id;
/// Every command class of the specification with its commands.
pub use spec_gen::CCS;
