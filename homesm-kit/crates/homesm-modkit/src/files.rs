//! A module's files in its data folder, written so that a power cut leaves
//! the old file or the new one, never a half of either: whole into a new
//! file beside it, on the disk before it takes the old one's name. Without
//! that a file system may keep the new name and lose what was in the file.

use std::io::{self, Write};
use std::path::Path;

use serde::Serialize;

/// Writes `bytes` as `dir/name`, through `dir/name.tmp`. The folder is made
/// when there is none.
pub fn write(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    write_mode(dir, name, bytes, false)
}

/// The same for a file with keys, tokens, passwords or people's numbers: it
/// may be read by this user only (mode 0600 from its first byte, on Unix).
pub fn write_private(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    write_mode(dir, name, bytes, true)
}

/// Writes a value as JSON (pretty, for a person who looks), `private` as
/// [`write_private`] does.
pub fn save_json<T: Serialize>(dir: &Path, name: &str, value: &T, private: bool) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    write_mode(dir, name, &bytes, private)
}

fn write_mode(dir: &Path, name: &str, bytes: &[u8], private: bool) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(name);
    let tmp = dir.join(format!("{name}.tmp"));
    // One left behind is never written through: it may be open to others.
    let _ = std::fs::remove_file(&tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    let first = !path.exists();
    let mut f = opts.open(&tmp)?;
    let written = f.write_all(bytes).and_then(|()| f.sync_all());
    drop(f);
    if let Err(e) = written.and_then(|()| std::fs::rename(&tmp, &path)) {
        // Half a file would keep a full disk full.
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if first {
        sync_folder(dir);
    }
    Ok(())
}

/// Puts a new file's name on the disk. Later writes do without: at worst a
/// power cut brings the old file back. Not every file system can do it, and
/// the file is written all the same.
fn sync_folder(dir: &Path) {
    #[cfg(unix)]
    let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
    #[cfg(not(unix))]
    let _ = dir;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(what: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("homesm-files-{what}-{}", homesm_base::ids::random(8)))
    }

    #[test]
    fn a_file_is_replaced_whole_and_leaves_nothing_beside_it() {
        let dir = folder("whole");
        write(&dir, "a.json", b"a long first text").unwrap();
        write(&dir, "a.json", b"short").unwrap();
        assert_eq!(std::fs::read(dir.join("a.json")).unwrap(), b"short");
        save_json(&dir, "a.json", &serde_json::json!({"format": 1}), false).unwrap();
        let v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join("a.json")).unwrap()).unwrap();
        assert_eq!(v["format"], 1);
        // A write that cannot be finished leaves the old file and no new one.
        std::fs::create_dir(dir.join("b")).unwrap();
        std::fs::write(dir.join("b/x"), b"").unwrap();
        assert!(write(&dir, "b", b"text").is_err());
        assert!(dir.join("b/x").exists());
        let left = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "tmp"))
            .count();
        assert_eq!(left, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A temporary file a write left behind (of mode 0644, say) is never
    /// written through: the new one is a file of its own from its first byte.
    #[cfg(unix)]
    #[test]
    fn a_private_file_is_private_from_its_first_byte() {
        use std::os::unix::fs::PermissionsExt;
        let dir = folder("private");
        std::fs::create_dir_all(&dir).unwrap();
        let tmp = dir.join("secrets.json.tmp");
        std::fs::write(&tmp, b"left").unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644)).unwrap();
        let other = dir.join("other");
        std::fs::hard_link(&tmp, &other).unwrap();
        write_private(&dir, "secrets.json", b"a token").unwrap();
        assert_eq!(std::fs::read(&other).unwrap(), b"left");
        let mode = std::fs::metadata(dir.join("secrets.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `fs::write` and then `fs::rename` in one function is a file that a
    /// power cut can leave empty: this module's functions are for that. The
    /// core keeps its state in databases, and is not looked at here.
    #[test]
    fn no_crate_renames_a_file_it_has_not_synced() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut folders: Vec<_> = std::fs::read_dir(crates)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name() != "homesm-core")
            .map(|e| e.path().join("src"))
            .collect();
        let (mut files, mut found) = (0, Vec::new());
        while let Some(dir) = folders.pop() {
            for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let path = e.path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                if path.extension().is_none_or(|x| x != "rs") || path.ends_with("homesm-modkit/src/files.rs")
                {
                    continue;
                }
                files += 1;
                let text = std::fs::read_to_string(&path).unwrap();
                found.extend(
                    unsynced(&text)
                        .into_iter()
                        .map(|line| format!("{}:{line}", path.display())),
                );
            }
        }
        assert!(files > 100, "{files} files read");
        assert!(
            found.is_empty(),
            "use homesm_modkit::files:\n{}",
            found.join("\n")
        );
    }

    /// The lines of `text`, outside its tests, that rename a file a
    /// `fs::write` of the same function wrote.
    fn unsynced(text: &str) -> Vec<usize> {
        let mut lines = Vec::new();
        let mut written = false;
        for (i, line) in text.lines().enumerate() {
            if line.starts_with("mod tests") {
                break;
            }
            let code = line.trim_start();
            if code.starts_with("//") {
                continue;
            }
            if code.starts_with("fn ") || code.contains(" fn ") {
                written = false;
            }
            written |= code.contains("fs::write(");
            if written && code.contains("fs::rename(") {
                lines.push(i + 1);
            }
        }
        lines
    }

    #[test]
    fn the_rule_sees_a_write_and_a_rename_of_one_function() {
        let bad = "fn save() {\nstd::fs::write(&tmp, b)?;\nstd::fs::rename(&tmp, &path)\n}\n";
        assert_eq!(unsynced(bad), [3]);
        let one_line = "pub fn save() {\nfs::write(&tmp, b).and_then(|()| fs::rename(&tmp, &path))\n}\n";
        assert_eq!(unsynced(one_line), [2]);
        let apart = "fn a() {\nfs::write(&p, b)\n}\npub(crate) fn b() {\nfs::rename(&p, &q)\n}\n";
        assert!(unsynced(apart).is_empty());
        assert!(unsynced(&format!("mod tests {{\n{bad}}}\n")).is_empty());
    }
}
