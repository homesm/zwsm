//! The module side of the module protocol, for modules written in Rust.
//!
//! A module reports what it knows through a [`Notifier`] (devices, readings,
//! events, operation outcomes, health) and answers the core's requests that
//! need its own knowledge ([`Request`]: commands, operations, set-up, removal,
//! a device replaced by another, a firmware check, a media library's page,
//! the weather at a place and time, a calendar's range, watch, settings and hand-over, backup, shutdown).
//! The kit does the rest: the transport, `hello`, the
//! snapshots and their cursors, subscriptions, gaps, batching readings for
//! up to 100 ms, sending live values (positions) at most 5 times a second,
//! and the protocol's limits.
//!
//! ```text
//! let (notifier, requests, runner) = homesm_modkit::start(info);
//! tokio::spawn(my_module(notifier, requests));
//! runner.run(&args).await
//! ```

pub mod energy;
pub mod files;
pub mod lan;
mod logging;
pub mod mdns;
pub mod pages;
mod runner;

use std::collections::BTreeMap;
use std::path::PathBuf;

pub use homesm_protocol as protocol;
use homesm_protocol::{
    Availability, BackupResult, CalendarAdoptParams, CalendarAdopted, CalendarConfigureParams, CalendarDays,
    CalendarEntries, CalendarHandoverParams, CalendarHorizon, CalendarPage, CalendarRangeParams,
    CalendarState, CalendarWatchParams, CommandParams, Device, DeviceReplacedParams, Event,
    FirmwareCheckParams, Health, LibraryBrowseParams, LibraryPage, ModuleInfo, Operation,
    OperationStartParams, Reading, RpcError, SetupStartParams, SetupStep, SetupStepParams, ShutdownReason,
    WeatherForecast, WeatherForecastParams,
};
use tokio::sync::{mpsc, oneshot};

pub use logging::init_logging;
pub use runner::Runner;

/// How a request is answered: `Ok` with the result, or an error with one of
/// the protocol's codes ([`homesm_protocol::code`]).
pub type Reply<T> = oneshot::Sender<Result<T, RpcError>>;

/// A request from the core that the module itself must answer. Each must be
/// answered within 5 s (`backup`: 60 s); long work is reported afterwards
/// with [`Notifier::operation`]. The protocol may add requests: a module
/// matches them with an arm for the others, `other => other.refuse()`.
#[derive(Debug)]
#[non_exhaustive]
pub enum Request {
    /// Check the command at once: answer `Ok(())` to accept it (the outcome
    /// follows as an operation update), or an error to refuse it.
    Command {
        params: CommandParams,
        reply: Reply<()>,
    },
    OperationStart {
        params: OperationStartParams,
        reply: Reply<()>,
    },
    OperationCancel {
        op: String,
        reply: Reply<()>,
    },
    SetupStart {
        params: SetupStartParams,
        reply: Reply<SetupStep>,
    },
    SetupStep {
        params: SetupStepParams,
        reply: Reply<SetupStep>,
    },
    RemoveDevice {
        device: String,
        reply: Reply<()>,
    },
    /// `device.refresh`: read the device's values again, once, and report
    /// them as readings. Answer `Ok(())` once the device was asked; 1002
    /// for a device that cannot be read on request (one that sleeps), 1006
    /// while its network is not running. Sent only to a module that offers
    /// `refresh`: when the device is back after it could not be reached, or
    /// when a person asks (a synced calendar's "Sync now", which reads the
    /// calendar's account at once); at most once a minute for a device.
    RefreshDevice {
        device: String,
        reply: Reply<()>,
    },
    /// `device.replaced`: the new device takes the old one's place in the
    /// home; carry over what the module keeps for the old one, part by
    /// part. Sent only to a module that offers `replace`, when both are
    /// its own; `RemoveDevice` for the old one follows.
    DeviceReplaced {
        params: DeviceReplacedParams,
        reply: Reply<()>,
    },
    /// `firmware.check`: look for firmware updates, for one device or for
    /// all. Answer `Ok(())` to accept it, report every device looked up with
    /// its `firmware`, then end the check as an operation update of
    /// `params.op`. Sent only to a module that offers `firmware`.
    FirmwareCheck {
        params: FirmwareCheckParams,
        reply: Reply<()>,
    },
    /// `library.browse`: one page of a folder of a media library. Answer
    /// with the page, 1001 for a device or part that is not a library,
    /// 1006 while the library cannot be reached. Sent only to a module that
    /// offers `library`.
    LibraryBrowse {
        params: LibraryBrowseParams,
        reply: Reply<LibraryPage>,
    },
    /// `weather.forecast`: the weather at a point over a span, for an
    /// event's place and time. The kit has checked the params (a point of
    /// at most 2 decimals, a span of at most 10 days: [`WeatherForecastParams::span`]).
    /// Answer within the 5 s with the points that overlap the span, 1006
    /// while the forecast cannot be had. Sent only to a module that offers
    /// `forecast`; one that cannot answer now refuses it.
    WeatherForecast {
        params: WeatherForecastParams,
        reply: Reply<WeatherForecast>,
    },
    /// `calendar.range`: a page of one calendar's occurrences, or its days
    /// ([`RangeAnswer`]). Answer from the module's store within the 5 s:
    /// 1001 for a calendar it does not have, 1003 for a range outside its
    /// window or an event it does not have, 1006 while it cannot read its
    /// store. Sent only to a module that offers `calendar`.
    CalendarRange {
        params: CalendarRangeParams,
        reply: Reply<RangeAnswer>,
    },
    /// `calendar.watch`: a person looks at these calendars until `until`;
    /// answer at once. Sent only to a module that offers `calendar`.
    CalendarWatch {
        params: CalendarWatchParams,
        reply: Reply<()>,
    },
    /// `calendar.configure`: what a calendar's owner chose for it, kept in
    /// the module's store; 1001 for a calendar it does not have. Sent only
    /// to a module that offers `calendar`.
    CalendarConfigure {
        params: CalendarConfigureParams,
        reply: Reply<()>,
    },
    /// `calendar.handover`: without `drop`, the calendars the module hands
    /// to another through the core, which it then stops announcing; with
    /// `drop`, those it forgets for good (answered with no entries). Sent
    /// only to a module that offers `calendar_handover`.
    CalendarHandover {
        params: CalendarHandoverParams,
        reply: Reply<CalendarEntries>,
    },
    /// `calendar.adopt`: the calendars another module handed over, each
    /// answered with its device here; an entry taken before answers the
    /// same device. Sent only to a module that offers `calendar`.
    CalendarAdopt {
        params: CalendarAdoptParams,
        reply: Reply<CalendarAdopted>,
    },
    /// Write a consistent copy of the module's data into `folder` (empty).
    Backup {
        folder: PathBuf,
        reply: Reply<BackupResult>,
    },
    /// Save what must be saved; the process ends when the runner returns.
    Shutdown {
        reason: Option<ShutdownReason>,
    },
}

impl Request {
    /// Answers a request the module does not handle with error -32601
    /// (method not found): the module does not offer it.
    pub fn refuse(self) {
        let e = || {
            RpcError::new(
                homesm_protocol::code::METHOD_NOT_FOUND,
                "this module does not offer it",
            )
        };
        match self {
            Request::Command { reply, .. }
            | Request::OperationStart { reply, .. }
            | Request::OperationCancel { reply, .. }
            | Request::RemoveDevice { reply, .. }
            | Request::RefreshDevice { reply, .. }
            | Request::DeviceReplaced { reply, .. }
            | Request::FirmwareCheck { reply, .. } => {
                let _ = reply.send(Err(e()));
            }
            Request::SetupStart { reply, .. } | Request::SetupStep { reply, .. } => {
                let _ = reply.send(Err(e()));
            }
            Request::Backup { reply, .. } => {
                let _ = reply.send(Err(e()));
            }
            Request::LibraryBrowse { reply, .. } => {
                let _ = reply.send(Err(e()));
            }
            Request::WeatherForecast { reply, .. } => {
                let _ = reply.send(Err(e()));
            }
            Request::CalendarWatch { reply, .. } | Request::CalendarConfigure { reply, .. } => {
                let _ = reply.send(Err(e()));
            }
            Request::CalendarRange { reply, .. } => {
                let _ = reply.send(Err(e()));
            }
            Request::CalendarHandover { reply, .. } => {
                let _ = reply.send(Err(e()));
            }
            Request::CalendarAdopt { reply, .. } => {
                let _ = reply.send(Err(e()));
            }
            Request::Shutdown { .. } => {}
        }
    }
}

/// The answer to `calendar.range`: a page of occurrences (mode `items`) or
/// the days that have some (mode `days`).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(untagged)]
pub enum RangeAnswer {
    Page(Box<CalendarPage>),
    Days(CalendarDays),
}

/// What the module tells the kit; the kit keeps the current state for
/// snapshots and sends changes to a subscribed core.
#[derive(Debug)]
pub(crate) enum Note {
    Device(Box<Device>),
    Removed(String),
    Availability(String, Availability),
    Reconnect(String, Option<homesm_protocol::Reconnect>),
    Reading(Box<Reading>),
    Event(Box<Event>),
    Operation(Operation),
    Health(Health),
    SetupUpdated(Box<SetupStep>),
    CalendarHorizon(Box<CalendarHorizon>),
    CalendarState(Box<CalendarState>),
}

/// The module's handle for reporting. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Notifier {
    tx: mpsc::Sender<Note>,
}

impl Notifier {
    fn send(&self, note: Note) {
        // The kit's queue holds 8,192 notes; when it is full the kit reports
        // a gap to the core and the core takes new snapshots.
        if self.tx.try_send(note).is_err() {
            runner::OVERFLOW.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Waits until the kit's queue has room, for a module that reports
    /// many changes at once and would rather wait than lose them.
    pub async fn room(&self) {
        let _ = self.tx.reserve().await;
    }

    /// A device appeared or changed.
    pub fn device(&self, device: Device) {
        self.send(Note::Device(Box::new(device)));
    }
    /// A device left the module.
    pub fn removed(&self, device: &str) {
        self.send(Note::Removed(device.to_owned()));
    }
    /// A device became reachable or not. When it goes offline its readings
    /// are reported as unavailable; when it is back, those it has not
    /// reported again since are stale (last known) in the next snapshot.
    pub fn availability(&self, device: &str, availability: Availability) {
        self.send(Note::Availability(device.to_owned(), availability));
    }
    /// Whether the module's reconnect conversation applies to a device
    /// otherwise than as listed: `needed` while the module holds it back
    /// for a person, `none` when it does not apply ([`Device::reconnect`]);
    /// `None` as listed. The device is sent again when it changes, with
    /// everything else as the kit last had it.
    pub fn reconnect(&self, device: &str, reconnect: Option<homesm_protocol::Reconnect>) {
        self.send(Note::Reconnect(device.to_owned(), reconnect));
    }
    /// A reading, in the catalogue's unit, sent whenever the device reports.
    pub fn reading(&self, reading: Reading) {
        self.send(Note::Reading(Box::new(reading)));
    }
    /// A fresh reading taken now.
    pub fn value(&self, device: &str, part: &str, capability: &str, value: &str, data: homesm_base::Data) {
        self.reading(Reading::new(device, part, capability, value, data));
    }
    /// Something that happened without a lasting state: a button press.
    pub fn event(
        &self,
        device: &str,
        part: &str,
        capability: &str,
        event: &str,
        data: Option<BTreeMap<String, homesm_base::Data>>,
    ) {
        self.send(Note::Event(Box::new(
            Event::new(device, part, capability, event).data(data),
        )));
    }
    /// The state or outcome of a command or a long operation.
    pub fn operation(&self, op: Operation) {
        self.send(Note::Operation(op));
    }
    pub fn health(&self, health: Health) {
        self.send(Note::Health(health));
    }
    /// A set-up conversation moved on by itself (after a progress step).
    pub fn setup_updated(&self, step: SetupStep) {
        self.send(Note::SetupUpdated(Box::new(step)));
    }
    /// An event built whole: with its cause (a calendar's `added` that a
    /// rule wrote) or its own time.
    pub fn send_event(&self, event: Event) {
        self.send(Note::Event(Box::new(event)));
    }
    /// `calendar.horizon`: what the core's index holds of one calendar.
    /// Sent only while a core is subscribed ([`Runner::core_subscribed`]):
    /// a module sends a full set after each subscribe, and none while no
    /// core listens.
    pub fn calendar_horizon(&self, horizon: CalendarHorizon) {
        self.send(Note::CalendarHorizon(Box::new(horizon)));
    }
    /// `calendar.state`: how one calendar stands with its account, sent
    /// after each subscribe and whenever any of it changes.
    pub fn calendar_state(&self, state: CalendarState) {
        self.send(Note::CalendarState(Box::new(state)));
    }
}

/// Starts the kit for a module. The module receives its requests on the
/// returned channel and must keep reading it.
pub fn start(info: ModuleInfo) -> (Notifier, mpsc::Receiver<Request>, Runner) {
    let (note_tx, note_rx) = mpsc::channel(8192);
    let (req_tx, req_rx) = mpsc::channel(64);
    (
        Notifier { tx: note_tx },
        req_rx,
        Runner::new(info, note_rx, req_tx),
    )
}

/// What a module process is started with: `--endpoint <socket or pipe>
/// --data <folder> [--memory-mib <n>] [--core-uid <uid>] [--service]`.
#[derive(Debug, Clone)]
pub struct Args {
    pub endpoint: String,
    pub data_dir: PathBuf,
    pub memory_mib: Option<u64>,
    pub core_uid: Option<u32>,
    /// Anything else, for the module itself.
    pub rest: Vec<String>,
}

impl Args {
    /// Started by a service manager (`--service`), not by the core: the
    /// process lives until it is stopped (SIGTERM) and keeps its socket for
    /// the core to connect again, instead of ending when the core's pipe on
    /// its standard input closes (under a service manager that input is
    /// `/dev/null`, at its end at once).
    pub fn service(&self) -> bool {
        self.rest.iter().any(|a| a == "--service")
    }

    pub fn parse(args: &[String]) -> Result<Args, String> {
        let mut endpoint = None;
        let mut data_dir = None;
        let mut memory_mib = None;
        let mut core_uid = None;
        let mut rest = Vec::new();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            let mut val = |name: &str| it.next().cloned().ok_or_else(|| format!("{name} needs a value"));
            match a.as_str() {
                "--endpoint" => endpoint = Some(val("--endpoint")?),
                "--data" => data_dir = Some(PathBuf::from(val("--data")?)),
                "--memory-mib" => {
                    memory_mib = Some(
                        val("--memory-mib")?
                            .parse()
                            .map_err(|_| "--memory-mib needs a number")?,
                    )
                }
                "--core-uid" => {
                    core_uid = Some(
                        val("--core-uid")?
                            .parse()
                            .map_err(|_| "--core-uid needs a number")?,
                    )
                }
                _ => rest.push(a.clone()),
            }
        }
        Ok(Args {
            endpoint: endpoint.ok_or("--endpoint is needed")?,
            data_dir: data_dir.ok_or("--data is needed")?,
            memory_mib,
            core_uid,
            rest,
        })
    }
}

/// Holds the process to its memory cap: a limit on its data segment the
/// kernel enforces (`RLIMIT_DATA`). Where the host has no such limit
/// (Windows), nothing happens and `false` is returned.
pub fn limit_memory(mib: u64) -> bool {
    #[cfg(unix)]
    {
        use nix::sys::resource::{Resource, rlim_t, setrlimit};
        // rlim_t is 32 bits wide on 32-bit Android: a cap beyond it is no cap there.
        #[allow(
            clippy::unnecessary_fallible_conversions,
            reason = "rlim_t is u64 on most hosts and u32 on 32-bit Android"
        )]
        let bytes = rlim_t::try_from(mib.saturating_mul(1024 * 1024)).unwrap_or(rlim_t::MAX);
        setrlimit(Resource::RLIMIT_DATA, bytes, bytes).is_ok()
    }
    #[cfg(not(unix))]
    {
        let _ = mib;
        false
    }
}

/// Copies the files of `from` into the empty folder `to` and lists them
/// with their sizes and hashes, for a `backup` answer. For modules whose
/// data is a few small files that are written whole. The subfolder
/// [`homesm_protocol::PRIVATE_DIR`] (`private/`) of `from`, where a module
/// keeps its keys and tokens, is left out: it is in no backup.
pub fn copy_for_backup(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<BackupResult> {
    use sha2::{Digest, Sha256};
    let mut files = Vec::new();
    std::fs::create_dir_all(to)?;
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let dir = from.join(&rel);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let name = rel.join(e.file_name());
            let ty = e.file_type()?;
            if rel.as_os_str().is_empty() && e.file_name() == homesm_protocol::PRIVATE_DIR {
                continue; // keys and tokens: in no backup
            }
            if ty.is_dir() {
                std::fs::create_dir_all(to.join(&name))?;
                stack.push(name);
            } else if ty.is_file() {
                let bytes = std::fs::read(e.path())?;
                std::fs::write(to.join(&name), &bytes)?;
                // The copy keeps the file's permissions: a private key stays private.
                if let Ok(meta) = e.metadata() {
                    let _ = std::fs::set_permissions(to.join(&name), meta.permissions());
                }
                let hash = Sha256::digest(&bytes);
                let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
                files.push(homesm_protocol::BackupFile::new(
                    name.to_string_lossy().replace('\\', "/"),
                    bytes.len() as u64,
                    hex,
                ));
            }
        }
    }
    if files.is_empty() {
        // The protocol needs at least one file: write a marker.
        let marker = b"{\"empty\":true}\n";
        std::fs::write(to.join("empty.json"), marker)?;
        let hash = Sha256::digest(marker);
        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        files.push(homesm_protocol::BackupFile::new(
            "empty.json",
            marker.len() as u64,
            hex,
        ));
    }
    Ok(BackupResult::new(files))
}

/// SSDP: finding UPnP devices on the home network, and hearing them announce themselves.
pub mod ssdp;

/// HTTPS to services on the internet, for modules that turn on the feature `https`.
#[cfg(feature = "https")]
pub mod https;

/// HTTP to machines on the home network, over TLS with the certificate they
/// showed when added, for modules that turn on the feature `https`.
#[cfg(feature = "https")]
pub mod local;

#[cfg(feature = "pictures")]
pub mod pictures;

#[cfg(feature = "xml")]
pub mod xml;

#[cfg(test)]
mod broken_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args() {
        let a: Vec<String> = [
            "--endpoint",
            "/run/x.sock",
            "--data",
            "/var/x",
            "--memory-mib",
            "8",
            "extra",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let p = Args::parse(&a).unwrap();
        assert_eq!(p.endpoint, "/run/x.sock");
        assert_eq!(p.memory_mib, Some(8));
        assert_eq!(p.rest, vec!["extra".to_string()]);
        assert!(!p.service());
        let mut s = a.clone();
        s.push("--service".into());
        assert!(Args::parse(&s).unwrap().service());
        assert!(Args::parse(&["--data".into(), "x".into()]).is_err());
    }

    /// A module's `private/` is in no backup the kit makes; everything else
    /// is, a folder named so deeper down included.
    #[test]
    fn private_is_in_no_backup() {
        let dir = std::env::temp_dir().join(format!("homesm-kit-backup-{}", homesm_base::ids::random(8)));
        let (from, to) = (dir.join("data"), dir.join("copy"));
        std::fs::create_dir_all(from.join("private")).unwrap();
        std::fs::create_dir_all(from.join("peers/private")).unwrap();
        std::fs::write(
            from.join("settings.json"),
            b"{\"endpoint\":\"vpn.example.org:51820\"}",
        )
        .unwrap();
        std::fs::write(from.join("private/key"), b"a private key").unwrap();
        std::fs::write(from.join("peers/private/note"), b"kept").unwrap();
        let r = copy_for_backup(&from, &to).unwrap();
        let listed = serde_json::to_value(&r).unwrap().to_string();
        assert!(to.join("settings.json").is_file());
        assert!(to.join("peers/private/note").is_file());
        assert!(!to.join("private").exists());
        assert!(
            listed.contains("settings.json") && !listed.contains("private/key"),
            "{listed}"
        );
        // Only keys: the backup is the protocol's marker.
        let (only, copy) = (dir.join("only"), dir.join("copy2"));
        std::fs::create_dir_all(only.join("private")).unwrap();
        std::fs::write(only.join("private/key"), b"a private key").unwrap();
        let r = copy_for_backup(&only, &copy).unwrap();
        assert!(
            serde_json::to_value(&r)
                .unwrap()
                .to_string()
                .contains("empty.json")
        );
        assert!(!copy.join("private").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
