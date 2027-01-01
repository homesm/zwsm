//! The catalogue's YAML files (`contracts/`) read into its shapes, with the
//! checks each file must pass: by the build (`build.rs`, which takes this file
//! in), which writes what the program reads, and by the catalogue's tests,
//! which read the files again and find what the program reads equal to them.

use std::path::Path;

use serde::Deserialize;

use super::shape::{Capability, Compiled, Kind, Units};

/// `kinds.yaml`: its format and the kinds.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KindsFile {
    #[allow(dead_code)]
    format: u32,
    kinds: Vec<Kind>,
}

/// The files of a `contracts` folder: every capability file of
/// `capabilities/`, by its name without `.yaml`, in the order of the names;
/// then `kinds.yaml` and `units.yaml`.
pub(crate) type Files = (Vec<(String, String)>, String, String);

/// Reads the catalogue's files from the `contracts` folder.
pub(crate) fn read(contracts: &Path) -> Result<Files, String> {
    let dir = contracts.join("capabilities");
    let text = |p: &Path| std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()));
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let path = entry.map_err(|e| format!("{}: {e}", dir.display()))?.path();
        let Some(name) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".yaml"))
        else {
            continue;
        };
        files.push((name.to_owned(), text(&path)?));
    }
    files.sort();
    Ok((
        files,
        text(&contracts.join("kinds.yaml"))?,
        text(&contracts.join("units.yaml"))?,
    ))
}

/// The catalogue of these files: each capability file holds the capability
/// of its name, and a command's feature is one of its capability's.
pub(crate) fn compile((files, kinds, units): &Files) -> Result<Compiled, String> {
    let mut capabilities = Vec::new();
    for (name, text) in files {
        let cap: Capability = serde_saphyr::from_str(text).map_err(|e| format!("{name}: {e}"))?;
        if cap.id != *name {
            return Err(format!("{name}: the file holds capability {}", cap.id));
        }
        for c in &cap.commands {
            if let Some(f) = &c.feature
                && !cap.features.iter().any(|x| &x.id == f)
            {
                return Err(format!(
                    "{name}: command {} needs the feature {f}, which {name} does not have",
                    c.id
                ));
            }
        }
        capabilities.push(cap);
    }
    if capabilities.is_empty() {
        return Err("no capability file".into());
    }
    let kinds: KindsFile = serde_saphyr::from_str(kinds).map_err(|e| format!("kinds: {e}"))?;
    let units: Units = serde_saphyr::from_str(units).map_err(|e| format!("units: {e}"))?;
    Ok(Compiled {
        capabilities,
        kinds: kinds.kinds,
        units,
    })
}
