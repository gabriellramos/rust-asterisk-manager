//! # Asterisk Manager Library
//!
//! A modern, strongly-typed, stream-based library for integration with the Asterisk Manager Interface (AMI).
//!
//! - **Typed AMI messages**: Actions, Events, and Responses as Rust enums/structs.
//! - **Stream-based API**: Consume events via `tokio_stream`.
//! - **Asynchronous operations**: Fully based on Tokio.
//! - **Resilient connections**: Heartbeat and automatic reconnection.
//!
//! ## Which One to Use
//!
//! | To | Use |
//! |---|---|
//! | Receive events and send actions in a service | [`ResilientBuilder::connect_with_messages`](resilient::ResilientBuilder::connect_with_messages) |
//! | Only receive events, reconnecting | [`ResilientBuilder::messages_stream`](resilient::ResilientBuilder::messages_stream) |
//! | Only send actions, reconnecting | [`ResilientBuilder::connect`](resilient::ResilientBuilder::connect) |
//! | Control the connection yourself | [`Manager`] |
//! | Send a common action | [`Manager::send`] with a type of [`actions`] |
//! | Send any other action | [`Manager::send`] with an [`ActionRequest`] |
//! | Read events of queues, calls, bridges and transfers | [`events::Event`], from an [`AmiMessage`] |
//! | Read any event, with every header | [`AmiMessage`], from a stream of [`Update`] |
//! | Know the queues, the channels, the phones and the trunks at any time | [`live::Live`] |
//! | Follow each call through menus, queues, trunks and transfers | [`live::Live::calls`] |
//! | Choose the events that the server sends | [`EventFilter`] |
//!
//! [`Manager::send_action`], [`AmiAction`] and [`AmiEvent`] came first and keep working.
//! For new code, prefer the ones above.
//!
//! ## Usage Example
//!
//! ```rust,no_run
//! use asterisk_manager::{Manager, ManagerOptions, AmiAction};
//! use tokio_stream::StreamExt;
//!
//! #[tokio::main]
//! async fn main() {
//!     let options = ManagerOptions {
//!         port: 5038,
//!         host: "127.0.0.1".to_string(),
//!         username: "admin".to_string(),
//!         password: "password".to_string(),
//!         events: true,
//!     };
//!     let mut manager = Manager::new();
//!     manager.connect_and_login(options).await.unwrap();
//!
//!     let mut events = manager.all_events_stream().await;
//!     tokio::spawn(async move {
//!         while let Some(Ok(ev)) = events.next().await {
//!             println!("Event: {:?}", ev);
//!         }
//!     });
//!
//!     let resp = manager.send_action(AmiAction::Ping { action_id: None }).await.unwrap();
//!     println!("Ping response: {:?}", resp);
//!     manager.disconnect().await.unwrap();
//! }
//! ```
//!
//! ## Resilient Connections
//!
//! ```rust,no_run
//! use asterisk_manager::resilient::{Backoff, ResilientBuilder, ResilientOptions};
//! use asterisk_manager::Update;
//! use tokio_stream::StreamExt;
//!
//! # async fn example() -> Result<(), asterisk_manager::AmiError> {
//! let options = ResilientOptions::default(); // Set `manager_options`
//! let builder = ResilientBuilder::new(options).backoff(Backoff::default());
//! let (manager, mut updates) = builder.connect_with_messages().await?;
//! while let Some(update) = updates.next().await {
//!     if let Update::Message(message) = update {
//!         println!("{} on {:?}", message.name(), message.get("Channel"));
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! ## Features
//!
//! - Login/logout, sending actions, and receiving AMI events.
//! - TLS, with the `tls` feature.
//! - Schemas of `utoipa` for the types that applications return as JSON, with the `docs` feature.
//! - Detailed error handling via the `AmiError` enum.
//! - Configurable buffer sizes for high-throughput applications.
//! - Heartbeat monitoring with configurable interval and automatic disconnection on failure.
//! - Watchdog for automatic reconnection with configurable check interval when not authenticated.
//! - Infinite event streams that handle lag and reconnection automatically.
//!
//! ## Requirements
//!
//! - Rust 1.75+
//! - Tokio (asynchronous runtime)
//!
//! ## License
//!
//! MIT

#![allow(clippy::result_large_err)]

/// Compiles the complete examples of the README.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

pub mod actions;
mod backoff;
mod connection;
pub mod events;
mod filter;
#[cfg(fuzzing)]
#[doc(hidden)]
pub mod fuzzing;
mod heartbeat;
pub mod live;
mod manager;
mod message;
mod request;
pub mod resilient;
mod stream;
mod tenant;
#[cfg(test)]
mod tests;
#[cfg(feature = "tls")]
mod tls;
mod types;
mod watchdog;

pub use filter::EventFilter;
pub use manager::Manager;
pub use message::{AmiMessage, Update};
pub use request::{ActionRequest, SendError};
pub use tenant::Tenant;
#[cfg(feature = "tls")]
pub use tls::TlsOptions;
pub use types::{
    AmiAction, AmiError, AmiEvent, AmiResponse, HangupEventData, ManagerOptions,
    NewchannelEventData, PeerStatusEventData,
};

/// The target of the log, except in `resilient`. Applications choose what to log by it,
/// so it does not depend on the file. A test checks that every call has it.
const LOG_TARGET: &str = "asterisk_manager";
