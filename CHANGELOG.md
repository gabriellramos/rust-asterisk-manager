# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

-   `actions::UserEvent` sends an event of the application, and `events::UserEvent` has the fields that its sender chose. ([#104](https://github.com/gabriellramos/rust-asterisk-manager/issues/104))
-   `Activity::UserEvent`: an event that the dialplan sends with `UserEvent` is a step in the trace of its call, to mark what the server does not tell. ([#104](https://github.com/gabriellramos/rust-asterisk-manager/issues/104))
-   `HangupCause`, `ChannelState` and `OriginateReason`, with names for the numbers of the server, and methods in `ExtensionStatus` for its flags, such as `is_ringing`. The fields keep their types. ([#105](https://github.com/gabriellramos/rust-asterisk-manager/issues/105))

### Fixed

-   The documentation of `OriginateResponse::reason` said that 5 is busy. A busy PJSIP phone has 0, as one that does not exist: the cause of its `Hangup` tells them apart. ([#105](https://github.com/gabriellramos/rust-asterisk-manager/issues/105))
-   The channel of an `events::UserEvent` could be a field that its sender chose, if it had the name `Uniqueid`. ([#104](https://github.com/gabriellramos/rust-asterisk-manager/issues/104))

## [2.6.0] - 2026-12-29

### Added

-   The `live` module, which keeps the state of the queues, the channels and the phones from the events. It asks the server for it after each connection and after a loss, and tells what changes. `Live::tenant` keeps only what is of one customer. ([#93](https://github.com/gabriellramos/rust-asterisk-manager/issues/93))
-   `Tenant::owns_name` and `Tenant::owns_channel`, to keep only the part of a customer. ([#93](https://github.com/gabriellramos/rust-asterisk-manager/issues/93))
-   `Live::calls` follows each call through its menus, queues, agents, trunks and transfers, and gives the whole of it when it ends, also if several calls were joined. ([#96](https://github.com/gabriellramos/rust-asterisk-manager/issues/96))
-   Types for the records of the calls: `Event::Cdr` and `Event::CEL`. Their times are `LocalTime`, because the server does not say its time zone. ([#94](https://github.com/gabriellramos/rust-asterisk-manager/issues/94))
-   Types for the events of the conferences, and the actions to list, mute, kick, lock and record them, such as `ConfbridgeMute`. ([#94](https://github.com/gabriellramos/rust-asterisk-manager/issues/94))
-   Types for the events of the parked calls, and the actions `Park`, `ParkedCalls` and `Parkinglots`. ([#94](https://github.com/gabriellramos/rust-asterisk-manager/issues/94))
-   `Live::registrations` keeps whether each PJSIP trunk is registered in its provider. Also the types `Event::Registry` and `Event::OutboundRegistrationDetail`, and the actions `PJSIPShowRegistrationsOutbound`, `PJSIPRegister` and `PJSIPUnregister`. ([#101](https://github.com/gabriellramos/rust-asterisk-manager/issues/101))
-   `Tenant::restrict` accepts the actions on a conference, a parking lot or the registration of a trunk of the customer. ([#94](https://github.com/gabriellramos/rust-asterisk-manager/issues/94), [#101](https://github.com/gabriellramos/rust-asterisk-manager/issues/101))

### Changed

-   The events of the new types were `Event::Other` before. If you find one of them by its name in `Other`, use its variant.
-   `Tenant::owns` and `Tenant::filter` also use the names of the conferences and of the parking lots, so more events are of a customer. ([#94](https://github.com/gabriellramos/rust-asterisk-manager/issues/94))

### Fixed

-   `Tenant::restrict` refuses to change a variable with `TRANSFER` in its name, such as `BLINDTRANSFER`: the server calls back the device in it, which could be of another customer. ([#94](https://github.com/gabriellramos/rust-asterisk-manager/issues/94))
-   The documentation of `Event::QueueCallerAbandon` said that the caller hung up. The server also sends it when the queue ends the wait, for example by its timeout. ([#96](https://github.com/gabriellramos/rust-asterisk-manager/issues/96))

## [2.5.0] - 2026-12-28

### Added

-   Types in `events` for the state of the queues (`QueueParams`, `QueueMember`, `QueueEntry` and `QueueSummary`), and for 24 more events of channels, agents, devices and the server. An event that was `Other` can now have its own type. ([#79](https://github.com/gabriellramos/rust-asterisk-manager/issues/79))
-   `events::Channel` has the `tenant_id` of the channel, for a server that several customers share. ([#79](https://github.com/gabriellramos/rust-asterisk-manager/issues/79))
-   `Manager::list` returns the messages of a list, to read with `events::Event`. ([#81](https://github.com/gabriellramos/rust-asterisk-manager/issues/81))
-   Types in `actions` for the queues: `QueueStatus`, `QueueSummary`, `QueuePenalty`, `QueueMemberRingInUse`, `QueueReset`, `QueueWithdrawCaller` and `QueueChangePriorityCaller`. ([#81](https://github.com/gabriellramos/rust-asterisk-manager/issues/81))
-   Types in `actions` for the calls: `CoreShowChannels`, `MixMonitor` and `StopMixMonitor`, and `Originate::to_spy` for a supervisor to hear, whisper or join a call. ([#81](https://github.com/gabriellramos/rust-asterisk-manager/issues/81))
-   Types in `actions` for the dialplan: `Reload`, with `Reload::dialplan`, `ShowDialPlan`, `DialplanExtensionAdd`, `DialplanExtensionRemove`, `ExtensionState` and `ExtensionStateList`. ([#81](https://github.com/gabriellramos/rust-asterisk-manager/issues/81))
-   Filters by what an event has, and not only by its name: `EventFilter::queues`, `every_queue`, `tenants` and `with_value`. `or` adds the events of another filter, and `without` takes names away. ([#82](https://github.com/gabriellramos/rust-asterisk-manager/issues/82))
-   `Tenant`, for the customers that share a server. It tells whether an event is of one of them, filters its events, and refuses an action on something of another one. `Originate::tenant` sets the tenant of a call. All of it is optional. ([#85](https://github.com/gabriellramos/rust-asterisk-manager/issues/85))
-   `Manager::with_md5_login` and `ResilientBuilder::md5_login`, to log in without sending the password. The default does not change. ([#23](https://github.com/gabriellramos/rust-asterisk-manager/issues/23))
-   Types in `actions` for the modules: `ModuleLoad`, `ModuleCheck` and `ModuleShow`, which lists them, and the events `Load` and `Unload`. ([#87](https://github.com/gabriellramos/rust-asterisk-manager/issues/87))
-   Types in `actions` for the phones and their calls: `PJSIPShowEndpoints` and `PJSIPShowContacts` to know who is registered, `BlindTransfer`, `Atxfer` and `CancelAtxfer`, `MuteAudio` and `PlayDTMF`. Also the events of these lists, of the recordings and of the supervisors. ([#89](https://github.com/gabriellramos/rust-asterisk-manager/issues/89))

### Changed

-   Reading events needs fewer allocations, and takes less time. See `PERFORMANCE.md` in the repository. ([#73](https://github.com/gabriellramos/rust-asterisk-manager/issues/73))

### Fixed

-   An action with a NUL character in a header is refused, like one with a line break. The server cuts the value there, so the action could apply to something else. ([#81](https://github.com/gabriellramos/rust-asterisk-manager/issues/81))
-   The `Debug` output of a login with `AuthType: MD5` showed its key, which helps to guess the password. ([#23](https://github.com/gabriellramos/rust-asterisk-manager/issues/23))

## [2.4.0] - 2026-12-27

### Added

-   The `actions` module, with types for the most used actions: `Originate`, `Hangup`, `Redirect`, `QueueAdd`, `QueueRemove`, `QueuePause`, `Getvar` and `Setvar`. `Originate` does not hold the connection until the call is answered, and gives its variables their exact value, also with commas. ([#25](https://github.com/gabriellramos/rust-asterisk-manager/issues/25))
-   The `events` module, with types for the events of queues, calls, bridges and transfers. `Event::from` makes them from an `AmiMessage`, and never fails: what the server omits is `None`. ([#67](https://github.com/gabriellramos/rust-asterisk-manager/issues/67))

### Changed

-   The documentation starts with which type to use for each need, and its examples use one connection for events and actions.

### Fixed

-   The JSON of an `AmiEvent::UnknownEvent` had the `Event` key twice, which some readers refuse. Its `fields` do not change. ([#69](https://github.com/gabriellramos/rust-asterisk-manager/issues/69))
-   The `Debug` output of an `AmiAction::Custom` showed the `Secret` and `Password` headers. ([#69](https://github.com/gabriellramos/rust-asterisk-manager/issues/69))
-   The web examples: `/calls` of the resilient one always returned an empty list, and the traditional one did not reconnect by itself. ([#69](https://github.com/gabriellramos/rust-asterisk-manager/issues/69))

## [2.3.1] - 2026-12-27

### Fixed

-   An action that took more than 10 seconds, such as an `Originate` without `Async`, made the heartbeat close a working connection. The server handles one action at a time in each connection, so the heartbeat now gives its ping more time while others are pending, up to five minutes. A dead connection may take that much longer to be detected. ([#63](https://github.com/gabriellramos/rust-asterisk-manager/issues/63))
-   When the server closed the connection, the actions that were waiting for a response only failed after their timeout, 10 seconds by default. They now fail at once with `AmiError::ConnectionClosed`, as documented. The heartbeat no longer keeps the memory of a closed connection for that time. ([#63](https://github.com/gabriellramos/rust-asterisk-manager/issues/63))
-   Two logins at the same time, in clones of a manager, could receive the response of each other. ([#63](https://github.com/gabriellramos/rust-asterisk-manager/issues/63))

## [2.3.0] - 2026-12-27

### Added

-   TLS connections, with the new `tls` feature: `TlsOptions` and `Manager::with_tls`. The certificate of the server is always verified, against the authorities of the system or your own, and reconnections also use TLS. ([#22](https://github.com/gabriellramos/rust-asterisk-manager/issues/22))
-   `resilient::ResilientBuilder`, which combines TLS and `Backoff` for resilient connections. Its `events_stream` also returns `AmiError::EventStreamLagged` with the number of events that a slow reader lost, and goes on. ([#50](https://github.com/gabriellramos/rust-asterisk-manager/issues/50))
-   `messages_stream`, in `Manager` and in `ResilientBuilder`: a stream of `AmiMessage`, each event as the server sent it, with every header in order and all the values of the repeated ones, such as `ChanVariable`. It also has the events that lack a header of their type, and tells when the connection is made and lost, and how many updates a slow reader missed. The current streams do not change. ([#19](https://github.com/gabriellramos/rust-asterisk-manager/issues/19))
-   `ResilientBuilder::connect_with_messages`, to receive messages and send actions in the same connection, for example to query the state again after a reconnection. `Update::GaveUp` tells when the limit of attempts of the `Backoff` is reached. The example `event_collector` shows a complete application, with an ID for each event to ignore duplicates. ([#60](https://github.com/gabriellramos/rust-asterisk-manager/issues/60))
-   `EventFilter`, to choose which events the server sends, with `Manager::with_event_filter` and `ResilientBuilder::event_filter`. It is set again in every connection, before any event arrives. `ManagerOptions::events` never had an effect, and the documentation now says it. ([#57](https://github.com/gabriellramos/rust-asterisk-manager/issues/57))

### Changed

-   The oldest supported Rust version is 1.75, declared in the package and checked in CI. The documentation said 1.70, which did not work with the current dependencies. ([#27](https://github.com/gabriellramos/rust-asterisk-manager/issues/27))
-   The `Debug` output of `ManagerOptions`, `ResilientOptions` and `AmiAction::Login` does not show the password.

### Fixed

-   After a refused login, `is_authenticated` was still `true` if the manager was connected before.
-   The watchdog could replace a connection that the application made while it was waiting for its next attempt.
-   An interval of zero stopped the heartbeat and the watchdog. It is now one second.

## [2.2.1] - 2026-12-27

### Fixed

-   An infinite stream could miss the loss of the connection, and then never reconnected. It happened when it was read too slowly, or when the connection was lost before the first read. The stream now has every event since the login, and `InternalConnectionLost` is always the last event of a connection: the ones that arrive after the heartbeat has declared it lost are dropped. ([#50](https://github.com/gabriellramos/rust-asterisk-manager/issues/50))
-   When the events of an infinite stream were read too slowly for its buffer, the stream also discarded the ones still in the buffer. Now only what does not fit is lost, with a warning in the log. ([#50](https://github.com/gabriellramos/rust-asterisk-manager/issues/50))

## [2.2.0] - 2026-12-26

### Added

-   `Manager::send` and `ActionRequest`. A request keeps the order of its headers and can repeat them, such as several `Variable` headers in `Originate` ([#11](https://github.com/gabriellramos/rust-asterisk-manager/issues/11)), and has its own timeout. The error, `SendError`, tells an action that was **not sent**, which is safe to try again, from one that was sent without a complete response, which **may have run**. ([#20](https://github.com/gabriellramos/rust-asterisk-manager/issues/20)) An action that the server refuses is also an error, with the full response, while `send_action` still returns it as `Ok`. ([#21](https://github.com/gabriellramos/rust-asterisk-manager/issues/21))
-   `Backoff`, with `infinite_events_stream_with_backoff` and `connect_resilient_with_backoff`, to wait longer after each failed reconnection, with a random part and an optional limit of attempts. The existing functions keep their fixed delays. ([#24](https://github.com/gabriellramos/rust-asterisk-manager/issues/24))

### Fixed

-   **Dropping a manager or an event stream did not close the connection**: the background tasks kept it open and logged in, along with the heartbeat and the watchdog, so applications that created managers or streams repeatedly accumulated connections. The connection now closes when the last `Manager` and the last stream from `all_events_stream` are dropped, or when the stream from `infinite_events_stream` is. Keep one of them for as long as you need the connection. ([#36](https://github.com/gabriellramos/rust-asterisk-manager/issues/36))
-   An action that times out while it waits to be written, for example on a frozen connection, is no longer sent later.
-   Actions that timed out stayed in memory until a response arrived, and could take an event with the same `ActionID`, such as `OriginateResponse`, as their response.

## [2.1.4] - 2026-12-25

### Security

-   **AMI action injection**: line breaks in an action's fields were sent as they were. An application that passes untrusted input to any field let its sender add headers or whole actions, with the privileges of the AMI user. `send_action` and `connect_and_login` now return `AmiError::SerializeError`, without sending anything, when a value contains `\r` or `\n`, or when a header name is empty or contains `:` or a line break. Retrying such an action never succeeds, so treat this error as permanent.

### Fixed

-   **The watchdog never reconnected**: a manager from `connect_resilient`, or with `start_heartbeat` and `start_watchdog`, stayed disconnected for good after losing the connection, because the heartbeat stopped the watchdog when it noticed the loss. The heartbeat now keeps running, and streams from `all_events_stream` keep working after the reconnection. `infinite_events_stream` was not affected. If your application also reconnects such a manager on `InternalConnectionLost`, remove one of the two mechanisms.
-   **A lost connection still looked connected**: `is_authenticated` stayed `true`, and `send_action` waited for its timeout. `is_authenticated` is now `false` as soon as the loss is noticed, and `send_action` returns `AmiError::NotConnected` until the reconnection.
-   `InternalConnectionLost` is sent once per lost connection, and not for connections that never logged in.
-   A connection closed during the login returns `AmiError::ConnectionClosed` at once, instead of a timeout after 10 seconds.
-   **Events with a repeated header were lost** (regression in 2.1.3): `Newchannel`, `Hangup` and `PeerStatus` were dropped without a log, and other events arrived without the repeated field. This happened, for example, with two or more variables in `channelvars` (`manager.conf`). The field holds the last value again, as before 2.1.3. ([#16](https://github.com/gabriellramos/rust-asterisk-manager/issues/16))
-   **Incomplete event lists were returned as complete**: when the event buffer overflows while `send_action` collects a list such as `CoreShowChannels`, it now returns `AmiError::EventStreamLagged` instead of `Ok` with the events it had. If this happens often, use a larger buffer (`Manager::new_with_buffer`). ([#17](https://github.com/gabriellramos/rust-asterisk-manager/issues/17))

### Changed

-   Messages that cannot be delivered are logged as warnings, with the event type, header names and reason, but no values. ([#18](https://github.com/gabriellramos/rust-asterisk-manager/issues/18))
-   Declared the license as `MIT` in the package metadata, so crates.io and license checkers recognize it. The license itself did not change.

### Removed

-   Unused `chrono` dependency.

## [2.1.3] - 2026-10-05

### Fixed

-   **Connection crash on invalid UTF-8 in AMI events**: The reader used `BufReader::read_line` on a `String`, which fails with `InvalidData` whenever Asterisk emits a non-UTF-8 byte in an event field (e.g. a corrupted `Application` value during an `h`-exten). That failure was treated as a fatal I/O error, tearing down the connection and dropping the rest of the block — including the `Hangup` event that closes the call. Lines are now read as raw bytes (`read_until(b'\n')`) and decoded lossily, so a single corrupt line no longer kills the stream; real socket I/O errors remain fatal.
-   **Duplicate AMI keys silently overwritten**: The protocol parser kept only the last value when an event/response repeated a key (e.g. multiple `Output:` lines from a `Command` action like `dialplan show`), discarding every prior line. Repeated keys are now accumulated into a JSON array instead of being overwritten.
-   Boxed the `AmiError` returned by the Actix Web example's reconnect helper to satisfy Clippy's `result_large_err` lint.

### Added

-   `command_output: Option<Vec<String>>` field on `AmiResponse`, populated from all accumulated `Output` lines of a `Command` response (`fields["Output"]` is kept as the last-value `String` for backwards compatibility).

### Changed

-   Clearer diagnostics when a connection is lost during read: the `InternalConnectionLost` event and accompanying log now distinguish an EOF (server closed the connection) from an actual I/O error, and include the underlying error detail.

## [2.1.2] - 2026-07-22

### Fixed

-   **Orphaned ActionID events silently dropped**: The dispatcher now correctly routes async AMI events (e.g. `OriginateResponse`) that carry an `ActionID` no longer present in `pending_responses`. Previously, when an `Originate` with `async: true` returned `Response: Success` synchronously and was removed from the pending map, the subsequent `Event: OriginateResponse` (which also carries `ActionID` + `Response`) would hit the `Response` branch, fail to find the ActionID, and be silently discarded. The dispatch logic now checks for an `Event` field on orphaned ActionID messages and broadcasts them to `all_events_stream()`. This fix applies to any async AMI event that arrives after its synchronous response has already been consumed.

---

## [2.1.1] - 2025-11-18

### Fixed

-   Fixed serialization of `AmiEvent::UnknownEvent` to the proper AMI shape, preserving the `Event` field and flattening all additional fields. Ensures stable JSON roundtrip. If your code relied on the previous (incorrect) representation, adjust your deserialization.

### Added

-   Traceability: per-`Manager` `instance_id` with standardized logs on creation, heartbeat, and watchdog.
-   Examples:
    -   `examples/watchdog_resilient_logging.rs`: minimal watchdog with logs.
    -   `examples/multiple_managers_logging.rs`: multiple Managers with `instance_id` in logs.
    -   `examples/roundtrip_demo.rs`: demonstrates corrected `UnknownEvent` roundtrip.
    -   `examples/INSTANCE_ID.md`: `instance_id` documentation.

### Changed

-   Standardized log messages using `{}` interpolation; improved message consistency.
-   Improved `serialize_ami_action` string interpolation.

---

## [2.1.0] - 2025-09-06

This release introduces a comprehensive resilient connection module for production-ready, high-availability applications. The new resilient module provides automatic reconnection, heartbeat monitoring, and fault-tolerant event streaming while maintaining full backward compatibility with existing APIs.

### Added

- **Resilient Connection Module**: Comprehensive solution for production-ready AMI connections with robust features:
    - `ResilientOptions` struct offering extensive configuration options:
        - `max_retries`: Configurable maximum retry attempts (default: 3)
        - `heartbeat_interval`: Configurable heartbeat interval in seconds (default: 30)
        - `watchdog_interval`: Configurable watchdog check interval (default: 1 second)
        - `buffer_size`: Configurable event broadcaster buffer size (default: 2048)
    - `connect_resilient()` function for creating resilient Manager instances
    - `infinite_events_stream()` for fault-tolerant, never-ending event streaming
    - **Heartbeat Monitoring**:
        - `start_heartbeat_with_interval()` method for custom heartbeat intervals
        - Backward-compatible `start_heartbeat()` method (uses 30-second default)
        - Watchdog monitoring for automatic reconnection on heartbeat failures
    - **Watchdog Functionality**: Monitors authentication status and triggers reconnection when needed
    - **Configurable Buffer Sizes**: Optimized memory usage for high-throughput applications via `Manager::new_with_buffer(size)`

- **Production-Ready Features**:
    - Fixed 5-second retry delays for predictable reconnection behavior
    - Comprehensive logging with timestamps and attempt tracking:
        - Production-appropriate log levels (DEBUG for periodic events, INFO/WARN for significant events)
        - Sleep duration verification to identify timing discrepancies
        - Stream lifecycle tracking with unique instance identifiers
    - Stream instance identification for debugging multi-instance scenarios
    - Global cumulative attempt counter that persists across stream recreations
    - Optional metrics collection with `ResilientMetrics` struct

- **New API Functions**:
    - `connect_resilient()` function for creating Manager instances with resilient features enabled
    - `infinite_events_stream()` for fault-tolerant, never-ending event streaming
    - `ResilientOptions` configuration struct for fine-tuning resilient behavior (heartbeat intervals, buffer sizes, etc.)

### Changed

-   **ResilientOptions additions**: The `ResilientOptions` struct now exposes additional configuration knobs:
    - `heartbeat_interval` (u64, seconds) — controls how often a heartbeat `Ping` is sent when `enable_heartbeat` is true (default: 30).
    - `max_retries` (u32) — number of immediate reconnection attempts before adding 5-second delays in cycles (default: 3).
    - `metrics` (Option<ResilientMetrics>) — optional metrics collection for monitoring reconnection behavior (default: None).

-   **Improved reconnection logging**: Enhanced visibility into reconnection attempts with detailed logs including:
    - Cumulative attempt counters and fixed 5-second delays
    - Sleep duration tracking to identify timing issues
    - Production-friendly log levels (periodic attempts use DEBUG, failures/successes use INFO/WARN)
    - Timestamps for predicted retry times

-   **Fixed delay implementation**: Uses fixed 5-second delays for predictable reconnection behavior and simplified troubleshooting.

Upgrade note: If your code constructs `ResilientOptions` manually, add the `max_retries` and `metrics` fields or switch to `ResilientOptions::default()` and adjust fields as needed. The default values preserve the previous behavior (30s heartbeat, 3 retries, no metrics).

-   **Production-Ready Examples**:
    -   **Resilient Actix Web Example** (`examples/actix_web_resilient_example.rs`): Demonstrates resilient connections in a real-world web application scenario with automatic reconnection
    -   **Examples Documentation** (`examples/README.md`): Comprehensive comparison between traditional and resilient approaches

-   **Enhanced Documentation**: Updated README.md with detailed resilient features documentation, usage examples, and feature comparisons

### Fixed

-   Fixed compilation error in `examples/actix_web_example.rs` by removing incorrect `crate::` prefix

### Enhanced

-   **Testing**: Added 20 comprehensive unit tests covering all resilient functionality
-   **Backward Compatibility**: All existing APIs remain unchanged and fully functional

---

## [2.0.0] - 2025-06-20

This release introduces a complete architectural overhaul for robust concurrency and adds intelligent features for handling complex AMI actions. It includes breaking changes to the connection API and response structures.

### Added

-   **Intelligent List Collection**: The `send_action` method now automatically detects actions that return lists of events (e.g., `PJSIPShowEndpoints`). It transparently collects all related events and bundles them into a single, aggregated `AmiResponse` in a new `CollectedEvents` field.
-   **Optional API Documentation**: Added support for `utoipa` via a `docs` feature flag. When enabled, all public response and event types implement `ToSchema`, allowing consuming applications to easily generate OpenAPI/Swagger documentation.

### Changed

-   **BREAKING: Connection API**: The `Manager::new()` constructor no longer accepts `ManagerOptions`. The connection is now established via a new method `manager.connect_and_login(options)`, which requires a mutable `Manager` handle. This makes the connection lifecycle more explicit and robust.
-   **BREAKING: `AmiResponse` Structure**: The `fields` field in `AmiResponse` was changed from `HashMap<String, String>` to `HashMap<String, serde_json::Value>` to support embedding the complex list of collected events from list-based actions.

### Fixed

-   **Concurrency Deadlock**: Re-architected the internal I/O handling to use dedicated, non-blocking tasks (Reader, Writer, Dispatcher). This resolves fundamental deadlock and timeout issues that occurred in high-concurrency environments (like web servers with multiple workers), ensuring actions are processed quickly and reliably.

---

## [1.0.0] - 2025-06-12

This release marks a complete architectural overhaul of the library, moving from a callback-based design to a modern, stream-based, and strongly-typed API. It introduces significant breaking changes from the `0.1.x` series.

### Changed

-   **BREAKING: Architectural Redesign**: The library was rebuilt around an actor-like model. The `Manager` is now a lightweight, cloneable handle to an internal, thread-safe client that runs its own I/O task in the background.
-   **BREAKING: Event Handling**: The callback-based system (`.on_event()`, `.on_all_events()`, etc.) has been entirely replaced by a stream-based API. Event consumption is now done via `manager.all_events_stream()`, which returns a `tokio_stream::Stream`.
-   **BREAKING: Strongly-Typed Messages**: Replaced generic `serde_json::Value` for all messages with strongly-typed `AmiAction`, `AmiEvent`, and `AmiResponse` enums and structs. This improves type safety, reduces runtime errors, and provides better editor autocompletion.
-   **BREAKING: API Simplification**: The `ManagerBuilder` has been removed. The library now has a single entry point: `Manager::new(options)`.
-   **BREAKING: Action Submission**: The `send_action` method is now fully async and returns a `Future<Result<AmiResponse, AmiError>>`. It waits for the corresponding response from Asterisk instead of being a "fire-and-forget" method.
-   **BREAKING: Internal I/O Loop**: The user no longer needs to call `read_data_with_retries()`. The I/O loop is now an internal implementation detail and runs automatically in a background task after a successful `connect_and_login()`.
-   **BREAKING: Error Handling**: Replaced `Result<..., String>` with a comprehensive `AmiError` enum for structured error handling.

### Added

-   **Request/Response Correlation**: Built-in, automatic `ActionID` generation and correlation for all actions sent.
-   **Concurrent Event Consumption**: The new event stream system uses `tokio::sync::broadcast`, allowing multiple parts of an application to listen to events concurrently from a single AMI connection.
-   **New Example Applications**:
    -   A new "Getting Started" example demonstrating the stream-based API.
    -   A robust `actix_web_example.rs` showcasing a resilient web service with a self-healing event collection task and reconnection logic.

### Removed

-   Removed `ManagerBuilder`.
-   Removed all callback registration methods: `on_event`, `on_all_events`, `on_all_raw_events`, `on_all_response_events`.
-   Removed public I/O methods: `read_data`, `read_data_with_retries`.
-   Removed `Participant` management from the core library, allowing users to implement their own state management based on the event stream.

---

## [0.1.1] - 2025-01-22

Initial version of the library with a callback-based API.

### Added

-   `ManagerBuilder` for constructing a `Manager` instance with event callbacks.
-   Callback registration for specific, all, raw, and response events.
-   Internal reconnection logic with `connect_with_retries` and `read_data_with_retries`.
-   Basic participant management.
-   Used `serde_json::Value` for generic handling of actions and events.