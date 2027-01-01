# rumqttc 0.25.1 without rustls-webpki 0.102

Source: the published crate `rumqttc` 0.25.1 from crates.io (checksum
`0feff8d882bff0b2fddaf99355a10336d43dd3ed44204f85ece28cf9626ab519`, as recorded in the project's
Cargo.lock before this copy), from https://github.com/bytebeamio/rumqtt at commit
`f1e9e8d558783f942993046679cdf3c8c3a3d36b`, folder `rumqttc` (`.cargo_vcs_info.json`). License:
Apache-2.0 (`LICENSE`, from the same commit).

Changes, so that zwsm has one certificate verifier, the `rustls-webpki` 0.103 of its rustls,
and no unmaintained crate for PEM files:

- `Cargo.toml`: `rustls-webpki` 0.102 and `rustls-pemfile` removed, as are the examples, the tests
  and what only they need.
- `src/tls.rs`: PEM input is read with rustls's own `pki_types::pem`; the error `WebPki`, which
  nothing returned, gives way to `Pem`. zwsm hands the client a finished rustls configuration
  (`TlsConfiguration::Rustls`) and does not use this code.

The MQTT protocol, the event loops and everything else in `src/` are unchanged. Remove this copy
when rumqttc publishes a version without `rustls-webpki` 0.102.
