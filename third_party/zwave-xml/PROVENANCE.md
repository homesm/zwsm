# zwave.xml

The Z-Wave Alliance's machine-readable definition of every command class, command and parameter
(and the device classes), format version 2.20.1.

- Source: https://github.com/Z-Wave-Alliance/z-wave-tools-core, `XmlFiles/zwave.xml`, commit
  cloned 2026-11-08 (shallow clone of the default branch).
- Licence: BSD-3-Clause, `SPDX-FileCopyrightText: Z-Wave Alliance` (the file's own header); the
  licence text is `LICENSE` here.
- Used by `tools/gen_cc_tables.py`, which writes `crates/zwsm-proto/src/cc/spec_gen.rs`.
- The 2024B specification package carries an older copy (2.15.2); this one is newer.
