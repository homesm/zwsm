//! The capability catalogue compiled: reads `contracts/capabilities/*.yaml`, `contracts/kinds.yaml`
//! and `contracts/units.yaml` into the catalogue's shapes, checks them as the program would
//! (`src/catalogue/yaml.rs`), and writes them as `$OUT_DIR/catalogue.json`, which the program
//! builds in and reads at once (`src/catalogue.rs`). A file that does not read, or breaks a rule
//! of the catalogue, ends the build with its name and the reason.

use std::path::PathBuf;

#[allow(dead_code)]
#[path = "src/catalogue/shape.rs"]
mod shape;
#[path = "src/catalogue/yaml.rs"]
mod yaml;

fn main() {
    let here = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let contracts = here.join("../../contracts");
    for watched in [
        here.join("src/catalogue/shape.rs"),
        here.join("src/catalogue/yaml.rs"),
        contracts.join("capabilities"),
        contracts.join("kinds.yaml"),
        contracts.join("units.yaml"),
    ] {
        println!("cargo:rerun-if-changed={}", watched.display());
    }
    let compiled = yaml::read(&contracts).and_then(|files| yaml::compile(&files));
    let json = compiled.and_then(|c| serde_json::to_string(&c).map_err(|e| e.to_string()));
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default()).join("catalogue.json");
    match json.and_then(|j| std::fs::write(&out, j).map_err(|e| format!("{}: {e}", out.display()))) {
        Ok(()) => {}
        Err(e) => {
            eprintln!("the capability catalogue (contracts/) cannot be built in: {e}");
            std::process::exit(1);
        }
    }
}
