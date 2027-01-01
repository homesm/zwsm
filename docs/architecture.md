# Architecture

## Crates

| Crate | Holds |
|---|---|
| `zwsm-proto` | the Serial API frame layer (SOF, ACK, NAK, CAN, checksums, a bounded decoder), its messages (requests, responses, callbacks, unsolicited frames, node and controller information), the value model (zwave-js-ui's value IDs, metadata, durations, scaled numbers), S0 and S2 cryptography (AES, CMAC, CKDF, CTR_DRBG, CCM, X25519, DSKs), and generated tables: every command class and command of the specification (from the Z-Wave Alliance's `zwave.xml`, BSD-3), and zwave-js's sensor, meter, notification, indicator and manufacturer registries (MIT) |
| `zwsm-driver` | one network: the link to the controller, the Serial API task, the controller's start-up, the send and receive pipelines (Supervision, Multi Channel, CRC-16, S0, S2, Transport Service, Multi Command), node interviews, inclusion with S0 and S2 bootstrapping, SmartStart, exclusion, failed-node removal and replacement, routes, and the command classes (`src/cc/`) |
| `zwsm-emulator` | a bridge controller with virtual nodes, for tests and for trying zwsm without a radio |
| `zwsm` (the program) | the configuration, the store, the application with its networks, the HTTP and WebSocket API, the web UI, MQTT with Home Assistant discovery, and the HomeSM module role |

## Runtime

One process, one thread: a Tokio current-thread runtime runs everything, as Z-Wave traffic is
small and one thread uses the least memory. The store has a thread of its own, so that no
network ever waits for the disk.

Each network is a `Driver` with:

- a **link task** that owns the port (a serial device or a TCP connection): it frames bytes,
  acknowledges, retransmits (ACK within 1.6 s; up to 3 retransmissions with growing back-off;
  an ACK that comes late, in the pause before a retransmission, still counts) and drops a frame
  not completed within 1.5 s;
- a **Serial API task** that sends one request at a time, by priority, and matches responses
  and callbacks to it by session ID (response within 10 s; Send Data aborted after 20 s, its
  callback within 30 s; long callbacks 65 s), and ends after 3 requests in a row without a
  sign of life from the controller;
- a **receive loop** that hands unsolicited frames to bounded receive tasks (64 at once):
  decapsulation, Supervision replies, reports, waiters;
- **interviews**, at most 4 at a time per network, and the inclusion state machine.

A port that cannot be opened, a controller that does not start or stops answering, and a
connection that ends all lead to the same: the network is failed with the reason, and the port
is closed and opened again after 1 to 30 s. A TCP connection has a keepalive (after 30 s of
silence, every 10 s, 3 times), so that a bridge without power is noticed on a quiet network too.

The driver's state sits behind a standard mutex that is never held across an await. Each node
has a transaction lock, so that a Get and its Report are not interleaved with another command
to the same node. Subscribers (the store task, the API's WebSocket, MQTT sessions, the HomeSM
module) receive driver events through a broadcast channel; one that falls behind is told so
and takes a fresh snapshot.

The application holds the networks, adds, changes, starts, stops and removes them at run time
(one change at a time) and announces each change. Stopping a network closes its port before
the next start, so that it can start again on the same controller. A network whose controller
holds the home ID of another running network is stopped with the reason.

## Finding controllers

`src/search/` finds Z-Wave controllers that are not configured yet, on request only (the web
UI's Networks page, `POST /search`, `zwsm search`, and the HomeSM module's network set-up), one
search at a time, within 8 s:

- **USB serial ports** from the system's list (on Linux by their `/dev/serial/by-id` names).
  A port whose USB strings name a Zigbee or Thread adapter is not opened. Another is asked who
  it is (`zwsm_driver::probe`: capabilities, init data, version, controller capabilities, home
  ID and Long Range nodes; read-only, no reset), at most 8 at once, 2.5 s each. The port is
  opened exclusively, and on Linux a program that holds it without a lock (a UUCP lock file,
  or an open file in `/proc` as far as this user may read) makes it `busy` without asking.
- **Network devices** that announce themselves over multicast DNS: SMLIGHT SLZB coordinators
  (`_slzb-06._tcp`), whose `/ha_info` page lists their radios with chip and mode (a Z-Wave
  radio's port is 6638 plus 1000 per radio before it), and SMHUB hubs (ESPHome's
  `_esphomelib._tcp` with `board=smhub`), whose `/api/v2/radios` and serial bridge settings
  say which ports it shares and which radio is Z-Wave. These are reported, not asked: SLZB
  devices and ser2net give their connection to the newest client, so asking would disconnect
  a program that uses it, and they cannot say whether one does. The question leaves from the
  default route's interface and the system's default one.
- **The SMHUB this program runs on**: its Z-Wave radios (`/api/v2/radios` on 127.0.0.1) are
  asked through their serial ports unless an application holds them.
- **An address the person names** (`host:port`, a serial port, or a device's address whose
  pages are read): asked, since they asked for it.

What is found is compared with the configured networks: by port (a network's own controller
is not asked), and by home ID (a controller that answers with a network's home ID at another
port is that network's, `moved`).

## Storage

`zwsm.sqlite` (WAL) in the data folder: `nodes` (each node's interview result and last values,
JSON, keyed by home ID and node ID), `settings` (each network's generated keys, its home ID and
its SmartStart list, keyed by network id), `meta` (the schema version; a newer database is
refused). Structural changes of a node are stored within 2 s, changed values at most every five
minutes (a report that repeats a value stores nothing); everything is stored when a network
stops, and the process ends only after the last write.
Only its owner may read the database. A node stored under another home ID than
the controller now has (another or a reset controller) is deleted.

`zwsm.toml` holds the settings people give: the networks (id, name, port, region, keys given by
hand), the API, MQTT and logging. It is written atomically (a temporary file, synced, renamed
over it, and the folder synced), and only its owner may read it. A missing file is a zwsm
without networks; an empty one is an error, since zwsm never writes one.

## Security

Network keys are generated per network at its first start (or taken from `zwsm.toml` or a
zwave-js-ui `settings.json`) and kept in the database, synced to the disk before the network
starts; they are never logged or sent by the API. Keys that are stored but cannot be read, and
keys missing for a network whose controller is known already, are never replaced by new ones:
the network is reported failed with the reason and does not start until they are back, are given
in `zwsm.toml`, or the network is removed with its stored data. S0 uses a temporary all-zero key only for Network Key Set. S2 keeps one SPAN per peer
and security class, resynchronises with Nonce Get/Report (SOS), drops duplicates by sequence
number, and bootstraps with KEX Get, Report, Set, the public keys, the PIN for authenticated
classes, the temporary keys, Network Key Get/Report/Verify and Transfer End, within the
specification's timers (TA 10 s, TAI 240 s). Under SmartStart, where nobody watches, the device's
key must match its entry's whole DSK, for every class. The S0 key is not offered in an S2 key
exchange: a device confirms it with S2 keys made from it, which zwsm does not have yet.

An interview asks which classes a node has. Silence means "not granted" only for a class not
known yet; for a class the node has, the interview fails and is repeated, so that a lost frame
never moves a node's commands into the clear.

## Limits

| What | Limit |
|---|---|
| networks | 16 |
| nodes per network | 232 classic and 4,000 Long Range |
| driver events waiting per subscriber | 2,048 |
| receive tasks per network | 64 |
| interviews at once per network | 4 (5 attempts each) |
| values per node | 2,048; descriptions of parameters are taken only during the interview |
| reads a node asks for (Hail) | one at a time per node, 10 s apart |
| waiters for reports per network | 512 |
| Serial API requests queued per network | 512 |
| link frames queued | 256 in, 16 out |
| frame decoder buffer | 4,096 bytes |
| S0 nonces | 8 per node, 256 nodes, 10 s each |
| S2 SPANs | 4,096 |
| SmartStart entries per network | 512 |
| Transport Service datagram | 2,047 bytes, 5 s to complete |
| encapsulation depth | 6 |
| store writes queued | 1,024 |
| network changes queued for followers | 64 |
| HTTP request body | 64 KiB |
| WebSocket message to a client | 10 s, then the client is closed |
| MQTT publications waiting (all sessions) | 4 MiB |
| MQTT packet | 256 KiB |
| MQTT messages waiting per session | 64 |
| HomeSM module: events queued | 1,024 |
| HomeSM module: commands and operations followed | 256 |
| HomeSM module: set-up conversations | 8, each ending after 30 minutes without an answer |
| HomeSM module: stops, starts and restarts of networks | one per network at a time; a start waits 60 s for the controller, a stop 10 s beyond the network's own 5 s for its port to close |
| controller search | one at a time, 8 s; 16 USB ports, 8 asked at once (2.5 s each); 16 network devices, pages of 64 KiB read within 2.5 s, 8 radios each; multicast DNS answers: 64 packets, 512 records, 32 instances, 2.1 s |

Nothing polls: timers are exact, changes are pushed. Rust code has no `unwrap`, `expect`,
`panic!` or `unsafe` outside tests (the workspace lints enforce it).
