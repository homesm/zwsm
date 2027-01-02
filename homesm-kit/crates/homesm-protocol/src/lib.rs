//! The module protocol, version 1 (`docs/contracts/module-protocol.md`,
//! `contracts/schemas/module-protocol.schema.json`): its messages as Rust
//! types, the JSON-RPC envelope, and the local transport (a WebSocket on a
//! Unix socket, or on a named pipe on Windows).

pub mod calendar;
pub mod messages;
pub mod rpc;
pub mod transport;

pub use calendar::*;
pub use messages::*;
pub use rpc::{Incoming, Received, RpcError};

/// The protocol version this program speaks.
pub const PROTOCOL: u32 = 1;
/// The largest frame either side sends or accepts.
pub const MAX_FRAME: usize = 1 << 20;
/// Readings in one `values.changed`.
pub const MAX_READINGS: usize = 500;
/// Events in one `events`.
pub const MAX_EVENTS: usize = 100;
/// Commands in progress per module.
pub const MAX_COMMANDS: usize = 64;
/// Time to answer a request, milliseconds (`backup`: [`BACKUP_TIMEOUT_MS`]).
pub const REQUEST_TIMEOUT_MS: u64 = 5_000;
pub const BACKUP_TIMEOUT_MS: u64 = 60_000;
/// The subfolder of a module's data folder that is in no backup: its keys
/// and tokens (module-protocol.md, "What a module must also do"). Neither
/// the core's copy of a stopped module's folder nor the kit's
/// `copy_for_backup` helper takes it, the core drops it from a running
/// module's copy, and a restore does not expect it.
pub const PRIVATE_DIR: &str = "private";
/// The longest pairing window, seconds.
pub const MAX_PAIRING_S: u32 = 600;
/// A step's QR code: characters of its text and of its caption.
pub const MAX_QR_TEXT: usize = 500;
pub const MAX_QR_CAPTION: usize = 120;
/// A step's text to copy: characters of its text and of its caption.
pub const MAX_COPY_TEXT: usize = 500;
pub const MAX_COPY_CAPTION: usize = 120;
/// A step's link: characters of its address (`https://` only) and of its text.
pub const MAX_LINK_URL: usize = 2000;
pub const MAX_LINK_TEXT: usize = 80;
/// A step's table: columns, rows, characters in a cell's text and in a
/// column's title.
pub const MAX_TABLE_COLUMNS: usize = 8;
pub const MAX_TABLE_ROWS: usize = 200;
pub const MAX_CELL_TEXT: usize = 300;
pub const MAX_COLUMN_TITLE: usize = 60;
/// A module's ways of connecting (`hello`'s `connects`).
pub const MAX_CONNECTS: usize = 8;
/// A module's brands, and the characters of one.
pub const MAX_BRANDS: usize = 40;
pub const MAX_BRAND: usize = 40;
/// Networks in a module's health, and radios in one network.
pub const MAX_NETWORKS: usize = 32;
pub const MAX_RADIOS: usize = 16;
/// Links in a network's map ([`NetworkMap`]).
pub const MAX_MAP_LINKS: usize = 2000;
/// A device's firmware: characters of a version, of an update's notes and
/// of their address, and the longest an update says it takes (a week).
pub const MAX_FIRMWARE_VERSION: usize = 64;
pub const MAX_FIRMWARE_NOTES: usize = 500;
pub const MAX_FIRMWARE_NOTES_URL: usize = 300;
pub const MAX_FIRMWARE_DURATION_S: u32 = 604_800;

/// Error codes of the protocol (beside JSON-RPC's own).
pub mod code {
    pub const PARSE: i32 = -32700;
    pub const INVALID_REQUEST: i32 = -32600;
    pub const METHOD_NOT_FOUND: i32 = -32601;
    pub const INVALID_PARAMS: i32 = -32602;
    pub const INTERNAL: i32 = -32603;
    pub const UNKNOWN_DEVICE: i32 = 1001;
    pub const UNSUPPORTED_COMMAND: i32 = 1002;
    pub const INVALID_ARGUMENTS: i32 = 1003;
    pub const BUSY: i32 = 1004;
    pub const DEADLINE_PASSED: i32 = 1005;
    pub const NOT_READY: i32 = 1006;
    pub const NOT_PERMITTED: i32 = 1007;
    pub const LIMIT: i32 = 1008;
}
