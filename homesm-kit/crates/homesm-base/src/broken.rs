//! Broken input for tests of parsers: what devices and services send, damaged.
//!
//! No part of any program: a crate's tests compile this file themselves, with
//! `#[cfg(test)] #[path = "../../homesm-base/src/broken.rs"] mod broken;`.
//!
//! Each function takes real-looking examples (the seeds), damages them some
//! ten thousand times and gives every result to the parser. The random
//! numbers start from a fixed value, so a failure is the same on every
//! machine. When the parser panics, takes longer than [`SLOW`] or never
//! comes back ([`STUCK`]), the input is printed, ready to be a test of its own.

#![allow(dead_code, clippy::panic)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The longest one input may take: far more than any parser needs, so that
/// a busy machine fails no test.
const SLOW: Duration = Duration::from_secs(5);
/// After this long with one input the test is ended.
const STUCK: Duration = Duration::from_secs(60);
/// The longest input made; an insertion that would pass it is left out.
const MAX: usize = 64 * 1024;

/// xorshift64*: fixed and small.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.max(1))
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A number under `n`; 0 for 0.
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() >> 16) as usize % n.max(1)
    }

    fn pick<'a, T: ?Sized>(&mut self, of: &[&'a T]) -> &'a T {
        of[self.below(of.len())]
    }
}

/// The raw strings (`r#"…"#`) of a source file: the messages the tests
/// beside a parser show it, as seeds. `with` picks those that hold it.
pub fn samples<'a>(source: &'a str, with: &str) -> Vec<&'a str> {
    let found: Vec<&str> = source
        .split("r#\"")
        .skip(1)
        .filter_map(|s| s.split("\"#").next())
        .filter(|s| s.contains(with))
        .collect();
    assert!(!found.is_empty(), "the source has no sample with {with:?}");
    found
}

/// Damages `b` in one to four places.
pub fn damage(rng: &mut Rng, b: &mut Vec<u8>) {
    for _ in 0..=rng.below(4) {
        let at = rng.below(b.len());
        let any = rng.below(b.len() + 1);
        match rng.below(12) {
            0 if !b.is_empty() => b[at] ^= 1 << rng.below(8),
            1 if !b.is_empty() => b[at] = rng.next() as u8,
            // One off, as a length or a count that is wrong by a little.
            2 if !b.is_empty() => b[at] = b[at].wrapping_add(if rng.below(2) == 0 { 1 } else { 0xff }),
            3 => b.truncate(any),
            4 => drop(b.drain(..any.min(8))),
            5 => b.insert(any, rng.next() as u8),
            // A piece taken out, and a piece said twice.
            6 => {
                let end = (any + rng.below(16)).min(b.len());
                b.drain(any..end);
            }
            7 if b.len() < MAX => {
                let end = (any + 1 + rng.below(64)).min(b.len());
                let piece = b[any..end].to_vec();
                for _ in 0..=rng.below(8) {
                    b.splice(any..any, piece.iter().copied());
                }
            }
            // A length of one, two or four bytes with an extreme value.
            8 | 9 => {
                let value = [0x00, 0x7f, 0xff, 0x80, 0x01][rng.below(5)];
                let end = (any + [1, 2, 4, 8][rng.below(4)]).min(b.len());
                b[any..end].fill(value);
                if rng.below(3) == 0 && end > any {
                    b[end - 1] = rng.next() as u8;
                }
            }
            10 if b.len() < MAX => {
                let value = [0x00, 0x7f, 0xff, 0x80][rng.below(4)];
                let n = [1, 4, 16, 300][rng.below(4)];
                b.splice(any..any, std::iter::repeat_n(value, n));
            }
            _ => {
                let end = (any + 2).min(b.len());
                b[any..end].reverse();
            }
        }
    }
}

/// Words that trouble a parser of text: numbers past every range, what only
/// looks like a number, characters of several bytes, signs, nothing.
const WORDS: &[&str] = &[
    "",
    " ",
    "0",
    "-0",
    "-1",
    "1",
    "00",
    "0.0000000000000000000000000000001",
    "127",
    "128",
    "255",
    "256",
    "-128",
    "-129",
    "32768",
    "65535",
    "65536",
    "2147483647",
    "2147483648",
    "-2147483648",
    "4294967295",
    "4294967296",
    "9223372036854775807",
    "-9223372036854775808",
    "18446744073709551615",
    "18446744073709551616",
    "99999999999999999999999999999999999999999",
    "1e308",
    "-1e308",
    "1e999",
    "1e-320",
    "NaN",
    "nan",
    "inf",
    "-inf",
    "infinity",
    "null",
    "true",
    "+",
    "-",
    ".",
    ":",
    "::",
    ";",
    ",",
    "=",
    "%",
    "%4",
    "%zz",
    "/",
    "//",
    "?",
    "#",
    "@",
    "&",
    "&#",
    "&#x110000;",
    "\\",
    "\\u",
    "\"",
    "'",
    "(",
    ")",
    "[",
    "]",
    "{",
    "}",
    "{{",
    "}}",
    "{%",
    "%}",
    "<",
    ">",
    "</",
    "/>",
    "<!--",
    "<![CDATA[",
    "\r",
    "\n",
    "\r\n",
    "\r\n\r\n",
    "\t",
    "\0",
    "\u{7f}",
    "\u{85}",
    "é",
    "ß",
    "İ",
    "ẞ",
    "€",
    "€€€€",
    "漢字",
    "𝄞",
    "👩‍👩‍👧",
    "\u{301}",
    "\u{202e}",
    "\u{feff}",
    "\u{fffd}",
    "٣",
    "１",
    "00000000T000000Z",
    "99999999T999999Z",
    "-1-1-1",
    "0000-00-00T00:00:00Z",
    "262143-12-31T23:59:60+99:99",
];

/// A place in `s` that is no middle of a character.
fn place(rng: &mut Rng, s: &str) -> usize {
    let mut at = rng.below(s.len() + 1);
    while !s.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// The number or the word around `at`: what a person would call one value.
fn word(s: &str, at: usize) -> std::ops::Range<usize> {
    let part = |c: char| c.is_alphanumeric() || matches!(c, '.' | '-' | '_');
    let from = s[..at]
        .char_indices()
        .rev()
        .take_while(|(_, c)| part(*c))
        .last()
        .map_or(at, |(i, _)| i);
    let to = s[at..].find(|c| !part(c)).map_or(s.len(), |i| at + i);
    from..to
}

/// Damages `s` in one to four places; it stays text.
pub fn damage_text(rng: &mut Rng, s: &mut String) {
    for _ in 0..=rng.below(4) {
        let (a, b) = (place(rng, s), place(rng, s));
        let near = {
            let mut n = (a + rng.below(24)).min(s.len());
            while !s.is_char_boundary(n) {
                n -= 1;
            }
            n
        };
        match rng.below(13) {
            0 => s.truncate(a),
            1 => drop(s.drain(..a.min(near))),
            2 => drop(s.drain(a..near)),
            3 => drop(s.drain(a.min(b)..a.max(b))),
            4 if s.len() < MAX => {
                let piece = s[a..near].repeat(1 + rng.below(8));
                s.insert_str(a, &piece);
            }
            5 | 6 => s.insert_str(a, rng.pick(WORDS)),
            7..=9 => {
                let w = word(s, a);
                s.replace_range(w, rng.pick(WORDS));
            }
            10 => {
                let c = char::from_u32(rng.below(0x3000) as u32).unwrap_or('\u{fffd}');
                s.insert(a, c);
            }
            // Deep nesting, of whatever the format nests.
            11 if s.len() < MAX => {
                let open = rng.pick(&["[", "{", "(", "<a>", "{\"a\":", "((", "-", "not "]);
                s.insert_str(a, &open.repeat([3, 40, 2000][rng.below(3)]));
            }
            _ => {
                let c = (0x20 + rng.below(0x5f) as u8) as char;
                s.insert(a, c);
            }
        }
    }
}

/// What replaces a value in a JSON document.
const VALUES: &[&str] = &[
    "null",
    "true",
    "false",
    "0",
    "-0.0",
    "1",
    "-1",
    "100",
    "101",
    "255",
    "256",
    "-40000",
    "65536",
    "1e-300",
    "0.1",
    "1e18",
    "1e19",
    "-1e19",
    "1e308",
    "-1e308",
    "2147483647",
    "2147483648",
    "-2147483648",
    "4294967296",
    "9223372036854775807",
    "-9223372036854775808",
    "18446744073709551615",
    "[]",
    "{}",
    "[[]]",
    "[null]",
    "[0,0,0]",
    "[1,2,3,4,5,6,7,8,9]",
    "{\"a\":1}",
    "\"\"",
    "\" \"",
    "\"0\"",
    "\"-1\"",
    "\"on\"",
    "\"NaN\"",
    "\"inf\"",
    "\"1e999\"",
    "\"9223372036854775807\"",
    "\"99999999999999999999\"",
    "\"é\"",
    "\"€€€€€€\"",
    "\"a€\"",
    "\"𝄞𝄞𝄞\"",
    "\"#€€\"",
    "\"漢字漢字漢字漢字漢字漢字\"",
    "\"\\u0000\"",
    "\"AA:BB:CC:DD:EE:FF\"",
    "\"0000-00-00T00:00:00Z\"",
];

/// Where the values of a JSON document lie: every scalar that is no key,
/// and every object and list.
fn json_values(s: &str) -> Vec<std::ops::Range<usize>> {
    let b = s.as_bytes();
    let (mut out, mut open, mut i) = (Vec::new(), Vec::new(), 0);
    while i < b.len() {
        let from = i;
        match b[i] {
            b'{' | b'[' => open.push(i),
            b'}' | b']' => {
                if let Some(start) = open.pop() {
                    out.push(start..i + 1);
                }
            }
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                let after = b.iter().skip(i + 1).find(|c| !c.is_ascii_whitespace());
                if after != Some(&b':') {
                    out.push(from..(i + 1).min(b.len()));
                }
            }
            c if c == b'-' || c.is_ascii_alphanumeric() => {
                while i + 1 < b.len() && !b",]} \t\r\n".contains(&b[i + 1]) {
                    i += 1;
                }
                out.push(from..i + 1);
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Replaces one to five values of a JSON document, whose places
/// [`json_values`] gave; it stays JSON. A text in it is often only damaged,
/// so that it still looks like what was expected.
fn damage_json(rng: &mut Rng, s: &str, values: &[std::ops::Range<usize>]) -> String {
    let mut chosen: Vec<_> = (0..=rng.below(5))
        .filter_map(|_| values.get(rng.below(values.len())).cloned())
        .collect();
    chosen.sort_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
    let (mut out, mut at) = (String::with_capacity(s.len() + 64), 0);
    for r in chosen {
        // Inside one that is replaced already.
        if r.start < at {
            continue;
        }
        out.push_str(&s[at..r.start]);
        at = r.end;
        let text = s[r].strip_prefix('"').and_then(|t| t.strip_suffix('"'));
        match text {
            Some(t) if rng.below(2) == 0 && !t.contains('\\') => {
                let mut t = t.to_owned();
                damage_text(rng, &mut t);
                out.push('"');
                out.extend(t.chars().filter(|c| !matches!(c, '"' | '\\') && *c >= ' '));
                out.push('"');
            }
            _ => out.push_str(rng.pick(VALUES)),
        }
    }
    out.push_str(&s[at..]);
    out
}

/// Where the values of an XML document lie: the texts between its tags,
/// empty ones too, and the attributes' values.
fn xml_values(s: &str) -> Vec<std::ops::Range<usize>> {
    let (mut out, mut at, mut inside) = (Vec::new(), 0, false);
    for (i, c) in s.char_indices() {
        match c {
            '<' if !inside => {
                out.push(at..i);
                inside = true;
            }
            '>' if inside => {
                inside = false;
                at = i + 1;
            }
            '"' if inside => {
                // Every second quotation mark ends a value.
                if s[at..i].starts_with('\u{22}') {
                    out.push(at + 1..i);
                    at = i + 1;
                } else {
                    at = i;
                }
            }
            _ => {}
        }
    }
    out
}

/// Replaces one to five values of an XML document, whose places
/// [`xml_values`] gave; its tags stay as they are.
fn damage_xml(rng: &mut Rng, s: &str, values: &[std::ops::Range<usize>]) -> String {
    let mut chosen: Vec<_> = (0..=rng.below(5))
        .filter_map(|_| values.get(rng.below(values.len())).cloned())
        .collect();
    chosen.sort_by_key(|r| r.start);
    chosen.dedup();
    let (mut out, mut at) = (String::with_capacity(s.len() + 64), 0);
    for r in chosen {
        out.push_str(&s[at..r.start]);
        at = r.end;
        let mut t = s[r].to_owned();
        if rng.below(2) == 0 {
            damage_text(rng, &mut t);
        } else {
            t = rng.pick(WORDS).to_owned();
        }
        out.extend(t.chars().filter(|c| !matches!(c, '"' | '<' | '>')));
    }
    out.push_str(&s[at..]);
    out
}

/// Names the input when the test fails while it is worked on.
struct Named<'a>(&'a str, &'a [u8]);

impl Drop for Named<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("{}", shown(self.0, self.1));
        }
    }
}

fn shown(what: &str, input: &[u8]) -> String {
    let hex: String = input.iter().map(|b| format!("{b:02x}")).collect();
    match std::str::from_utf8(input) {
        Ok(t) => format!("the {what} parser failed on the text {t:?}"),
        Err(_) => format!("the {what} parser failed on the bytes {hex}"),
    }
}

/// Gives `make`'s inputs to `parse`, one after the other.
fn drive(what: &str, rounds: usize, mut make: impl FnMut(usize) -> Vec<u8>, mut parse: impl FnMut(&[u8])) {
    let now: Arc<Mutex<(Instant, Vec<u8>)>> = Arc::new(Mutex::new((Instant::now(), Vec::new())));
    let done = Arc::new(AtomicBool::new(false));
    let watch = {
        let (now, done, what) = (now.clone(), done.clone(), what.to_owned());
        std::thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                std::thread::park_timeout(STUCK / 4);
                let (since, input) = &*now.lock().unwrap_or_else(PoisonError::into_inner);
                if !done.load(Ordering::Relaxed) && since.elapsed() > STUCK {
                    eprintln!("never came back: {}", shown(&what, input));
                    std::process::exit(101);
                }
            }
        })
    };
    /// Lets the watcher go, also when the test fails.
    struct Done(Arc<AtomicBool>, std::thread::Thread);
    impl Drop for Done {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
            self.1.unpark();
        }
    }
    let _done = Done(done, watch.thread().clone());
    for round in 0..rounds {
        let input = make(round);
        let since = Instant::now();
        *now.lock().unwrap_or_else(PoisonError::into_inner) = (since, input.clone());
        let _named = Named(what, &input);
        parse(&input);
        assert!(since.elapsed() < SLOW, "one input took {:?}", since.elapsed());
    }
}

/// Bytes: each seed as it is, then `rounds` damaged ones, every eighth of
/// them pure chance.
pub fn bytes<S: AsRef<[u8]>>(what: &str, seeds: &[S], rounds: usize, parse: impl FnMut(&[u8])) {
    let mut rng = Rng::new(0x9E37_79B9_7F4A_7C15);
    let make = |round: usize| {
        if let Some(s) = seeds.get(round) {
            return s.as_ref().to_vec();
        }
        if round.is_multiple_of(8) || seeds.is_empty() {
            return (0..rng.below(80)).map(|_| rng.next() as u8).collect();
        }
        let mut b = seeds[rng.below(seeds.len())].as_ref().to_vec();
        damage(&mut rng, &mut b);
        b
    };
    drive(what, rounds + seeds.len(), make, parse);
}

/// Text: each seed as it is, then `rounds` damaged ones, every sixteenth of
/// them only words that trouble parsers.
pub fn text<S: AsRef<str>>(what: &str, seeds: &[S], rounds: usize, mut parse: impl FnMut(&str)) {
    let mut rng = Rng::new(0xD1B5_4A32_D192_ED03);
    let make = |round: usize| {
        if let Some(s) = seeds.get(round) {
            return s.as_ref().as_bytes().to_vec();
        }
        let mut s = String::new();
        if round.is_multiple_of(16) || seeds.is_empty() {
            for _ in 0..rng.below(12) {
                s.push_str(rng.pick(WORDS));
            }
        } else {
            s.push_str(seeds[rng.below(seeds.len())].as_ref());
            damage_text(&mut rng, &mut s);
        }
        s.into_bytes()
    };
    drive(what, rounds + seeds.len(), make, |b| {
        parse(&String::from_utf8_lossy(b))
    });
}

/// JSON documents: each seed as it is, then `rounds` with other values.
/// They stay JSON, so that what reads the values sees them.
pub fn json<S: AsRef<str>>(what: &str, seeds: &[S], rounds: usize, mut parse: impl FnMut(&str)) {
    let mut rng = Rng::new(0x94D0_49BB_1331_11EB);
    let seeds: Vec<(&str, Vec<_>)> = seeds
        .iter()
        .map(|s| (s.as_ref(), json_values(s.as_ref())))
        .collect();
    let make = |round: usize| {
        if let Some((s, _)) = seeds.get(round) {
            return s.as_bytes().to_vec();
        }
        let (s, values) = &seeds[rng.below(seeds.len())];
        damage_json(&mut rng, s, values).into_bytes()
    };
    drive(what, rounds + seeds.len(), make, |b| {
        parse(&String::from_utf8_lossy(b))
    });
}

/// XML documents: each seed as it is, then `rounds` with other texts and
/// attributes. The tags stay whole, so that what reads the values sees them.
pub fn xml<S: AsRef<str>>(what: &str, seeds: &[S], rounds: usize, mut parse: impl FnMut(&str)) {
    let mut rng = Rng::new(0xBF58_476D_1CE4_E5B9);
    let seeds: Vec<(&str, Vec<_>)> = seeds
        .iter()
        .map(|s| (s.as_ref(), xml_values(s.as_ref())))
        .collect();
    let make = |round: usize| {
        if let Some((s, _)) = seeds.get(round) {
            return s.as_bytes().to_vec();
        }
        let (s, values) = &seeds[rng.below(seeds.len())];
        damage_xml(&mut rng, s, values).into_bytes()
    };
    drive(what, rounds + seeds.len(), make, |b| {
        parse(&String::from_utf8_lossy(b))
    });
}
