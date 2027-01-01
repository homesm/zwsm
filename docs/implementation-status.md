# Implementation status

What zwsm does today against zwave-js-ui, its reference, and the Z-Wave specifications.
Everything below is verified against `zwsm-emulator` in the tests.

## Verified on hardware

Two controllers at once, each its own network:

- a Home Assistant ZWA-2 (EFR32ZG23, Z-Wave 7.23.1 bridge controller, Europe with Long Range)
  served by an SLZB-Ultima3 over TCP;
- an Aeotec Z-Stick 7 (EFR32ZG14, Z-Wave 7.17.2 bridge controller, Europe) on an SMHUB's USB
  port, served over TCP by ser2net.

Standalone and as HomeSM's module:

- each controller's start-up as zwave-js-ui reads it: home ID, node ID, primary and SUC/SIS
  role, RF region, LR channel, power level, maximum payloads, 16-bit node IDs; soft reset;
  ready in about 2 s;
- the node lists, including a sleeping battery Notification Sensor on each network (kept
  asleep, not marked dead when a ping goes unanswered), their device class before the first
  interview, and stored nodes checked against the controller at start;
- inclusion and exclusion mode opened and closed on one network while the other stays idle,
  and on both at once; the neighbour map;
- restarting one network (ready again in 1.3 to 1.7 s) while the other keeps running; a
  dropped TCP link (the bridge stopped for 10 s): that network reports failed with the reason
  at once and is ready again 3 s after the bridge returns; stopping and starting one network;
  a controller that cannot be reached at start: retried every 1 to 30 s without disturbing
  the other;
- MQTT: each network under its own base topic with its own Home Assistant bridge device, the
  inclusion switch over MQTT, a network's status published once per change;
- in HomeSM: the first network from the module's configuration, a second one set up through
  "Set up another Z-Wave network", both cards on Networks, "Which Z-Wave network?" before
  pairing, a pairing window on each network, each network's devices named after their class;
- finding them: the ZWA-2's radio from the SLZB-Ultima3's page and the stick from an SMHUB's
  serial bridge settings (both found over multicast DNS, not asked) on Windows; on the hub
  itself the stick on USB (asked: home ID and devices; reported busy while ser2net has it
  open) and the hub's own Z-Wave add-on radio (silent); asking either on request; a network
  pointed at a wrong port recognised by its home ID and moved back; in HomeSM, a second
  network set up by choosing the found stick, without typing;
- stopping and starting in HomeSM: the ZWA-2's network stopped from its page (its device
  offline; the controller then answered another program), kept stopped across a restart of
  HomeSM, started and restarted (running again within seconds); a restart of the network
  whose bridge was down ended with why, the network still failed and trying;
- 3.2 MB private memory for both networks with MQTT and the web UI, 3.0 MB as HomeSM's module;
  no measurable CPU while idle (Windows).

Not yet on hardware: including, excluding and interviewing a real device, S2 bootstrapping
with a real device, commands and reports of real devices.

## Done

| Area | Covered |
|---|---|
| Host interface | the Serial API frame layer with the specification's timing; every request zwave-js-ui uses at start-up (capabilities, init data, controller and protocol versions, home ID, LR nodes, RF region, power levels, maximum payloads, SUC/SIS role); soft reset; reconnection with back-off; 8- and 16-bit node IDs |
| Networks | several at once (16), each on its own controller, added, changed, started, stopped and removed at run time; a second controller of a running network is refused |
| Interviews | protocol info, node information, security discovery (S2 classes high to low, then S0), command class versions, endpoints (Multi Channel, aggregated members), each command class's own interview; retries with back-off; sleeping nodes at wake-up; re-interview |
| Security | S0 and S2 encapsulation, nonces and SPANs, duplicate detection, S2 bootstrapping with grant and PIN, SmartStart (provisioning list, prime, inclusion by DSK) |
| Inclusion | classic inclusion with Default, S2-only, S0 and insecure strategies; exclusion; failed-node removal and replacement |
| Routing | neighbours, return routes, priority routes, route rebuilding per node and for the network, background RSSI, power level tests |
| Encapsulation | Supervision (sent and answered), Multi Channel, CRC-16, Transport Service, Multi Command |
| Command classes | Basic, Binary and Multilevel Switch, Color Switch, Binary and Multilevel Sensor, Meter, Notification, Alarm Sensor, Battery, Wake Up, Version, Manufacturer Specific, Z-Wave Plus Info, Node Naming and Location, Association, Multi Channel Association, Association Group Information, Central Scene, Scene Activation, Scene Actuator and Controller Configuration, Configuration, Door Lock, Lock, the thermostat family (Mode, Setpoint, Operating State, Fan Mode and State, Setback), Humidity Control, Indicator, Protection, Sound Switch, Barrier Operator, Window Covering, Basic Window Covering, Clock, Time and Time Parameters, Hail, Device Reset Locally, Language, Energy Production, Entry Control, Application Status, Powerlevel; every other command class of the specification is named, its commands decoded by name |
| Values | zwave-js-ui's value IDs, metadata and names (from zwave-js's registries), so MQTT topics and value names match |
| Finding controllers | USB serial ports asked read-only (a held port is left alone, also when its program takes no lock), SLZB and SMHUB devices found over multicast DNS and their Z-Wave radios read from their pages, the SMHUB's own radios, an address asked on request; matched with the configured networks by port and home ID |
| Standalone | web UI, HTTP and WebSocket API, MQTT with Home Assistant discovery per network, zwave-js-ui key import |
| HomeSM | the `zwave` module with several networks, set-up conversations, pairing, removal, interview, diagnostics, refresh, backup, networks stopped, started and restarted on request |

## Not done yet

| Area | Missing |
|---|---|
| Device configuration database | zwave-js's device files (parameter definitions with labels and options, compatibility flags, associations to set). Configuration parameters come only from what a device reports itself (Configuration v3 and later) |
| Firmware | Firmware Update Meta Data (device firmware updates); controller firmware updates |
| Controller backup | NVM backup and restore of the controller |
| Locks | User Code, User Credential, Schedule Entry Lock, Door Lock Logging |
| Home Assistant's Z-Wave integration | the zwave-js-server WebSocket API it connects to (MQTT discovery works) |
| Specification items | the S0 key in an S2 key exchange (a device that asks for both gets its S2 classes); S2 multicast; Security 2 v2 (network layer security); filtering of duplicate Supervision sessions and Notification sequence numbers; draining a pull-mode node's notification queue (type 0xFF) |
| HomeSM | the `reconnect` conversation; firmware offers; carrying a replaced device's settings over (`replace`) |

## Where zwsm follows the specification rather than zwave-js

From the comparison of the specifications with zwave-js (kept outside this repository, as the
specification documents are for Z-Wave Alliance members):

- A node with no Version command class is treated as supporting version 1 of each command
  class, not the highest version zwsm knows.
- One command class whose interview fails does not end the interview of the others.
- Multilevel Sensor and Meter reports of types or scales the node did not advertise are kept
  and shown, as the specification requires, not dropped.
- An Application Busy answer is reported as an event and the request is not sent again by
  zwsm: zwave-js resends it even when the node said it queued the request, which then runs
  twice.
