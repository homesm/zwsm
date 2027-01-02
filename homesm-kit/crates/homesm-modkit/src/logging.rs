//! Logging to standard error, where the core's module host keeps each
//! module's last lines: one line per event, after the names and fields of the
//! spans it happened in, `WARN network{id=office}: cannot open the port error=…`.
//! A module that runs several networks puts each one's work in a span, and the
//! line says which network it is about.

use std::cell::RefCell;
use std::fmt::{self, Write as _};
use std::sync::{Mutex, MutexGuard, PoisonError};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};
use tracing_core::span::Current;

/// Spans kept open at once. A span opened past them logs as its parent.
const SPANS: usize = 256;
/// Bytes of a span's prefix: its parents' and its own names and fields.
const PREFIX: usize = 256;
/// Spans entered at once on one thread; the deeper ones are not shown.
const ENTERED: usize = 32;
/// The id of a span that is not kept: the store was full and it has no parent.
const UNKEPT: u64 = u64::MAX;

thread_local! {
    /// The spans this thread is in, the innermost last.
    static STACK: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

/// Sets up logging to standard error, where the core's module host collects
/// the last lines of each module. `HOMESM_LOG` chooses how many: `info`, or
/// `debug`, `trace`, `warn`.
pub fn init_logging(module: &str) {
    let level = std::env::var("HOMESM_LOG").unwrap_or_default();
    let max = match level.as_str() {
        "debug" => Level::DEBUG,
        "trace" => Level::TRACE,
        "warn" => Level::WARN,
        _ => Level::INFO,
    };
    let _ = module;
    let write: fn(Level, &str) = |level, line| eprintln!("{level} {line}");
    let _ = tracing::subscriber::set_global_default(Logger::new(max, write));
}

/// A minimal subscriber: one line per event, `LEVEL outer{a=1}:inner{b=2}: message c=3`.
struct Logger {
    max: Level,
    spans: Mutex<Spans>,
    write: fn(Level, &str),
}

/// The open spans. A span's id is its slot and the slot's generation, so an
/// id that outlived its span finds nothing.
#[derive(Default)]
struct Spans {
    slots: Vec<Slot>,
}

struct Slot {
    /// Handles to the span; 0 for a free slot.
    refs: usize,
    generation: u32,
    meta: &'static Metadata<'static>,
    /// `outer{a=1}:inner{b=2}`, at most `PREFIX` bytes.
    prefix: String,
    /// Whether `prefix` ends with the span's own fields in braces.
    braces: bool,
}

impl Spans {
    fn index(&self, id: u64) -> Option<usize> {
        let index = usize::try_from(id & 0xffff_ffff).ok()?.checked_sub(1)?;
        let slot = self.slots.get(index)?;
        (slot.refs > 0 && u64::from(slot.generation) == id >> 32).then_some(index)
    }

    fn get(&self, id: u64) -> Option<&Slot> {
        self.slots.get(self.index(id)?)
    }

    fn get_mut(&mut self, id: u64) -> Option<&mut Slot> {
        let index = self.index(id)?;
        self.slots.get_mut(index)
    }

    /// Keeps a span and gives its id; `None` while `SPANS` are open.
    fn insert(&mut self, meta: &'static Metadata<'static>, prefix: String, braces: bool) -> Option<u64> {
        let index = match self.slots.iter().position(|s| s.refs == 0) {
            Some(index) => index,
            None if self.slots.len() < SPANS => {
                self.slots.push(Slot {
                    refs: 0,
                    generation: 0,
                    meta,
                    prefix: String::new(),
                    braces,
                });
                self.slots.len() - 1
            }
            None => return None,
        };
        let slot = self.slots.get_mut(index)?;
        *slot = Slot {
            refs: 1,
            generation: slot.generation,
            meta,
            prefix,
            braces,
        };
        Some((u64::from(slot.generation) << 32) | (index as u64 + 1))
    }
}

/// The span this thread is in.
fn current() -> Option<u64> {
    STACK
        .try_with(|s| s.try_borrow().ok().and_then(|s| s.last().copied()))
        .ok()
        .flatten()
}

/// Writes into a span's prefix up to one byte short of `PREFIX`, which leaves
/// room for the closing brace; the rest is dropped.
struct Limited<'a>(&'a mut String);

impl fmt::Write for Limited<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let mut n = s.len().min((PREFIX - 1).saturating_sub(self.0.len()));
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        self.0.push_str(s.get(..n).unwrap_or_default());
        Ok(())
    }
}

/// A span's fields, `{a=1 b=2` (the brace closed by the caller).
struct Fields<'a> {
    text: &'a mut String,
    braces: bool,
}

impl Visit for Fields<'_> {
    fn record_debug(&mut self, f: &Field, v: &dyn fmt::Debug) {
        let open = if self.braces { ' ' } else { '{' };
        self.braces = true;
        let _ = write!(Limited(&mut *self.text), "{open}{}={v:?}", f.name());
    }
}

/// An event's line: the message, then its other fields.
struct Line(String);

impl Visit for Line {
    fn record_debug(&mut self, f: &Field, v: &dyn fmt::Debug) {
        if f.name() == "message" {
            let _ = write!(self.0, "{v:?}");
        } else {
            let _ = write!(self.0, " {}={v:?}", f.name());
        }
    }
}

impl Logger {
    fn new(max: Level, write: fn(Level, &str)) -> Self {
        Logger {
            max,
            spans: Mutex::default(),
            write,
        }
    }

    fn spans(&self) -> MutexGuard<'_, Spans> {
        self.spans.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

// The store is never locked while a field is formatted: a field's `Debug` may log.
impl Subscriber for Logger {
    fn enabled(&self, m: &Metadata<'_>) -> bool {
        *m.level() <= self.max
    }

    fn new_span(&self, a: &Attributes<'_>) -> Id {
        let parent = if a.is_contextual() {
            current()
        } else {
            a.parent().map(Id::into_u64)
        };
        let mut prefix = String::new();
        if let Some(p) = parent
            && let Some(slot) = self.spans().get(p)
        {
            let _ = write!(Limited(&mut prefix), "{}:", slot.prefix);
        }
        let _ = Limited(&mut prefix).write_str(a.metadata().name());
        let mut fields = Fields {
            text: &mut prefix,
            braces: false,
        };
        a.record(&mut fields);
        let braces = fields.braces;
        if braces {
            prefix.push('}');
        }
        let mut spans = self.spans();
        if let Some(id) = spans.insert(a.metadata(), prefix, braces) {
            return Id::from_u64(id);
        }
        // The store is full: the span is its parent once more.
        match parent.and_then(|p| Some((p, spans.get_mut(p)?))) {
            Some((p, slot)) => {
                slot.refs = slot.refs.saturating_add(1);
                Id::from_u64(p)
            }
            None => Id::from_u64(UNKEPT),
        }
    }

    fn record(&self, id: &Id, values: &Record<'_>) {
        let mut more = String::new();
        values.record(&mut Fields {
            text: &mut more,
            braces: false,
        });
        // `{a=1 b=2`: the fields after their brace.
        let Some(more) = more.get(1..).filter(|m| !m.is_empty()) else {
            return;
        };
        let mut spans = self.spans();
        let Some(slot) = spans.get_mut(id.into_u64()) else {
            return;
        };
        if slot.braces {
            slot.prefix.pop();
        }
        let open = if slot.braces { ' ' } else { '{' };
        let _ = write!(Limited(&mut slot.prefix), "{open}{more}");
        slot.prefix.push('}');
        slot.braces = true;
    }

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, e: &Event<'_>) {
        let span = if e.is_contextual() {
            current()
        } else {
            e.parent().map(Id::into_u64)
        };
        let mut line = Line(String::new());
        if let Some(id) = span
            && let Some(slot) = self.spans().get(id)
        {
            line.0.push_str(&slot.prefix);
            line.0.push_str(": ");
        }
        e.record(&mut line);
        (self.write)(*e.metadata().level(), &line.0);
    }

    fn enter(&self, id: &Id) {
        let _ = STACK.try_with(|s| {
            if let Ok(mut s) = s.try_borrow_mut()
                && s.len() < ENTERED
            {
                s.push(id.into_u64());
            }
        });
    }

    fn exit(&self, id: &Id) {
        let id = id.into_u64();
        let _ = STACK.try_with(|s| {
            if let Ok(mut s) = s.try_borrow_mut()
                && let Some(i) = s.iter().rposition(|&x| x == id)
            {
                s.remove(i);
            }
        });
    }

    fn clone_span(&self, id: &Id) -> Id {
        if let Some(slot) = self.spans().get_mut(id.into_u64()) {
            slot.refs = slot.refs.saturating_add(1);
        }
        id.clone()
    }

    fn try_close(&self, id: Id) -> bool {
        let mut spans = self.spans();
        let Some(slot) = spans.get_mut(id.into_u64()) else {
            return false;
        };
        slot.refs -= 1;
        if slot.refs > 0 {
            return false;
        }
        slot.generation = slot.generation.wrapping_add(1);
        slot.prefix = String::new();
        true
    }

    fn current_span(&self) -> Current {
        let Some(id) = current() else {
            return Current::none();
        };
        match self.spans().get(id) {
            Some(slot) => Current::new(Id::from_u64(id), slot.meta),
            None => Current::none(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    thread_local! {
        static LINES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    fn capture(level: Level, line: &str) {
        LINES.with(|l| l.borrow_mut().push(format!("{level} {line}")));
    }

    fn lines() -> Vec<String> {
        LINES.with(|l| l.take())
    }

    fn logger() -> Arc<Logger> {
        Arc::new(Logger::new(Level::TRACE, capture))
    }

    fn open(logger: &Logger) -> usize {
        logger.spans().slots.iter().filter(|s| s.refs > 0).count()
    }

    #[test]
    fn a_line_in_a_span_carries_its_fields() {
        tracing::subscriber::with_default(logger(), || {
            tracing::warn!("outside");
            let network = tracing::info_span!("network", id = %"office");
            let _in = network.enter();
            tracing::warn!(error = "busy", "cannot open the controller's port");
        });
        assert_eq!(
            lines(),
            [
                "WARN outside",
                "WARN network{id=office}: cannot open the controller's port error=\"busy\""
            ]
        );
    }

    #[test]
    fn nested_spans_and_tasks_carry_their_parents() {
        tracing::subscriber::with_default(logger(), || {
            let network = tracing::info_span!("network", id = %"office");
            let current = network.in_scope(|| {
                let node = tracing::debug_span!("node", node = 5, step = tracing::field::Empty);
                node.in_scope(|| tracing::info!("interview"));
                node.record("step", "values");
                node.in_scope(|| tracing::info!("interview"));
                tracing::Span::current()
            });
            tracing::info!("outside");
            // What a task spawned with `in_current_span` keeps.
            current.in_scope(|| tracing::info!("in a task"));
            let send = tracing::info_span!(parent: &network, "send");
            send.in_scope(|| tracing::info!(to = 3, "sent"));
            let root = tracing::info_span!(parent: None, "root");
            network.in_scope(|| root.in_scope(|| tracing::info!("alone")));
        });
        assert_eq!(
            lines(),
            [
                "INFO network{id=office}:node{node=5}: interview",
                "INFO network{id=office}:node{node=5 step=\"values\"}: interview",
                "INFO outside",
                "INFO network{id=office}: in a task",
                "INFO network{id=office}:send: sent to=3",
                "INFO root: alone",
            ]
        );
    }

    // tracing drops what is logged while the logger works on the same thread;
    // the logger must not hang on it.
    #[test]
    fn a_field_that_logs_does_not_hang_the_logger() {
        struct Loud;
        impl fmt::Debug for Loud {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                tracing::info!("formatting");
                f.write_str("loud")
            }
        }
        tracing::subscriber::with_default(logger(), || {
            let span = tracing::info_span!("network", id = ?Loud);
            span.in_scope(|| tracing::info!(value = ?Loud, "read"));
        });
        assert_eq!(lines(), ["INFO network{id=loud}: read value=loud"]);
    }

    #[test]
    fn a_closed_span_is_freed_and_the_store_is_bounded() {
        let logger = logger();
        tracing::subscriber::with_default(logger.clone(), || {
            let network = tracing::info_span!("network", id = %"office");
            let first = network.id().map(|id| id.into_u64());
            let copy = network.clone();
            drop(network);
            assert_eq!(open(&logger), 1, "a clone keeps the span open");
            drop(copy);
            assert_eq!(open(&logger), 0);
            assert!(logger.spans().slots.iter().all(|s| s.prefix.capacity() == 0));

            // The slot is used again under another id.
            let network = tracing::info_span!("network", id = %"garage");
            assert_ne!(network.id().map(|id| id.into_u64()), first);
            assert!(first.is_some_and(|id| logger.spans().get(id).is_none()));

            // Past the limit, a span logs as its parent.
            let nodes: Vec<_> =
                network.in_scope(|| (0..SPANS + 10).map(|n| tracing::info_span!("node", n)).collect());
            assert_eq!(open(&logger), SPANS);
            nodes[0].in_scope(|| tracing::info!("early"));
            nodes[SPANS + 5].in_scope(|| tracing::info!("late"));
            drop(nodes);
            assert_eq!(open(&logger), 1);

            // A long field is cut on a character's boundary.
            let long = tracing::info_span!(parent: None, "long", text = %"é".repeat(PREFIX));
            long.in_scope(|| tracing::info!("cut"));
            assert!(logger.spans().slots.iter().all(|s| s.prefix.len() <= PREFIX));
            drop(long);
            drop(network);
            assert_eq!(open(&logger), 0);
        });
        let lines = lines();
        assert_eq!(
            lines[..2],
            [
                "INFO network{id=garage}:node{n=0}: early",
                "INFO network{id=garage}: late"
            ]
        );
        assert!(lines[2].starts_with("INFO long{text=éé") && lines[2].ends_with("é}: cut"));
    }
}
