//! The calendar messages of the module protocol (`module-protocol.md`,
//! "Calendars"): the index a module that offers [`crate::offer::CALENDAR`]
//! keeps in the core (`calendar.horizon`), the ranges the core asks of it
//! (`calendar.range`), the calendars a person looks at (`calendar.watch`),
//! how each stands with its account (`calendar.state`) and what its owner
//! chose for it (`calendar.configure`), and the calendars one module hands
//! to another through the core (`calendar.handover`, `calendar.adopt`).
//! Built with their constructors and setters, as every message is.

use homesm_base::Cause;
use serde::{Deserialize, Serialize};

use crate::Maybe;

/// Occurrences in one `calendar.horizon`'s `upsert`, and ids in its `remove`.
pub const MAX_HORIZON_ITEMS: usize = 500;
/// The occurrences the core's index takes of one calendar.
pub const MAX_CALENDAR_OCCURRENCES: usize = 500;
/// Occurrences in one page of `calendar.range`, and when `count` is left out.
pub const MAX_RANGE_COUNT: u32 = 500;
/// Days one `calendar.range` in mode `days` covers.
pub const MAX_RANGE_DAYS: u32 = 400;
/// Calendars in one `calendar.watch`.
pub const MAX_WATCH: usize = 20;
/// How far ahead `calendar.watch`'s `until` may be, milliseconds.
pub const MAX_WATCH_MS: i64 = 5 * 60 * 1000;
/// Calendars in one `calendar.handover` or `calendar.adopt`.
pub const MAX_HANDOVER: usize = 16;
/// The fewest minutes between reads of a calendar (`calendar.configure`,
/// a handed-over entry's `every`).
pub const MIN_EVERY: u32 = 5;
/// The most minutes between reads of a calendar.
pub const MAX_EVERY: u32 = 60;
/// Characters of an account's id in `calendar.state`.
pub const MAX_ACCOUNT_ID: usize = 64;
/// Accounts in one occurrence's `attendees`.
pub const MAX_ATTENDEES: usize = 10;
/// The objects a module keeps of one external calendar.
pub const MAX_OBJECTS: u32 = 5_000;

/// One occurrence of a calendar's event: [`CalendarOccurrence::new`].
/// Times are milliseconds since 1970 (UTC); an occurrence of whole days is
/// `all_day`, from its first midnight to the midnight after its last day in
/// `zone`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CalendarOccurrence {
    /// The event's id, `~` and the occurrence's original start; a single
    /// event's is its event id.
    pub occurrence: String,
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
    pub starts: i64,
    pub ends: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_day: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// `confirmed` (when left out), `tentative` or `cancelled`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Whether its time counts as busy; true when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
    /// Attendees other than the account itself, or another's organiser:
    /// never changed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub meeting: bool,
    /// A meeting the account's own attendee declined: shown only to those
    /// who ask for declined meetings.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub declined: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub repeats: bool,
    /// An occurrence of a series changed on its own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub changed: bool,
    /// Minutes before it starts, at most 3.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reminders: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colour: Option<String>,
    /// The HomeSM event this is a copy of, as the module recorded it when
    /// it wrote the copy; never from a property read in the account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_of: Option<String>,
    /// The rule and run that wrote it, from the module's own store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Cause>,
    /// The module's own accounts among its attendees, by
    /// [`CalendarAccountState::id`], at most [`MAX_ATTENDEES`]; never an
    /// address.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attendees: Vec<String>,
}

impl CalendarOccurrence {
    pub fn new(occurrence: impl Into<String>, event: impl Into<String>, starts: i64, ends: i64) -> Self {
        CalendarOccurrence {
            occurrence: occurrence.into(),
            event: event.into(),
            starts,
            ends,
            ..CalendarOccurrence::default()
        }
    }
    pub fn uid(mut self, v: impl Maybe<String>) -> Self {
        self.uid = v.maybe();
        self
    }
    pub fn all_day(mut self, v: bool) -> Self {
        self.all_day = v;
        self
    }
    pub fn zone(mut self, v: impl Maybe<String>) -> Self {
        self.zone = v.maybe();
        self
    }
    pub fn title(mut self, v: impl Maybe<String>) -> Self {
        self.title = v.maybe();
        self
    }
    pub fn place(mut self, v: impl Maybe<String>) -> Self {
        self.place = v.maybe();
        self
    }
    pub fn tags(mut self, v: Vec<String>) -> Self {
        self.tags = v;
        self
    }
    pub fn status(mut self, v: impl Maybe<String>) -> Self {
        self.status = v.maybe();
        self
    }
    pub fn busy(mut self, v: Option<bool>) -> Self {
        self.busy = v;
        self
    }
    pub fn private(mut self, v: bool) -> Self {
        self.private = v;
        self
    }
    pub fn meeting(mut self, v: bool) -> Self {
        self.meeting = v;
        self
    }
    pub fn declined(mut self, v: bool) -> Self {
        self.declined = v;
        self
    }
    pub fn repeats(mut self, v: bool) -> Self {
        self.repeats = v;
        self
    }
    pub fn changed(mut self, v: bool) -> Self {
        self.changed = v;
        self
    }
    pub fn reminders(mut self, v: Vec<u32>) -> Self {
        self.reminders = v;
        self
    }
    pub fn colour(mut self, v: impl Maybe<String>) -> Self {
        self.colour = v.maybe();
        self
    }
    pub fn copy_of(mut self, v: impl Maybe<String>) -> Self {
        self.copy_of = v.maybe();
        self
    }
    pub fn origin(mut self, v: impl Maybe<Cause>) -> Self {
        self.origin = v.maybe();
        self
    }
    pub fn attendees(mut self, v: Vec<String>) -> Self {
        self.attendees = v;
        self
    }
}

/// `calendar.horizon`, from the module: what the core's index holds of one
/// calendar from `from` to `to` ([`CalendarHorizon::new`]). `version` goes
/// up by one with each message of that calendar. A full set is one message
/// or more, the first with `full`, each but the last with `more`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CalendarHorizon {
    pub calendar: String,
    pub version: u64,
    pub from: i64,
    pub to: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub full: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upsert: Vec<CalendarOccurrence>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<String>,
    /// With `full`: occurrences past the index's limit of one calendar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_out: Option<u32>,
}

impl CalendarHorizon {
    pub fn new(calendar: impl Into<String>, version: u64, from: i64, to: i64) -> Self {
        CalendarHorizon {
            calendar: calendar.into(),
            version,
            from,
            to,
            ..CalendarHorizon::default()
        }
    }
    /// The first message of a full set.
    pub fn full(mut self, v: bool) -> Self {
        self.full = v;
        self
    }
    /// Another message of the same full set follows.
    pub fn more(mut self, v: bool) -> Self {
        self.more = v;
        self
    }
    pub fn upsert(mut self, v: Vec<CalendarOccurrence>) -> Self {
        self.upsert = v;
        self
    }
    pub fn remove(mut self, v: Vec<String>) -> Self {
        self.remove = v;
        self
    }
    pub fn left_out(mut self, v: Option<u32>) -> Self {
        self.left_out = v;
        self
    }
}

/// How `calendar.range` answers: a page of occurrences, or the days.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RangeMode {
    #[default]
    Items,
    Days,
}

/// `calendar.range`, from the core: [`CalendarRangeParams::new`]. Sent only
/// to a module that offers [`crate::offer::CALENDAR`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CalendarRangeParams {
    pub calendar: String,
    pub from: i64,
    pub to: i64,
    pub mode: RangeMode,
    /// Mode `days`: the time zone whose dates count; the calendar's own
    /// when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    /// That event alone, whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    #[serde(default)]
    pub start: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
}

impl CalendarRangeParams {
    pub fn new(calendar: impl Into<String>, from: i64, to: i64, mode: RangeMode) -> Self {
        CalendarRangeParams {
            calendar: calendar.into(),
            from,
            to,
            mode,
            ..CalendarRangeParams::default()
        }
    }
    pub fn zone(mut self, v: impl Maybe<String>) -> Self {
        self.zone = v.maybe();
        self
    }
    pub fn event(mut self, v: impl Maybe<String>) -> Self {
        self.event = v.maybe();
        self
    }
    pub fn start(mut self, v: u32) -> Self {
        self.start = v;
        self
    }
    pub fn count_of(mut self, v: Option<u32>) -> Self {
        self.count = v;
        self
    }
    /// How many occurrences were asked for, within the limit.
    pub fn count(&self) -> u32 {
        self.count.unwrap_or(MAX_RANGE_COUNT).clamp(1, MAX_RANGE_COUNT)
    }
}

/// HomeSM's version of the fields that clashed when the account's change
/// won, kept 30 days: [`OtherVersion::new`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct OtherVersion {
    pub until: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all_day: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<String>,
}

impl OtherVersion {
    pub fn new(until: i64) -> Self {
        OtherVersion {
            until,
            ..OtherVersion::default()
        }
    }
}

/// With `calendar.range`'s `event`: what the event holds beyond its
/// occurrences ([`EventWhole::new`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct EventWhole {
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub except: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<OtherVersion>,
}

impl EventWhole {
    pub fn new(event: impl Into<String>) -> Self {
        EventWhole {
            event: event.into(),
            ..EventWhole::default()
        }
    }
    pub fn notes(mut self, v: impl Maybe<String>) -> Self {
        self.notes = v.maybe();
        self
    }
    pub fn repeat(mut self, v: impl Maybe<String>) -> Self {
        self.repeat = v.maybe();
        self
    }
    pub fn except(mut self, v: Vec<String>) -> Self {
        self.except = v;
        self
    }
    pub fn other(mut self, v: impl Maybe<OtherVersion>) -> Self {
        self.other = v.maybe();
        self
    }
}

/// The answer to `calendar.range` in mode `items`: how many occurrences
/// the range holds and the page asked for ([`CalendarPage::new`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CalendarPage {
    pub calendar: String,
    pub total: u32,
    #[serde(default)]
    pub start: u32,
    pub items: Vec<CalendarOccurrence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whole: Option<EventWhole>,
    /// Without `event`: the calendar's `calendar.horizon` version as the
    /// module holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
    /// With `to`, when the range asked reaches past the module's window:
    /// the stretch the answer covers ([`Covered`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<i64>,
}

/// The stretch a `calendar.range` answer covers when the module's window
/// cut the range asked: what lies outside it was left out, not found
/// empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Covered {
    pub from: i64,
    pub to: i64,
}

impl CalendarPage {
    pub fn new(calendar: impl Into<String>, total: u32, start: u32, items: Vec<CalendarOccurrence>) -> Self {
        CalendarPage {
            calendar: calendar.into(),
            total,
            start,
            items,
            whole: None,
            version: None,
            from: None,
            to: None,
        }
    }
    pub fn whole(mut self, v: impl Maybe<EventWhole>) -> Self {
        self.whole = v.maybe();
        self
    }
    pub fn version(mut self, v: Option<u64>) -> Self {
        self.version = v;
        self
    }
    /// The stretch it covers, when the module's window cut the range.
    pub fn covered(mut self, c: Option<Covered>) -> Self {
        self.from = c.map(|c| c.from);
        self.to = c.map(|c| c.to);
        self
    }
    /// The stretch it covers, when the module said its window cut it.
    pub fn cut(&self) -> Option<Covered> {
        Some(Covered {
            from: self.from?,
            to: self.to?,
        })
    }
}

/// One day of `calendar.range` in mode `days`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct DayCount {
    /// `2026-11-24`.
    pub date: String,
    pub count: u32,
}

impl DayCount {
    pub fn new(date: impl Into<String>, count: u32) -> Self {
        DayCount {
            date: date.into(),
            count,
        }
    }
}

/// The answer to `calendar.range` in mode `days`: the days that have
/// occurrences ([`CalendarDays::new`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CalendarDays {
    pub calendar: String,
    pub days: Vec<DayCount>,
    /// With `to`, when the range asked reaches past the module's window:
    /// the stretch the answer covers ([`Covered`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<i64>,
}

impl CalendarDays {
    pub fn new(calendar: impl Into<String>, days: Vec<DayCount>) -> Self {
        CalendarDays {
            calendar: calendar.into(),
            days,
            from: None,
            to: None,
        }
    }
    /// The stretch it covers, when the module's window cut the range.
    pub fn covered(mut self, c: Option<Covered>) -> Self {
        self.from = c.map(|c| c.from);
        self.to = c.map(|c| c.to);
        self
    }
}

/// `calendar.watch`, from the core: a person looks at these calendars
/// until `until` ([`CalendarWatchParams::new`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CalendarWatchParams {
    pub calendars: Vec<String>,
    pub until: i64,
}

impl CalendarWatchParams {
    pub fn new(calendars: Vec<String>, until: i64) -> Self {
        CalendarWatchParams { calendars, until }
    }
}

/// `calendar.configure`, from the core: what a calendar's owner chose for
/// it ([`CalendarConfigureParams::new`]). Sent only to a module that offers
/// [`crate::offer::CALENDAR`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CalendarConfigureParams {
    pub calendar: String,
    /// Minutes between reads, [`MIN_EVERY`] to [`MAX_EVERY`].
    pub every: u32,
    /// A CalDAV or iCloud calendar: written as well as read.
    pub edit: bool,
    /// The time zone of the calendar's home: `calendar.horizon` starts,
    /// as the core's index does, at the start of the day before the
    /// home's today, and moves on at the home's midnight. At most
    /// [`MAX_ZONE`] characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
}

/// Characters of `calendar.configure`'s `zone`.
pub const MAX_ZONE: usize = 64;

impl CalendarConfigureParams {
    pub fn new(calendar: impl Into<String>, every: u32, edit: bool) -> Self {
        CalendarConfigureParams {
            calendar: calendar.into(),
            every: every.clamp(MIN_EVERY, MAX_EVERY),
            edit,
            zone: None,
        }
    }
    pub fn zone(mut self, v: impl Maybe<String>) -> Self {
        self.zone = v.maybe().filter(|z| !z.is_empty() && z.len() <= MAX_ZONE);
        self
    }
}

/// How a calendar stands with its account (`calendar.state`), the most
/// urgent that holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncState {
    #[default]
    Ok,
    /// More objects than the module keeps.
    TooLarge,
    /// Its last copy, not read since its read was due.
    Stale,
    /// The account refused its sign-in.
    SignInAgain,
    /// The account cannot be reached.
    Unreachable,
}

/// What an account lets HomeSM do in a calendar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountWrite {
    /// The account gave the permission to write.
    Granted,
    /// Reading only, until its owner gives the permission (the set-up
    /// conversation of purpose [`crate::purpose::WRITE`]).
    NotGranted,
    /// CalDAV or iCloud, written as the calendar's `edit` chooses.
    Password,
    /// Never written: a link, or a calendar shared to read only.
    #[default]
    None,
}

/// The account of a calendar in `calendar.state`
/// ([`CalendarAccountState::new`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CalendarAccountState {
    /// The module's own id of the account, the same for each of its
    /// calendars, at most [`MAX_ACCOUNT_ID`] characters.
    pub id: String,
    /// `link`, `google`, `microsoft`, `icloud` or `caldav`.
    pub provider: String,
    pub write: AccountWrite,
    /// Google and Microsoft: `built_in` or `own`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// A calendar of the account itself; false for one shared with it,
    /// which starts as seen by its linker alone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own: bool,
}

impl CalendarAccountState {
    pub fn new(id: impl Into<String>, provider: &str, write: AccountWrite) -> Self {
        CalendarAccountState {
            id: id.into(),
            provider: provider.to_owned(),
            write,
            ..CalendarAccountState::default()
        }
    }
    pub fn app(mut self, v: impl Maybe<String>) -> Self {
        self.app = v.maybe();
        self
    }
    pub fn own(mut self, v: bool) -> Self {
        self.own = v;
        self
    }
}

/// `calendar.state`, from the module: how one calendar stands with its
/// account ([`CalendarState::new`]). Sent for each calendar after each
/// `subscribe` and whenever any of it changes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CalendarState {
    pub calendar: String,
    pub state: SyncState,
    /// When it last read the account, milliseconds since 1970 (UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synced_at: Option<i64>,
    /// The objects the module keeps of the calendar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objects: Option<u32>,
    /// With [`SyncState::TooLarge`]: the objects past [`MAX_OBJECTS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_out: Option<u32>,
    pub account: CalendarAccountState,
}

impl CalendarState {
    pub fn new(calendar: impl Into<String>, state: SyncState, account: CalendarAccountState) -> Self {
        CalendarState {
            calendar: calendar.into(),
            state,
            account,
            ..CalendarState::default()
        }
    }
    pub fn synced_at(mut self, v: Option<i64>) -> Self {
        self.synced_at = v;
        self
    }
    pub fn objects(mut self, v: Option<u32>) -> Self {
        self.objects = v;
        self
    }
    pub fn left_out(mut self, v: Option<u32>) -> Self {
        self.left_out = v;
        self
    }
}

/// A calendar handed from one module to another through the core: its
/// device id at the module that hands it over, what it is, and what
/// reading it needs, secrets included ([`CalendarEntry::new`]). Never a
/// name, a room or a right.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CalendarEntry {
    pub id: String,
    /// `link` or `google`.
    pub kind: String,
    pub time_zone: String,
    /// Minutes between reads.
    pub every: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write: Option<bool>,
    /// The minutes before an event that its `soon` comes, 0 to 1,440.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soon: Option<u32>,
}

impl std::fmt::Debug for CalendarEntry {
    /// The link and the token are secrets: never in a log.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CalendarEntry")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("time_zone", &self.time_zone)
            .field("every", &self.every)
            .field("calendar", &self.calendar)
            .field("client_id", &self.client_id)
            .field("write", &self.write)
            .field("soon", &self.soon)
            .finish_non_exhaustive()
    }
}

impl CalendarEntry {
    pub fn new(id: impl Into<String>, kind: &str, time_zone: impl Into<String>, every: u32) -> Self {
        CalendarEntry {
            id: id.into(),
            kind: kind.to_owned(),
            time_zone: time_zone.into(),
            every,
            ..CalendarEntry::default()
        }
    }
    pub fn url(mut self, v: impl Maybe<String>) -> Self {
        self.url = v.maybe();
        self
    }
    pub fn calendar(mut self, v: impl Maybe<String>) -> Self {
        self.calendar = v.maybe();
        self
    }
    pub fn refresh_token(mut self, v: impl Maybe<String>) -> Self {
        self.refresh_token = v.maybe();
        self
    }
    pub fn client_id(mut self, v: impl Maybe<String>) -> Self {
        self.client_id = v.maybe();
        self
    }
    pub fn write(mut self, v: Option<bool>) -> Self {
        self.write = v;
        self
    }
    pub fn soon(mut self, v: Option<u32>) -> Self {
        self.soon = v;
        self
    }
}

/// `calendar.handover`, from the core: without `drop`, the module answers
/// the calendars it hands over ([`CalendarEntries`]); with `drop`, it
/// forgets those for good.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CalendarHandoverParams {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drop: Vec<String>,
}

impl CalendarHandoverParams {
    /// Asks for the calendars.
    pub fn ask() -> Self {
        CalendarHandoverParams::default()
    }
    /// Forgets these calendars for good.
    pub fn drop_entries(ids: Vec<String>) -> Self {
        CalendarHandoverParams { drop: ids }
    }
}

/// The answer to `calendar.handover` without `drop`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CalendarEntries {
    pub entries: Vec<CalendarEntry>,
}

impl CalendarEntries {
    pub fn new(entries: Vec<CalendarEntry>) -> Self {
        CalendarEntries { entries }
    }
}

/// `calendar.adopt`, from the core to `calsync`: the calendars another
/// module handed over.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CalendarAdoptParams {
    pub entries: Vec<CalendarEntry>,
}

impl CalendarAdoptParams {
    pub fn new(entries: Vec<CalendarEntry>) -> Self {
        CalendarAdoptParams { entries }
    }
}

/// One entry taken over: its id at the module that handed it over, and its
/// device at `calsync`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Adopted {
    pub entry: String,
    pub device: String,
}

impl Adopted {
    pub fn new(entry: impl Into<String>, device: impl Into<String>) -> Self {
        Adopted {
            entry: entry.into(),
            device: device.into(),
        }
    }
}

/// The answer to `calendar.adopt`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CalendarAdopted {
    pub devices: Vec<Adopted>,
}

impl CalendarAdopted {
    pub fn new(devices: Vec<Adopted>) -> Self {
        CalendarAdopted { devices }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn an_occurrence_writes_only_what_it_holds() {
        let o = CalendarOccurrence::new("e1~20261124T083000Z", "e1", 1, 2)
            .title("School run")
            .repeats(true);
        let v = serde_json::to_value(&o).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"occurrence": "e1~20261124T083000Z", "event": "e1", "starts": 1, "ends": 2, "title": "School run", "repeats": true})
        );
        assert_eq!(serde_json::from_value::<CalendarOccurrence>(v).unwrap(), o);
    }

    #[test]
    fn an_entry_keeps_its_secrets_out_of_logs() {
        let e = CalendarEntry::new("gcal_1", "google", "Europe/London", 15).refresh_token("1//secret");
        let shown = format!("{e:?}");
        assert!(!shown.contains("secret"), "{shown}");
    }

    #[test]
    fn a_state_writes_only_what_it_holds() {
        let st = CalendarState::new(
            "gcal_1",
            SyncState::SignInAgain,
            CalendarAccountState::new("acc_1", "google", AccountWrite::NotGranted).own(true),
        )
        .synced_at(Some(7));
        let v = serde_json::to_value(&st).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"calendar": "gcal_1", "state": "sign_in_again", "synced_at": 7,
                "account": {"id": "acc_1", "provider": "google", "write": "not_granted", "own": true}})
        );
        assert_eq!(serde_json::from_value::<CalendarState>(v).unwrap(), st);
        assert_eq!(CalendarConfigureParams::new("gcal_1", 900, true).every, MAX_EVERY);
    }

    #[test]
    fn a_range_holds_its_count_to_the_limit() {
        let p = CalendarRangeParams::new("c", 0, 1, RangeMode::Items).count_of(Some(9_000));
        assert_eq!(p.count(), MAX_RANGE_COUNT);
        let p: CalendarRangeParams =
            serde_json::from_value(serde_json::json!({"calendar": "c", "from": 0, "to": 1, "mode": "days"}))
                .unwrap();
        assert_eq!((p.mode, p.count()), (RangeMode::Days, MAX_RANGE_COUNT));
    }
}
