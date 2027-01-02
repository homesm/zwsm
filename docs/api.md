# HTTP and WebSocket API

The standalone role answers on `[api] listen` (default `127.0.0.1:8091`), JSON in and out,
under `/api/v1/`. Without `[api] token` only this machine is answered, unless `[api] open =
true`; with a token every request carries `Authorization: Bearer <token>` (or `?token=` for
the WebSocket). Without a token a web page of another site (its `Origin` is not the `Host` asked)
gets 403, and, unless the API is open, so does a request whose `Host` is neither `localhost` nor
a loopback address. An open API cannot tell a name another site made to point here from its own:
use a token where that matters. Request bodies are at most 64 KiB. Errors are `{"error": "..."}` with 400
(invalid), 404 (unknown network, node or action), 409 (busy), 503 (the network is stopped or
its controller not ready), 504 (the device did not answer) or 502 (another failure).

## The application and its networks

| Method and path | Does |
|---|---|
| `GET /health` | version, uptime, networks, ready networks, nodes |
| `GET /networks` | every configured network: `id`, `name`, `port`, `rfRegion`, `softReset`, `enabled`, `mqtt`, `mqttBaseTopic`, `state` (`connecting`, `initializing`, `ready`, `failed`, `stopped`), `detail` (the controller's port while connecting; the reason while failed, for example the error of the last attempt to open the port, which is retried every 1 to 30 s), `homeId`, `nodes`; and `limit` (16) |
| `POST /networks` | adds one: `{name, port, rfRegion?, softReset?, enabled?, mqtt?, mqttBaseTopic?, id?}`; an empty id is made from the name; it starts when enabled |
| `GET /networks/<id>` | one network |
| `PUT /networks/<id>` | changes one (the same body); it starts again with the new settings |
| `DELETE /networks/<id>[?forget=true]` | removes one; its stored nodes, SmartStart list and keys stay unless `forget` |
| `POST /networks/<id>/actions/start`, `stop`, `restart` | starts or stops it (kept in the configuration), or restarts it |
| `POST /search` | looks for Z-Wave controllers (see the architecture's "Finding controllers"); body `{address?}` asks only that port or device. Answers `{controllers, others, usb, network}`: each found one has `port`, `connection` (`serial`, `network`), `source` (`usb`, `slzb`, `smhub`, `address`), `name`, `status` (`answered`, `reported`, `unknown`, `busy`, `not_zwave`, `configured`), and when known `identity` (`homeId`, `ownNodeId`, `nodes`, manufacturer and product IDs, firmware, library, chip, `isPrimary`, `isSis`), `chip`, `detail`, `network` (the configured network it is) and `moved` (that network's controller, found at another port). One search at a time: 409 meanwhile |

A network's keys are never sent by the API.

## One network: `/networks/<id>/...`

| Method and path | Does |
|---|---|
| `GET controller` | the controller's state, what was learned of it (home ID, node ID, chip, library, region, power level, Long Range), and `inclusion`: the last inclusion event (see Events), so a page opened during an inclusion can still answer a grant or PIN question |
| `GET nodes` | every node, summarised |
| `GET nodes/<n>` | one node: its values with their metadata, endpoints and command classes, security classes, statistics |
| `DELETE nodes/<n>` | removes a failed node |
| `POST nodes/<n>/values` | writes a value: `{valueId: {commandClass, endpoint, property, propertyKey?}, value, options?: {transitionDuration, volume}}`; the result says `success`, `working` (with its duration), `sent`, `queued` (a sleeping node) or `fail` |
| `POST nodes/<n>/actions/ping`, `refresh`, `reinterview`, `neighbors`, `routes`, `replace` | as named; `replace` starts replacing a failed node |
| `GET nodes/<n>/associations[?endpoint=]`, `POST` with `{endpoint, group, targets: [{nodeId, endpoint?}], remove}` | association groups and their members |
| `GET nodes/<n>/config/<param>[?endpoint=]`, `POST` with `{value, size, endpoint?}` | a configuration parameter |
| `POST nodes/<n>/name` | `{name?, location?}`, stored on the node (Node Naming and Location) |
| `POST rebuild-routes` | rebuilds every listening node's routes; progress as events |
| `GET map` | each node's neighbours |
| `POST inclusion` | `{action: start, stop, start_exclusion, stop_exclusion, strategy?: default, security_s2, security_s0, insecure, seconds?}` (1 to 600, default 60) |
| `POST inclusion/grant` | `{securityClasses, clientSideAuth}`: the classes granted to a joining node |
| `POST inclusion/dsk` | `{pin}`: the first five digits of the joining node's DSK |
| `GET provisioning`, `POST` an entry `{dsk, securityClasses, name?}`, `DELETE ?dsk=` | the SmartStart list |

## Events: `GET /events?network=<id>` (WebSocket)

The first message is `{"type": "networks", "networks": [...]}`, sent again whenever a network
is added, changed, started, stopped or its controller's state changes. With a network named,
`{"type": "snapshot", "network", "state", "controller", "inclusion", "nodes"}` follows (every node in full),
then `{"type": "event", "network", "event": {...}}` for each driver event: `controllerState`,
`driverReady`, `nodeAdded`, `nodeRemoved`, `nodeStatus`, `nodeReady`, `interviewStarted`,
`interviewStage`, `interviewCompleted`, `interviewFailed`, `valueUpdated`, `valueRemoved`,
`valueNotification`, `metadataUpdated`, `notification`, `wakeUp`, `nodeInfoReceived`,
`nodeCacheChanged`, `statistics`, `inclusion` (its `state`: `started`, `stopped`,
`node_found`, `node_added`, `grant_security_classes`, `validate_dsk`, `bootstrap_failed`,
`failed`, `exclusion_started`, `exclusion_stopped`, `node_excluded`, `exclusion_failed`,
`replace_waiting`, `smart_start_listening`), `rebuildRoutes`, `firmwareUpdate`. A client that
falls behind gets a new snapshot; one that takes more than 10 s to take a message is closed.
