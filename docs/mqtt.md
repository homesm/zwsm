# MQTT and Home Assistant

MQTT works as zeesm's does across networks: one broker session per network, each under the
network's own base topic `B`, and Home Assistant discovery with a bridge device per network.
Under `B` the topics are zwave-js-ui's, so that an installation moving from it keeps its topics
with `B` set to its prefix (`zwave`); `zwsm import-keys` takes that prefix over.

## Settings (`[mqtt]`)

| Key | Default | |
|---|---|---|
| `enabled` | false | |
| `url` | `mqtt://127.0.0.1:1883` | `mqtts://` with the machine's root certificates; `mqtt5://`, `mqtts5://` for MQTT 5 |
| `username`, `password` | | |
| `base_topics` | | each network's base topic by network id; a network not listed uses `zwsm/<id>`; no two published networks share one |
| `excluded_networks` | | networks with no session and no topics |
| `name` | `zwsm` | the gateway's name in `B/_CLIENTS/ZWAVE_GATEWAY-<name>`; each session's client ID is `<name>-<network>` |
| `node_names` | true | node names in topics instead of `nodeID_<n>` |
| `ignore_location` | false | leave the location out of topics |
| `payload` | `json` | `json` (`{"time", "value"}`), `raw` (the value), `value` (the whole value with its metadata) |
| `retain` | true | values retained |
| `ha_discovery` | false | Home Assistant discovery |
| `discovery_prefix` | `homeassistant` | |

## Topics

| Topic | |
|---|---|
| `B/[location/]<name or nodeID_n>/<cc>/<endpoint>/<property>[/<key>]` | a value; `/set` writes it (a JSON value, `{"value", "options"}`, or text that is turned into the value's type); a retained command, here and in the topics below, is never acted on |
| `<node topic>/status` | the node's state, retained |
| `<node topic>/<cc>/<endpoint>/notification` | command-class notifications, not retained |
| `B/driver/status` | `true` while the network's controller is ready, retained |
| `B/driver/inclusion` | `true` while the network includes a node, retained |
| `B/driver/inclusion/set`, `B/driver/restart/set`, `B/driver/rebuild_routes/set` | start or stop an inclusion (60 s), restart the network, rebuild its routes |
| `B/_CLIENTS/ZWAVE_GATEWAY-<name>/status` | `{"value": true}` while connected; the last will says `false` |
| `B/_CLIENTS/ZWAVE_GATEWAY-<name>/version` | zwsm's version |
| `B/_CLIENTS/ZWAVE_GATEWAY-<name>/api/<method>/set` | zwave-js-ui's API, answered on `.../api/<method>`: `getNodes`, `getInfo`, `writeValue`/`setValue`, `pingNode`, `refreshValues`, `refreshInfo`, `startInclusion`, `stopInclusion`, `startExclusion`, `stopExclusion`, `removeFailedNode`, `rebuildNodeRoutes`/`healNode`, `beginRebuildingRoutes`/`beginHealingNetwork`, `getAssociations`, `addAssociations`, `removeAssociations`, `setNodeName`, `setNodeLocation` |

A network that stops publishes `B/driver/status` and its gateway status `false` and
disconnects cleanly. One that is removed, excluded or given another base topic first clears
its retained topics (values, statuses, discovery). On every connection everything is published
again from the network's current state.

## Home Assistant discovery

Records are retained under `<prefix>/<component>/zwsm_<network>_node<n>/<object>/config`, so
that networks never share a topic, and carry `origin` (zwsm and its version). Nodes keep
zwave-js-ui's device identifiers and unique IDs (`zwavejs2mqtt_0x<home>_node<n>`,
`zwavejs2mqtt_0x<home>_Node<n>_<object>`), which the home ID keeps apart per network, so Home
Assistant keeps devices that move from zwave-js-ui; each names its network's bridge as
`via_device`. Availability is the node's status, the gateway's status and the driver's status
together (`availability_mode: all`).

Each network has a bridge device (`zwsm_<network>_bridge`): **Connection** (binary sensor),
**Version**, **Inclusion** (a switch), **Restart network** and **Rebuild routes** (buttons).

Entities per node: switches, lights (with RGB for Color Switch), covers, sensors with their
device and state classes, meters, binary sensors (Binary Sensor and the two-state notification
variables), battery, locks, climate (thermostat mode and setpoint), an event entity per scene
key, and configuration parameters as number and select entities (disabled by default).

When Home Assistant publishes `online` on `<prefix>/status`, discovery and state are published
again after a random 2 to 7 s, so that it has subscribed and many gateways spread over the
broker; a retained birth message is not acted on.
