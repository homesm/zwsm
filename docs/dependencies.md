# Dependencies

Every direct dependency, and why. Versions follow HomeSM's workspace where both use a crate, so
the module links one copy of each. A new direct dependency needs a row here: a mature, widely
used crate, maintained, with a licence compatible with Apache-2.0, chosen only when writing the
code ourselves would be less stable.

## Rust

| Crate | Used by | Why |
|---|---|---|
| `tokio` | all | the async runtime (current-thread), timers, TCP, process signals |
| `tokio-serial` | driver | serial ports on Linux, Windows and macOS |
| `socket2` | driver | keepalive on the TCP connection to a controller (tokio, which already links it, has no setting for it) |
| `serde`, `serde_json` | all | the value model, the node cache, the API, MQTT payloads |
| `tracing`, `tracing-subscriber` | all, program | logging with levels and filters |
| `getrandom` | driver, program | the operating system's random numbers: network keys, S0 nonces, the S2 DRBG's entropy |
| `aes` | proto | AES-128, under S0 (OFB, CBC-MAC) and S2 (CMAC, CKDF, CTR_DRBG) |
| `ccm` | proto | AES-CCM, S2's encryption |
| `x25519-dalek` | proto | the Curve25519 key exchange of S2 bootstrapping |
| `axum` | program | the HTTP API, the WebSocket and the web UI's files (HTTP/1 only) |
| `rusqlite` (bundled SQLite) | program | the store: one file, atomic writes, consistent backups (`VACUUM INTO`) |
| `toml` | program | `zwsm.toml` |
| `rumqttc` | program (feature `mqtt`) | the MQTT client, 3.1.1 and 5; the same connector code as zeesm, built from a copy without a second certificate verifier (`vendor/rumqttc`, with its `PROVENANCE.md`) |
| `rustls`, `rustls-native-certs` | program (feature `mqtt`) | `mqtts://` with the machine's root certificates, `ring` as the crypto provider |
| `homesm-modkit`, `homesm-protocol`, `homesm-base` | program (feature `homesm-module`) | HomeSM's module kit, protocol and shared types, the copies in `homesm-kit/` |

Tests only: `tempfile` (temporary data folders), `futures-util` and `tokio-tungstenite` (the
HomeSM module test plays the core over the protocol's WebSocket).

## Web UI

| Package | Why |
|---|---|
| `preact` | the UI's components, 4 KB |
| `vite`, `typescript` (build only) | type checking and the production build |

The UI's tokens and translation module come from zeesm. Nothing is loaded from the internet:
the built files are compressed into the program (`tools/embed_ui.py`).

## Data

| Source | Licence | Used for |
|---|---|---|
| Z-Wave Alliance `zwave.xml` (`third_party/zwave-xml/`) | BSD-3-Clause | the command class and command table (`tools/gen_cc_tables.py`) |
| zwave-js registries and manufacturer list (`third_party/zwave-js/`) | MIT | sensor and meter scales, notification variables, indicators, manufacturer names (`tools/gen_registries.py`) |
