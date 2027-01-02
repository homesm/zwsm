//! What every part of HomeSM shares: typed values as they travel in the
//! contracts, time and time zones, the sun, ids, and the capability catalogue
//! (`contracts/`), built into the program.

pub mod catalogue;
pub mod data;
pub mod ids;
pub mod netif;
pub mod sun;
pub mod time;
pub mod tz;
mod tzdata;

pub use data::{Cause, CauseBy, Color, Data, Outcome, Quality};
