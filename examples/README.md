# Examples

Run one with `cargo run --example <name>`. They connect to the server in `AMI_HOST`, `AMI_PORT`, `AMI_USERNAME` and `AMI_PASSWORD`, unless noted. All but `event_collector` also read a `.env` file: see [`.env.example`](../.env.example).

| Example | Shows |
|---|---|
| [`event_collector`](event_collector.rs) | **Start here for a service that receives events.** One connection that reconnects, queries the state again, and publishes every message as JSON, with a health check |
| [`actix_web_resilient_example`](actix_web_resilient_example.rs) | A web server that receives events and sends actions in one resilient connection. See [its documentation](RESILIENT_EXAMPLE.md) |
| [`actix_web_example`](actix_web_example.rs) | The same with a plain `Manager` and its own code to reconnect, for full control |
| [`watchdog_resilient_logging`](watchdog_resilient_logging.rs) | Only the watchdog, and what it logs |
| [`multiple_managers_logging`](multiple_managers_logging.rs) | Two servers in one application. Reads `AMI_HOST_1`, `AMI_HOST_2` and so on. See [the IDs in the log](INSTANCE_ID.md) |
| [`roundtrip_demo`](roundtrip_demo.rs) | `AmiEvent` to JSON and back. Needs no server |

To see the log of the library, set `RUST_LOG=info,asterisk_manager=debug`.
