# Web Server with a Resilient Connection

[`actix_web_resilient_example`](actix_web_resilient_example.rs) receives events and sends actions in one connection, with `ResilientBuilder::connect_with_messages`. The connection has a heartbeat and reconnects by itself. The wait before each attempt grows from one second to one minute.

```sh
export AMI_HOST=your_asterisk AMI_USERNAME=your_username AMI_PASSWORD=your_password
cargo run --example actix_web_resilient_example
```

`AMI_PORT` (5038), `AMI_HEARTBEAT_INTERVAL` (30 seconds) and `HTTP_ADDRESS` (`127.0.0.1:8080`) are optional.

The server has no authentication, and `/action` can do anything that the user of `manager.conf` can. Do not open it to a network as it is.

| Endpoint | Returns |
|---|---|
| `GET /events` | The last 1000 events, the newest first, as lists of headers |
| `GET /calls` | The channels that exist now, from `CoreShowChannels` |
| `POST /action` | The response to an action: `{"action": "Status", "headers": [["Channel", "PJSIP/100-00000001"]]}` |
| `GET /health` | Whether it is connected (200, or 503 if not), and how many connections, losses and missed updates there were |

An action that is not valid, or that the server refuses, returns 400. If the action did not reach the server, it is 503, and the client can try again. Otherwise it is 502, and the action may have run.

To see it reconnect, restart Asterisk and watch `/health`.
