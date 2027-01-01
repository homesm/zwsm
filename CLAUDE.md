# CLAUDE.md

zwsm: HomeSM's Z-Wave system manager, a rewrite of zwave-js-ui in Rust. It runs standalone
(web UI, HTTP/WebSocket API, MQTT with Home Assistant discovery) and as HomeSM's Z-Wave module.
Read `README.md` and `docs/architecture.md` before changing anything.

## Priorities, in order

1. Stability
2. Least RAM use
3. Least CPU use

The acceptance criterion is a fully working solution at zeesm's level (the Zigbee
counterpart), standalone and in HomeSM. zwave-js-ui is the reference
for behaviour, names, value IDs and MQTT topics; the Z-Wave Alliance specifications decide
where they differ (`docs/implementation-status.md`).

## Build and test

- Everything runs in the builder image, which `sh homesm-kit/packaging/build-image.sh` makes once:
  `sh tools/cargo.sh <command>` (volume `zwsm-target`).
- `sh tools/cargo.sh cargo test --workspace --features homesm-module`, always under `timeout`
  (a hung test once ran for hours). `sh tools/cargo.sh sh tools/check.sh` must pass before a
  change is done: format, clippy with warnings as errors, tests, the UI build.
- `homesm-kit/` is a copy of what is needed of HomeSM (crates, builder image, module build): never
  edit it here; HomeSM's `node tools/module-kit.mjs <this checkout>` writes it anew.
- On GitHub `.github/workflows/check.yml` runs `tools/check.sh`, and `release.yml` releases the
  module after each merge.
- The UI: `sh tools/cargo.sh sh -c "cd ui && npm ci && npm run build"`, then
  `python -I tools/embed_ui.py` (the compressed files are committed under `ui/embed/`).
- Generated tables: `tools/gen_cc_tables.py` (from `third_party/zwave-xml/zwave.xml`) and
  `tools/gen_registries.py <node-zwave-js checkout>`; never edit `*_gen.rs` by hand.
- `zwsm-emulator --port 4999 --control 4998 --home HEX` emulates a controller and a demo
  network; `zwsm serve` with `port = "tcp://127.0.0.1:4999"` tries everything without a radio.

## Rules

- No `unwrap`, `expect`, `panic!` or `unsafe` outside tests (workspace lints). Every queue,
  buffer and count has a limit, written in `docs/architecture.md`. Nothing polls.
- Never log or return network keys; never put keys or credentials in fixtures or logs.
- The Z-Wave Alliance member documents may only be used internally: never copy their text into
  this repository; describe findings in our own words.
- A new direct dependency needs a row in `docs/dependencies.md`.
- Documents are final, not a diary: they describe zwsm as it is.
- Git: commit locally, never push. Author and committer are `homesm-dev` with no email (this
  repository's `user.name` / `user.email`).

## Hardware

The test controller is a Home Assistant ZWA-2 on an SLZB-Ultima, served at
`tcp://192.168.1.62:8638` (or over Tailscale when the hardware is away). zwave-js-ui's
settings for it (keys) can be taken over with `zwsm import-keys`.
