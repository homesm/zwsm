# zwave-js data

zwsm is a Rust rewrite of zwave-js-ui. Data tables taken from the zwave-js driver library
that zwave-js-ui embeds are listed here; zwsm's code is its own.

| Data | From | Generated file |
|---|---|---|
| Multilevel sensor types and scales, meter types and scales, notification types, variables, states and events, indicators and indicator properties | `packages/core/src/registries/*.ts` of https://github.com/zwave-js/zwave-js at commit 88f9718 (2026-11-05), read as data by `tools/gen_registries.py` | `crates/zwsm-proto/src/registry_gen.rs` |
| Manufacturer IDs and names | `packages/config/config/manufacturers.json` at the same commit, read by `tools/gen_registries.py` | `crates/zwsm-proto/src/registry_gen.rs` (`MANUFACTURERS`) |

Licence: MIT, `LICENSE` here (Copyright (c) 2018-2024 AlCalzone).
