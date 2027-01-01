# The HomeSM module

`zwsm module --endpoint <socket or pipe> --data <folder> [--memory-mib <n>]` runs zwsm as
HomeSM's Z-Wave module (`zwave`), built with the feature `homesm-module`. What the module
offers, its set-up conversations, devices, parts, capabilities and commands are described in
HomeSM's [`docs/modules/zwave.md`](https://github.com/homesm/homesm/blob/main/docs/modules/zwave.md); this page is how it is
built and fitted.

## Building

The module takes `homesm-modkit`, `homesm-protocol` and `homesm-base` from
[`homesm-kit/`](../homesm-kit/README.md), a copy of them. `homesm-kit/packaging/module.sh <folder>`
builds it for every machine HomeSM runs on, in the builder image, with the `module` profile
(size-optimised, full link-time optimisation) and without the `ui` and `mqtt` features. HomeSM's
packages take it from a release of zwsm and put it beside `homesm`. HomeSM's
core finds `zwsm` next to its own program (or `--zwsm`, `HOMESM_ZWSM`) and offers the module
when it is there.

## In the process

`src/module/` runs the application (`App`) without its API, UI or MQTT: the module follows
every network's driver events and the application's network changes, and turns them into
devices, readings, events, operation outcomes and health. The network set-up conversation
first looks for controllers (the architecture's "Finding controllers") and offers the ones no
network uses as choices, with "Another controller" for an address or serial port; choosing
one sets its network up. It reports a device record again
only when it changed, at most once a second; readings of stored values go out as stale with
their time. The module stops in order (its networks store their nodes and close their
controllers) on `shutdown`, on SIGTERM, and when the core's pipe on its standard input closes.

HomeSM stops, starts and restarts a network on request (`src/module/control.rs`). A stop sets
the network's `enabled = false` in `zwsm.toml`, so it stays stopped when the module starts
again, and ends once the controller's port is closed; a start or a restart sets it back and
ends once the controller is ready, or with why it is not within 60 s. A network that does not
run has its devices reported offline, their values unavailable, from what the store holds of
it (the controller's own node ID is stored with the home ID to leave it out), also when the
module starts with it stopped. So are the devices of a network whose controller cannot be
reached (it failed: the port does not open, the connection ended, it does not answer, or zwsm
stopped it for another network's home ID); a controller that is still connecting leaves them as
they were, so a start does not take them offline for its few seconds. They are back when the
controller is ready. A network stopped on request does not make the module degraded;
the module is failing only when every network failed, as zeesm reports it.
An interview that a stop cuts short is not counted against the node: it goes on at the next
start.

## Tested

`tests/homesm_module.rs` plays the core over the module protocol against emulated controllers:
two networks with their devices, commands and their outcomes, refusals, button events, a
pairing window on a named network, the set-up conversations, diagnostics, a backup, shutdown,
the stop when the core goes, a network stopped (its devices offline and refused, kept
stopped across a restart of the module), started and restarted, and a controller that goes
away (its devices offline). The mapping's tests in `src/module/translate.rs` take their meters
from Meter Reports laid out as the Meter command class sends them (`zwsm-driver`'s
`cc::sensor::meter_report`): an electric meter with import and export (energy and power), an
export meter alone, gas in m³ and ft³, water in m³ and US gallons, a heating meter, meters of
several media on one endpoint (each medium but electricity on a part of its own), cooling, a
meter device's kind, the refusal of commands to a meter's part of its own, and what is not
mapped: the electric scales
beside kWh, W, V and A, and every value of rate type 3, which the Meter command class reserves
and which is neither import nor export.
