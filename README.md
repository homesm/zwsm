# zwsm

zwsm, the Z-Wave system manager, runs Z-Wave networks: a rewrite of
[zwave-js-ui](https://github.com/zwave-js/zwave-js-ui) in Rust, for stability, the least
memory and the least CPU, in that order. It is the Z-Wave counterpart of zeesm (Zigbee) and
runs in two roles:

- **Standalone** (`zwsm serve`): its own web UI, an HTTP and WebSocket API, and MQTT with Home
  Assistant discovery, with zwave-js-ui's topics.
- **HomeSM's Z-Wave module** (`zwsm module`): the networks speak HomeSM's module protocol to
  the HomeSM core; nothing else runs ([HomeSM module](docs/homesm-module.md)).

Either way zwsm runs several networks at once, each on its own controller (one per building,
for example), each with its own keys and devices.

**Used in [HomeSM](https://home-sm.com/)**, a home automation system, as its Z-Wave part.
zwsm also runs on its own, without HomeSM.

| Estimated RAM use | |
|---|---|
| In HomeSM, no devices yet | **about 5 MB** |
| On its own, no devices yet | **about 6 MB** |
| On its own, a small simulated network | **about 8 MB** |

Resident memory: in HomeSM measured on an SMHUB Essential (RISC-V, 512 MB) on 30 December 2026;
on its own, with the web interface, on Linux on a PC on 2 January 2027.

## Controllers

Any Silicon Labs Z-Wave controller speaking the Serial API (500, 700 and 800 series): the Home
Assistant ZWA-2, Zooz ZST39, Aeotec Z-Stick 7, UZB-7 and others, on a serial port or served
over the network (an SLZB device, `tcp://host:port`).

## Running it standalone

```text
zwsm [serve] [--config FILE] [--data DIR]
```

The data folder (default `./zwsm-data`, or `ZWSM_DATA`) holds `zwsm.toml` and `zwsm.sqlite`.
Open `http://127.0.0.1:8091/`: with no network yet, the **Networks** page looks for Z-Wave
controllers by itself and offers what it finds: sticks on USB ports (asked who they are, with
their home ID and devices), and SLZB and SMHUB devices on the network (as they report their
Z-Wave radios; **Check** asks one, which takes its connection over). **Add** fills in the new
network; **Move it here** points a network at its controller found at another port. A
controller that does not announce itself is added by its address. Then:

- **Add or remove**: start an inclusion (Default, S2 only, S0, without security), grant the
  security classes the device asks for and enter its PIN (the first five digits of its DSK);
  exclusion; replacing a failed node.
- **SmartStart**: devices by their QR code or DSK; they join by themselves when powered.
- **Nodes**: every node with its values (editable where writable), configuration
  parameters, associations, and its information; ping, refresh, re-interview, rebuild routes.
- **Controller**: the controller, route rebuilding, neighbours. **Events**: what happens.

`zwsm search [ADDRESS]` prints the same search on the command line, or asks only `ADDRESS`
(`host:port`, a serial port, or a device's address).

The API listens on `127.0.0.1:8091` by default and answers only this machine unless
`[api] token` (a bearer token) or `[api] open = true` is set.

### zwsm.toml

```toml
[api]
listen = "0.0.0.0:8091"
token = "a long random string"

[mqtt]
enabled = true
url = "mqtt://192.168.1.10:1883"
ha_discovery = true
base_topics = { home = "zwave" }   # zwave-js-ui's topics for this network

[[networks]]
id = "home"
name = "Home"
port = "tcp://192.168.1.62:8638"
rf_region = "eu"

[[networks]]
id = "barn"
name = "Barn"
port = "/dev/ttyUSB0"
```

Networks can also be added, changed, started, stopped and removed in the UI or the API while
zwsm runs; the file follows. Network keys are generated at a network's first start and kept
in the database; keys in a network's `[networks.security]` win over them.

`zwsm import-keys settings.json [--network ID]` takes a zwave-js-ui installation over: its
keys (so its secure devices keep working), its controller's port, and its MQTT prefix as the
network's base topic.

### MQTT

One broker session per network, under the network's base topic (`zwsm/<network>` unless set),
with zwave-js-ui's topics beneath it; Home Assistant discovery has a bridge device per network
([MQTT](docs/mqtt.md)).

## Building

Everything builds in the builder image (`homesm-build:4`, Rust 1.99.1):

```text
sh homesm-kit/packaging/build-image.sh                       # the builder image, once
sh tools/cargo.sh cargo build --release                      # the standalone program
sh tools/cargo.sh cargo test --workspace --features homesm-module
sh tools/cargo.sh sh tools/check.sh                          # the check every change must pass
sh tools/cargo.sh sh -c "cd ui && npm ci && npm run build" && python -I tools/embed_ui.py
```

`sh homesm-kit/packaging/module.sh out/module` builds the module for every machine, and a target
after the folder for that one. GitHub does so after every merge and releases it under the next
number, `0.9.0-dev.1`. "Run workflow" of `release` makes a beta of a dev build, `0.9.0-beta.1`, and
with "stable" releases `0.9.0`: of the newest beta that waits for it, or else of the newest dev
build; neither is made unless somebody asks for it. Nobody types a number: `version` in `Cargo.toml`
is the one the work is on its way to, and is raised after a stable release. HomeSM takes betas and
stable versions.

[`homesm-kit/`](homesm-kit/README.md) is a copy of what the build needs of HomeSM. It is never edited
here: HomeSM's `node tools/module-kit.mjs <this checkout>` writes it anew.

`zwsm-emulator [--port 4999] [--control 4998] [--home HEX]` emulates a controller with a demo
network, for trying zwsm without a radio.

## Documents

- [Architecture](docs/architecture.md): the crates, the runtime, storage, limits.
- [HTTP and WebSocket API](docs/api.md).
- [MQTT and Home Assistant](docs/mqtt.md).
- [The HomeSM module](docs/homesm-module.md).
- [Implementation status](docs/implementation-status.md): what is covered and what is not.
- [Dependencies](docs/dependencies.md).

## Licence

Apache-2.0: [LICENSE](LICENSE). Other libraries and projects included in it are under their
own licences; those of the data in `third_party/` are in its folders.
