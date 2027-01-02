//! The program's code that a start ran once, let go of once the start is
//! done: on Linux and Android; elsewhere nothing is done.
//!
//! A start runs code spread over the whole program once (the router, the
//! database layer, each integration's registration, the parsers of what is
//! read), and the kernel maps it 64 KiB around each page touched. Nothing runs
//! most of it again, yet it stays resident: on an SMHUB 23 of an idle core's
//! 29 MiB were such pages. [`let_go`] gives them back; what runs later comes
//! back page by page as it runs.
//!
//! Why this is safe. Only the program file's own segments that are never
//! written are let go of: each `PT_LOAD` segment without `PF_W` (code,
//! read-only data, unwind tables), never a writable one, and so never the
//! data the loader relocates at start (RELRO lies in a writable segment), and
//! nothing at all in a program the loader wrote code into (text relocations).
//! Only whole pages inside such a segment are advised, never one it shares
//! with anything else. These pages are clean pages of the file:
//! `MADV_DONTNEED` unmaps them, and a page used again is mapped again from the
//! page cache, or read from the file, in the same fault the kernel takes for
//! any page it has not mapped yet; the kernel itself takes clean file pages
//! back the same way whenever memory runs short. Nothing a page held is lost;
//! only when it is resident changes.

use std::time::Duration;

/// How long after a start the code it ran is let go of: what runs just
/// after the start (the first requests of a screen, the first rounds of
/// timers) has run by then.
pub const SETTLE: Duration = Duration::from_secs(30);

/// Lets go of the program's code [`SETTLE`] after now, on a thread of its own
/// that ends then. For a role of the program to call when its start is done.
pub fn let_go_after_start() {
    if !cfg!(any(target_os = "linux", target_os = "android")) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("homesm-pages".into())
        .stack_size(64 * 1024)
        .spawn(|| {
            std::thread::sleep(SETTLE);
            let bytes = let_go();
            tracing::debug!(
                "the start's code let go of: {} KiB of the program's read-only pages",
                bytes / 1024
            );
        });
    if let Err(e) = spawned {
        tracing::debug!("the start's code is kept: no thread for it ({e})");
    }
}

/// Lets go of the resident pages of the program's own read-only segments
/// (this module's text says why that is safe), and gives how many bytes were
/// advised. Nothing elsewhere than on Linux and Android.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub fn let_go() -> usize {
    0
}

/// Lets go of the resident pages of the program's own read-only segments
/// (this module's text says why that is safe), and gives how many bytes were
/// advised.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[allow(unsafe_code)]
pub fn let_go() -> usize {
    let segments = read_only_segments();
    // SAFETY: sysconf only reads a value of the system.
    let page = unsafe { nix::libc::sysconf(nix::libc::_SC_PAGESIZE) };
    let Ok(page) = usize::try_from(page) else {
        return 0;
    };
    if page == 0 {
        return 0;
    }
    let mut advised = 0;
    for (start, end) in segments {
        // Whole pages inside the segment alone.
        let (from, to) = (start.next_multiple_of(page), end / page * page);
        if to <= from {
            continue;
        }
        // SAFETY: the range is whole pages of a segment of this program that
        // is mapped and never written (read_only_segments); MADV_DONTNEED
        // unmaps its clean file pages, which the next use maps again from the
        // file. No reference into the program's memory is made or changed.
        let done = unsafe {
            nix::libc::madvise(
                from as *mut nix::libc::c_void,
                to - from,
                nix::libc::MADV_DONTNEED,
            )
        };
        if done == 0 {
            advised += to - from;
        }
    }
    advised
}

/// The address ranges of the program's own `PT_LOAD` segments that are
/// never written, as loaded: none when the loader wrote into the program's
/// code (text relocations) or the program is not found.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[allow(unsafe_code)]
fn read_only_segments() -> Vec<(usize, usize)> {
    use nix::libc;
    // The ELF constants, the same on every target (libc lacks some for Android).
    const PT_LOAD: u32 = 1;
    const PT_DYNAMIC: u32 = 2;
    const PF_W: u32 = 2;
    const DT_NULL: usize = 0;
    const DT_TEXTREL: usize = 22;
    const DT_FLAGS: usize = 30;
    const DF_TEXTREL: usize = 4;

    struct Found {
        /// An address of this program's code: the object that holds it is
        /// the program (modkit is linked into it).
        here: usize,
        ranges: Vec<(usize, usize)>,
        text_relocations: bool,
    }

    // Called by dl_iterate_phdr for each loaded object, the program among them.
    unsafe extern "C" fn each(
        info: *mut libc::dl_phdr_info,
        _size: libc::size_t,
        data: *mut libc::c_void,
    ) -> libc::c_int {
        // SAFETY: dl_iterate_phdr passes a valid object's description for the
        // call, and `data` is the `Found` read_only_segments passed it, which
        // nothing else uses meanwhile.
        let (info, found) = unsafe { (&*info, &mut *data.cast::<Found>()) };
        if info.dlpi_phdr.is_null() {
            return 0;
        }
        // SAFETY: the object's program headers, `dlpi_phnum` of them.
        let headers = unsafe { std::slice::from_raw_parts(info.dlpi_phdr, usize::from(info.dlpi_phnum)) };
        let base = info.dlpi_addr as usize;
        let loaded = |vaddr: usize, size: usize| {
            (
                base.wrapping_add(vaddr),
                base.wrapping_add(vaddr).wrapping_add(size),
            )
        };
        let ours = headers.iter().any(|h| {
            let (start, end) = loaded(h.p_vaddr as usize, h.p_memsz as usize);
            h.p_type == PT_LOAD && (start..end).contains(&found.here)
        });
        if !ours {
            return 0;
        }
        for h in headers {
            if h.p_type == PT_LOAD && h.p_flags & PF_W == 0 {
                found.ranges.push(loaded(h.p_vaddr as usize, h.p_filesz as usize));
            } else if h.p_type == PT_DYNAMIC {
                // Its entries: a tag and a value, each a word, to DT_NULL.
                let mut entry = loaded(h.p_vaddr as usize, 0).0 as *const [usize; 2];
                let end = loaded(h.p_vaddr as usize, h.p_memsz as usize).1;
                while (entry as usize) + 2 * size_of::<usize>() <= end {
                    // SAFETY: inside the loaded dynamic section, which is read only here.
                    let [tag, value] = unsafe { entry.read() };
                    if tag == DT_NULL {
                        break;
                    }
                    if tag == DT_TEXTREL || (tag == DT_FLAGS && value & DF_TEXTREL != 0) {
                        found.text_relocations = true;
                    }
                    // SAFETY: the next entry, checked against the end above.
                    entry = unsafe { entry.add(1) };
                }
            }
        }
        1
    }

    let mut found = Found {
        here: read_only_segments as fn() -> Vec<(usize, usize)> as usize,
        ranges: Vec::new(),
        text_relocations: false,
    };
    // SAFETY: `each` reads only what dl_iterate_phdr hands it and writes only
    // `found`, which outlives the call.
    unsafe {
        libc::dl_iterate_phdr(Some(each), (&raw mut found).cast());
    }
    if found.text_relocations {
        return Vec::new();
    }
    found.ranges
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// What is let go of is the program's own and never written: each range
    /// lies in mappings of the program's file that are not writable, and each
    /// of its pages in memory is a page of the file, never a copy of its own
    /// (the kernel's page map: a page written in a private mapping becomes an
    /// anonymous one). The program runs on after it, and lets go again.
    #[cfg(target_os = "linux")]
    #[test]
    fn only_clean_read_only_pages_of_the_program_are_let_go_of() {
        use std::io::{Read, Seek, SeekFrom};
        let segments = read_only_segments();
        assert!(!segments.is_empty(), "the program has read-only segments");
        let exe = std::fs::read_link("/proc/self/exe").unwrap();
        let exe = exe.to_string_lossy();
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
        let mappings: Vec<(usize, usize, &str, &str)> = maps
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split_whitespace().collect();
                let (a, b) = f.first()?.split_once('-')?;
                let a = usize::from_str_radix(a, 16).ok()?;
                let b = usize::from_str_radix(b, 16).ok()?;
                Some((a, b, *f.get(1)?, f.get(5).copied().unwrap_or("")))
            })
            .collect();
        for &(start, end) in &segments {
            let over: Vec<_> = mappings.iter().filter(|m| m.0 < end && start < m.1).collect();
            assert!(!over.is_empty(), "{start:x}-{end:x} is mapped");
            for m in over {
                assert_eq!(m.3, exe, "{start:x}-{end:x} is the program's file");
                assert!(!m.2.contains('w'), "{start:x}-{end:x} lies in {}", m.2);
            }
        }
        let page = 4096;
        let mut pagemap = std::fs::File::open("/proc/self/pagemap").ok();
        let mut present = 0;
        for &(start, end) in &segments {
            let Some(map) = pagemap.as_mut() else { break };
            for at in (start.next_multiple_of(page)..end / page * page).step_by(page) {
                let mut entry = [0u8; 8];
                if map.seek(SeekFrom::Start((at / page * 8) as u64)).is_err()
                    || map.read_exact(&mut entry).is_err()
                {
                    pagemap = None;
                    break;
                }
                let entry = u64::from_le_bytes(entry);
                // Bit 63: in memory; bit 61: a page of a file (or shared).
                if (entry >> 63) & 1 == 1 {
                    present += 1;
                    assert_eq!((entry >> 61) & 1, 1, "the page at {at:x} is a copy of its own");
                }
            }
        }
        assert!(pagemap.is_none() || present > 0, "the running code is in memory");
        assert!(let_go() > 0);
        // The code runs on, mapped again as it runs.
        assert_eq!(read_only_segments(), segments);
        assert!(let_go() > 0);
    }
}
