# Asterisk Manager (asterisk-manager)

[![Crates.io](https://img.shields.io/crates/v/asterisk-manager.svg)](https://crates.io/crates/asterisk-manager)
[![Docs.rs](https://docs.rs/asterisk-manager/badge.svg)](https://docs.rs/asterisk-manager)
[![MIT License](https://img.shields.io/badge/license-MIT-blue.svg)](https://opensource.org/licenses/MIT)
[![CI](https://github.com/gabriellramos/rust-asterisk-manager/actions/workflows/rust.yml/badge.svg)](https://github.com/gabriellramos/rust-asterisk-manager/actions/workflows/rust.yml)

A modern, asynchronous, strongly-typed, and stream-based library for interacting with the Asterisk Manager Interface (AMI) in Rust.

This crate simplifies communication with AMI by handling connection, authentication, sending actions, and consuming events in an idiomatic Rust way, using Tokio and a type system that helps prevent errors at compile time. For production applications, it includes an optional resilient module with heartbeat monitoring, automatic reconnection, and fault-tolerant event streaming.

## Table of Contents

- [✨ Features](#-features)
- [🚀 Getting Started](#-getting-started)
  - [1. Installation](#1-installation)
  - [2. Usage Example](#2-usage-example)
- [📖 Core Concepts](#-core-concepts)
  - [Which One to Use](#which-one-to-use)
  - [The `Manager`](#the-manager)
  - [TLS](#tls)
  - [Sending Actions](#sending-actions)
  - [Consuming Events](#consuming-events)
- [📝 API Documentation with Utoipa](#-api-documentation-with-utoipa)
- [🔌 Resilient Connections](#-resilient-connections)
  - [Slow Readers](#slow-readers)
  - [Complete Messages](#complete-messages)
  - [Avoiding Duplicates](#avoiding-duplicates)
  - [Choosing the Events](#choosing-the-events)
- [🔌 Reconnection Strategy](#-reconnection-strategy)
- [🔒 Compatibility](#-compatibility)
- [🤝 Contributing](#-contributing)
- [📜 License](#-license)

## ✨ Features

-   **Strongly-Typed AMI Messages**: Actions, Events, and Responses are modeled as Rust `enum`s and `struct`s, improving type safety and enabling editor autocompletion.
-   **Intelligent Action Handling**: The `send_action` method automatically detects actions that return lists of events (e.g., `PJSIPShowEndpoints`). It transparently collects all related events and bundles them into a single, aggregated `AmiResponse`.
-   **Robust Concurrency**: The internal architecture uses dedicated I/O tasks (Reader, Writer, and Dispatcher) to prevent deadlocks, ensuring high performance even when receiving a flood of events while sending actions.
-   **Stream-Based API**: Consume AMI events reactively and efficiently using the `Stream` abstraction from `tokio_stream`.
-   **Resilient Connections**: Optional resilient module with heartbeat monitoring, automatic reconnection, infinite event streams, and configurable buffer sizes for production environments.
-   **Optional OpenAPI/Swagger Support**: Includes a `docs` feature flag that implements `utoipa::ToSchema` for the types that applications return as JSON, such as `AmiResponse`, `AmiEvent` and `AmiMessage`.
-   **Detailed Error Handling**: A comprehensive `AmiError` enum allows robust handling of different failure scenarios.

## 🚀 Getting Started

### 1. Installation

Add `asterisk-manager` to your `Cargo.toml`.

```toml
[dependencies]
asterisk-manager = "2.6.0" # Or the latest version
tokio = { version = "1", features = ["full"] }
tokio-stream = "0.1"
```

To enable automatic API documentation support for frameworks like Actix-web or Axum, enable the `docs` feature:

```toml
[dependencies]
asterisk-manager = { version = "2.6.0", features = ["docs"] }
```

### 2. Usage Example

This example connects to AMI, sends a simple action (`Ping`), and then sends a list-based action (`PJSIPShowEndpoints`), demonstrating how `send_action` handles both transparently.

```rust,no_run
use asterisk_manager::{Manager, ManagerOptions, AmiAction};
use std::collections::HashMap;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = ManagerOptions {
        port: 5038,
        host: "127.0.0.1".to_string(),
        username: "admin".to_string(),
        password: "password".to_string(),
        events: true,
    };

    let mut manager = Manager::new();
    manager.connect_and_login(options).await?;
    println!("Successfully connected to AMI!");

    // Send a simple action
    println!("\n--- Sending a simple action (Ping) ---");
    let ping_action = AmiAction::Ping { action_id: None };
    let ping_response = manager.send_action(ping_action).await?;
    println!("Ping Response: {:?}", ping_response);

    // Send a list-based action
    println!("\n--- Sending a list-based action (PJSIPShowEndpoints) ---");
    let list_action = AmiAction::Custom { 
        action: "PJSIPShowEndpoints".to_string(), 
        params: HashMap::new(),
        action_id: None 
    };
    let list_response = manager.send_action(list_action).await?;
    if let Some(events) = list_response.fields.get("CollectedEvents") {
        println!("Collected {} events.", events.as_array().map_or(0, |a| a.len()));
        // println!("Collected Events JSON: {}", events);
    }
    
    manager.disconnect().await?;
    println!("\nDisconnected.");
    Ok(())
}
```

## 📖 Core Concepts

### Which One to Use

| To | Use |
|---|---|
| Receive events and send actions in a service | `ResilientBuilder::connect_with_messages`: one connection that reconnects by itself |
| Only receive events, reconnecting | `ResilientBuilder::messages_stream` |
| Only send actions, reconnecting | `ResilientBuilder::connect` |
| Control the connection yourself | `Manager` |
| Send a common action | `Manager::send` with a type of `actions`, such as `Originate` |
| Send any other action | `Manager::send` with an `ActionRequest` |
| Read events of queues, calls, bridges and transfers | `events::Event::from(&message)` |
| Know the queues, the channels, the phones and the trunks at any time | `live::Live` |
| Follow each call through menus, queues, trunks and transfers | `live::Live::calls` |
| Read the records of the calls | `events::Event::Cdr` and `events::Event::CEL` |
| Read any event, with every header | `AmiMessage`, from a stream of messages |

`send_action`, `AmiAction`, `AmiEvent`, `all_events_stream` and `infinite_events_stream` came first and keep working. For new code, prefer the ones above: they have repeated headers, tell a refused action from a lost one, and report lost events.

### The `Manager`

The `Manager` struct is the main entry point. You first create an empty `Manager` with `Manager::new()` and then establish a connection with `manager.connect_and_login(options).await`. This method starts the internal, non-blocking I/O tasks. `Manager` is `Clone`, `Send`, and `Sync`, allowing it to be safely shared between multiple tasks.

### TLS

AMI sends the password and everything else in plain text. If the connection leaves a trusted network, turn on `tlsenable` in `manager.conf`, and use the `tls` feature:

```toml
asterisk-manager = { version = "2.6.0", features = ["tls"] }
```

```rust,ignore
let tls = TlsOptions::with_ca_pem(std::fs::read("ca.crt")?)?;

let mut manager = Manager::new().with_tls(tls.clone());
manager.connect_and_login(options).await?; // Usually on port 5039

// With automatic reconnection
let manager = ResilientBuilder::new(resilient_options).tls(tls).connect().await?;
```

The certificate is always verified. Use `TlsOptions::with_system_roots` if it comes from a public authority, and `server_name` if you connect to an address that is not in it.

The certificates of the `ast_tls_cert` script of Asterisk are refused, because they do not have the name of the server in a `subjectAltName`. To create your own authority and a certificate with OpenSSL 3:

```sh
openssl req -x509 -newkey rsa:2048 -noenc -days 3650 \
    -keyout ca.key -out ca.crt -subj "/CN=My PBX CA"
openssl req -x509 -newkey rsa:2048 -noenc -days 825 \
    -keyout asterisk.key -out asterisk.crt -subj "/CN=pbx.example.com" \
    -CA ca.crt -CAkey ca.key -addext "basicConstraints=critical,CA:FALSE" \
    -addext "subjectAltName=DNS:pbx.example.com,IP:10.0.0.10"
```

Set `asterisk.crt` as `tlscertfile` and `asterisk.key` as `tlsprivatekey` in `manager.conf`. The application only needs `ca.crt`. Keep `ca.key` away from both.

If the server cannot use TLS, `Manager::with_md5_login` and `ResilientBuilder::md5_login` at least do not send the password. The rest can still be read, and a short password can be guessed from the login.

### Sending Actions

Use the `manager.send_action()` method. It intelligently handles different types of responses:
-   For simple actions like `Ping`, it returns the direct response immediately.
-   For actions that return a list (e.g., `PJSIPShowEndpoints`), it automatically collects all related events, bundles them into a `CollectedEvents` field in the final `AmiResponse`, and returns after the list is complete.

Use `send` to handle refusals and failures as errors. The `actions` module has types for the most used actions:

```rust,ignore
use asterisk_manager::actions::{Originate, QueuePause};

// Before the call, to receive its result
let mut events = manager.all_events_stream().await;

let call = Originate::to_extension("PJSIP/100", "default", "200")
    .caller_id("Sales <200>")
    .variable("CUSTOMER", "Doe, Zoë")
    .ring_timeout(Duration::from_secs(20));

match manager.send(call).await {
    // The result comes in the `OriginateResponse` event with this ID
    Ok(response) => println!("calling: {:?}", response.action_id),
    Err(SendError::Refused(response)) => println!("refused: {:?}", response.message),
    // Safe to try again
    Err(SendError::NotSent(e)) => println!("the call was not placed: {e}"),
    Err(e) => println!("the call may have been placed: {e}"),
}

manager.send(QueuePause::pause("PJSIP/100").reason("lunch")).await?;
```

For any other action, use an `ActionRequest`. It keeps the order of the headers, can repeat them, and has its own timeout:

```rust,ignore
let request = ActionRequest::new("MessageSend")
    .header("To", "pjsip:100")
    .header("From", "sip:sales@example.com")
    .header("Body", "Hello")
    .timeout(Duration::from_secs(5));
manager.send(request).await?;
```

If you send an `Originate` as an `ActionRequest`, add `Async: true`. Without it, the server holds the events and the other actions of the connection until the call is answered.

### Consuming Events

The library uses a broadcast channel to fan-out events. To consume them, obtain a stream with `manager.all_events_stream().await`. This allows multiple parts of your application to independently listen to the same AMI events.

```rust,ignore
let mut stream = manager.all_events_stream().await;
while let Some(Ok(event)) = stream.next().await {
    println!("Event received: {:?}", event);
}
```

## 📝 API Documentation with Utoipa

This library provides optional support for `utoipa` to automatically generate OpenAPI (Swagger) schemas for your web application. 

This feature is available starting from version `2.0.0`.

To enable it, add the `docs` feature in your `Cargo.toml`:
```toml
asterisk-manager = { version = "2.6.0", features = ["docs"] }
```
With this feature enabled, `AmiResponse`, `AmiAction`, `AmiEvent` with its data, and `AmiMessage` implement `utoipa::ToSchema`. You can then reference them directly in your Actix-web or Axum controller documentation.

```rust,ignore
// In your application's controller
use asterisk_manager::AmiResponse;
use utoipa::OpenApi;

#[derive(OpenApi)]
#[openapi(
    //...
    components(
        schemas(AmiResponse) // This now works directly!
    )
)]
pub struct ApiDoc;
```

## 🔌 Resilient Connections

For production applications that require high availability and fault tolerance, the library provides a `resilient` module with automatic reconnection, heartbeat monitoring, and infinite event streams.

### Features

- **Automatic Reconnection**: Automatically reconnects when the connection is lost
- **Heartbeat Monitoring**: Configurable ping intervals to detect connection issues  
- **Infinite Event Streams**: Never-ending event streams that handle reconnection transparently
- **Configurable Buffer Sizes**: Optimize memory usage for high-throughput applications
- **Watchdog Functionality**: Monitors authentication status and triggers reconnection

Configuration notes:

- `heartbeat_interval` (seconds): controls how often a heartbeat `Ping` is sent when using the `resilient` module. Lower values mean faster failure detection but more AMI traffic.
- `max_retries`: in the infinite streams without a `Backoff`, `max_retries` + 1 attempts follow each other at once, then there is a pause of 5 seconds, and the cycle repeats.
- `metrics`: in the infinite streams, an optional `ResilientMetrics` instance for collecting reconnection statistics (attempts, successes, failures, timing). Set to `Some(ResilientMetrics::new())` to enable metrics collection.

### Example Usage

```rust,no_run
use asterisk_manager::events::Event;
use asterisk_manager::resilient::{Backoff, ResilientBuilder, ResilientOptions};
use asterisk_manager::{ActionRequest, ManagerOptions, Update};
use tokio_stream::StreamExt;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = ResilientOptions {
        manager_options: ManagerOptions {
            port: 5038,
            host: "127.0.0.1".to_string(),
            username: "admin".to_string(),
            password: "password".to_string(),
            events: true,
        },
        ..Default::default()
    };
    let builder = ResilientBuilder::new(options).backoff(Backoff::default());

    // One connection, which reconnects by itself, for events and actions
    let (manager, mut updates) = builder.connect_with_messages().await?;
    while let Some(update) = updates.next().await {
        match update {
            // Also after each reconnection: what happened in between is lost
            Update::Connected => {
                let manager = manager.clone();
                tokio::spawn(async move {
                    let queues = manager.send(ActionRequest::new("QueueStatus")).await;
                    println!("{queues:?}");
                });
            }
            Update::Message(message) => {
                if let Event::Hangup(event) = Event::from(&message) {
                    println!("{} ended: {:?}", event.channel.name, event.cause);
                }
            }
            Update::Disconnected { reason, .. } => println!("disconnected: {reason}"),
            Update::Missed(count) => println!("{count} updates lost"),
            _ => {}
        }
    }
    Ok(())
}
```

### Slow Readers

Events wait in a buffer (`buffer_size`) until your application reads them. If it is slower than the server for too long, for example while a message broker does not respond, the oldest events are lost. `ResilientBuilder` tells you how many, and the stream goes on:

```rust,ignore
let mut events = Box::pin(ResilientBuilder::new(options).events_stream().await?);
while let Some(event) = events.next().await {
    match event {
        Ok(event) => publish(event).await,
        Err(AmiError::EventStreamLagged(e)) => log::error!("events lost: {e}"),
        Err(e) => return Err(e), // Only if you set a `Backoff` with a limit of attempts
    }
}
```

`infinite_events_stream` only logs a warning.

### Complete Messages

`AmiEvent` has one value for each header. `messages_stream` returns each event as the server sent it, with every header in order, also the repeated ones. It also tells about the connection, so that you know when to query again what you may have missed:

```rust,ignore
let mut updates = Box::pin(ResilientBuilder::new(options).messages_stream().await?);
while let Some(update) = updates.next().await {
    match update? {
        Update::Connected => query_current_state().await,
        Update::Message(message) => {
            println!("{} on {:?}", message.name(), message.get("Channel"));
            for variable in message.get_all("ChanVariable") {
                println!("{variable}");
            }
            // [["Event","Hangup"],["Channel","PJSIP/100-00000001"], ...]
            publish(serde_json::to_string(&message)?).await;
        }
        Update::Disconnected { reason, .. } => log::warn!("disconnected: {reason}"),
        Update::Missed(count) => {
            log::error!("{count} updates lost");
            query_current_state().await;
        }
        _ => {} // Later versions may have more
    }
}
```

`message.event()` converts it to an `AmiEvent`. For the events of queues, calls, bridges and transfers, `events::Event` has more types. It never fails: what the server omits is `None`, and an event without a type is `Other`.

```rust,ignore
match Event::from(&message) {
    Event::AgentConnect(event) => {
        println!("{} answered after {:?}", event.interface, event.hold_time);
    }
    // The server may omit the channels here, if they no longer exist
    Event::AgentComplete(event) => println!("talked for {:?}", event.talk_time),
    Event::Hangup(event) => println!("{} ended: {:?}", event.channel.uniqueid, event.cause),
    _ => {}
}
```

To also send actions in the same connection, use `connect_with_messages`:

```rust,ignore
let (manager, mut updates) = ResilientBuilder::new(options).connect_with_messages().await?;
```

The example [`event_collector`](examples/event_collector.rs) is a complete application: it queries the state after each connection, publishes the messages as JSON, and has a health check with counters.

### The State of the Queues, the Channels and the Phones

`Live` keeps it from the events. It asks the server for the state after each connection and after a loss, and tells what changes:

```rust,ignore
let (manager, updates) = ResilientBuilder::new(options).connect_with_messages().await?;
let mut live = Live::new(manager, updates).queues().channels().phones();

while let Some(change) = live.next().await {
    if let Change::Queue { name, .. } = change {
        if let Some(queue) = live.state().queue(&name) {
            println!("{name}: {} waiting", queue.callers.len());
        }
    }
}
```

With `.calls()`, it also follows each call, and gives the whole of it when it ends: the menus and what the caller chose, the queues and each agent that rang, the trunks, the transfers, and how long each one took:

```rust,ignore
let mut live = Live::new(manager, updates).calls().trunks(["PJSIP/provider"]);

while let Some(change) = live.next().await {
    if let Change::CallEnded { call, .. } = change {
        println!("{:?}: waited {:?}, talked {:?}", call.direction(), call.waited(), call.talked());
        for step in &call.steps {
            println!("  {:?}", step.activity);
        }
    }
}
```

The dialplan can mark the call with what the server does not tell. This is a step too, `Activity::UserEvent`:

```text
same => n,UserEvent(Menu,Option: 2)
```

`call.is_complete` is `false` if events were lost during the call, or if it started before the connection.

With `.registrations()`, it also keeps whether each trunk is registered in its provider:

```rust,ignore
for trunk in live.state().registrations() {
    println!("{}: {:?}", trunk.name, trunk.status);
}
```

For one customer of a shared server, add `.tenant(tenant)`. The classes that the user of AMI needs, and what the server does not tell, are in the documentation of the `live` module.

The example [`queue_panel`](examples/queue_panel.rs) shows the queues in the terminal: who waits, and what each agent does.

### Queues, Calls and Dialplan

`list` returns the messages of an action that answers with a list:

```rust,ignore
for message in manager.list(QueueStatus::new().queue("sales")).await? {
    if let Event::QueueMember(agent) = Event::from(&message) {
        println!("{}: paused {:?}", agent.interface, agent.paused);
    }
}
```

`actions` has types to manage the queues, and also for:

```rust,ignore
// The supervisor hears the call, and only the agent hears the supervisor
let spy = Originate::to_spy("PJSIP/supervisor", &agent.uniqueid, SpyMode::Whisper);
manager.send(spy).await?;

manager.send(MixMonitor::new(&channel, "sales/call.wav")).await?;

// The same as `dialplan reload` in the command line of the server
manager.send(Reload::dialplan()).await?;

// Who is registered now. `Event::ContactStatus` tells what changes after that
for message in manager.list(PJSIPShowEndpoints::new()).await? {
    if let Event::EndpointList(phone) = Event::from(&message) {
        println!("{}: {:?}", phone.endpoint, phone.contacts);
    }
}

manager.send(BlindTransfer::new(&channel, "200").context("internal")).await?;
manager.send(MuteAudio::mute(&channel, MutedAudio::Said)).await?;

// The modules with this text in their name
let response = manager.send(ModuleShow::like("pjsip")).await?;
for module in ModuleShow::modules(&response) {
    println!("{} runs: {}", module.name, module.is_running);
}
```

Conferences and parked calls:

```rust,ignore
// The name of the channel has to be the whole one
manager.send(ConfbridgeMute::new("sales", "PJSIP/100-00000001")).await?;
manager.send(ConfbridgeLock::new("sales")).await?;

let park = Park::new(&channel).parking_lot("default").time_limit(Duration::from_secs(60));
manager.send(park).await?;
for message in manager.list(ParkedCalls::new()).await? {
    if let Event::ParkedCall(call) = Event::from(&message) {
        println!("{:?}: {}", call.space, call.parkee.name);
    }
}
```

### Avoiding Duplicates

An application may receive the same event twice, for example when two of them collect from the same server during a deploy. AMI has no ID for events, but you can make one. With `timestampevents = yes` in `manager.conf`, the server adds a `Timestamp` with microseconds, once for each event, so every connection receives the same message:

```rust,ignore
// With the `v5` feature of the `uuid` crate. `server` is a fixed name for this Asterisk.
let id = message
    .get("Timestamp")
    .map(|_| Uuid::new_v5(&Uuid::NAMESPACE_OID, format!("{server}{json}").as_bytes()));
```

The same event always has the same ID, and the consumer can ignore the ones that it already has. Every collector of the same server must use the same `server`. The answers of an action, such as `QueueStatus`, have no `Timestamp`: they are the current state, so replace the previous one instead.

This avoids duplicates, not losses: the server does not send again what happened without a connection. That is what `Update::Connected` and `Update::Missed` are for.

### Choosing the Events

A busy server sends many events that your application may not need. `EventFilter` tells the server which ones to send, in every connection:

```rust,ignore
let builder = ResilientBuilder::new(options)
    .event_filter(EventFilter::except(["VarSet", "RTCPSent", "RTCPReceived"]));

// Only some events
let calls = Manager::new().with_event_filter(EventFilter::only(["Newchannel", "Hangup"]));

// No events, for a connection that only sends actions
let actions = Manager::new().with_event_filter(EventFilter::none());

// Only some queues, and the channels of a customer of a shared server
let customer = EventFilter::queues(["acme-sales", "acme-support"])
    .or(EventFilter::tenants(["acme"]))
    .without(["VarSet"]);
```

The tenant is the `tenantid` of the PJSIP endpoint, or `CHANNEL(tenantid)` in the dialplan. The filter saves work, but does not separate the customers for security: the same user can still read everything.

The user in `manager.conf` needs the `system` class in its `write` option for all of them but `none`. Otherwise the connection fails with the response of the server. See the documentation of `EventFilter` for other details, such as how it combines with the `eventfilter` option.

### Customers that Share a Server

Optional, for several customers in one Asterisk server. `Tenant` tells them apart by the `tenantid` of the channels, and by a prefix in the names of the endpoints, queues and contexts:

```rust,ignore
let acme = Tenant::new("acme"); // PJSIP/acme-100, acme-sales, acme-internal

// Its calls, queues, registrations and pauses
let builder = ResilientBuilder::new(options).event_filter(acme.filter());

// Or all the events in one connection, and whose each one is
if acme.owns(&message) == Some(true) { /* ... */ }

// Refused before it is sent, if it is of another customer
manager.send(acme.restrict(QueuePause::pause("PJSIP/acme-100").queue("acme-sales"))).await?;
```

It avoids mistakes, but is not a security limit. See the documentation of `Tenant` for the configuration that the server needs.

## 🔌 Reconnection Strategy

### Traditional Approach

A plain `Manager` does not reconnect by itself, unless you call `start_watchdog`. When the connection is lost:

- The actions that wait for a response fail with `AmiError::ConnectionClosed`, and the next ones with `AmiError::NotConnected`.
- The event streams return `AmiEvent::InternalConnectionLost`, and do **not** end.

Call `connect_and_login` again in the same `Manager`. Its streams go on with the events of the new connection.

### Resilient Approach

For applications that need automatic reconnection without manual implementation, use the `resilient` module described in the previous section. This provides production-ready reconnection logic with heartbeat monitoring and automatic retry mechanisms.

By default, it retries at fixed intervals. When many clients use the same server, prefer a growing delay with a random part, so that they do not all come back at the same moment:

```rust,ignore
let backoff = Backoff::new(Duration::from_millis(500), Duration::from_secs(30));
let events = infinite_events_stream_with_backoff(options, backoff).await?;
```

For complete examples of both approaches, see:
- **Traditional**: [`examples/actix_web_example.rs`](examples/actix_web_example.rs) - Manual reconnection handling
- **Resilient**: [`examples/actix_web_resilient_example.rs`](examples/actix_web_resilient_example.rs) - Automatic reconnection

## 🔒 Compatibility

Upgrading within 2.x should not need changes in your code. New behavior comes in new functions, and the old ones keep working, marked as deprecated when there is a better way. CI compares the public API with the last release, and runs an application written for the first versions of 2.x. A minor version may need a newer Rust. See [Compatibility](CONTRIBUTING.md#compatibility) for the rules.

## 🤝 Contributing

Contributions are very welcome\! If you find a bug, have a suggestion for improvement, or want to add support for more actions and events, feel free to open an [Issue](https://github.com/gabriellramos/rust-asterisk-manager/issues) or a [Pull Request](https://github.com/gabriellramos/rust-asterisk-manager/pulls). See [CONTRIBUTING.md](CONTRIBUTING.md) for the checks and how to run the tests against a real Asterisk server.

## 📜 License

This project is licensed under the [MIT License](https://github.com/gabriellramos/rust-asterisk-manager/blob/master/LICENSE).

## ⭐ Acknowledgements

This work was inspired by the simplicity and effectiveness of the following libraries:

- [NodeJS-AsteriskManager](https://github.com/pipobscure/NodeJS-AsteriskManager)
- [node-asterisk](https://github.com/mscdex/node-asterisk)
- Thanks to all contributors and the Rust community.