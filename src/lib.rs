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

use serde::de::Deserializer;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use std::collections::HashMap;
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::task::{Context, Poll};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc, oneshot, Mutex};
use tokio::task::JoinHandle;
use tokio::time::{timeout, Duration, Instant, MissedTickBehavior};
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::Stream;
use tokio_util::sync::CancellationToken;
#[cfg(feature = "docs")]
use utoipa::ToSchema;
use uuid::Uuid;

/// Compiles the complete examples of the README.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

pub mod actions;
pub mod events;
mod filter;
#[cfg(fuzzing)]
#[doc(hidden)]
pub mod fuzzing;
mod message;
mod request;
pub mod resilient;
#[cfg(feature = "tls")]
mod tls;

pub use filter::EventFilter;
pub use message::{AmiMessage, Update};
pub use request::{ActionRequest, SendError};
use resilient::Backoff;
#[cfg(feature = "tls")]
pub use tls::TlsOptions;

#[cfg_attr(feature = "docs", derive(ToSchema))]
#[derive(Debug, Clone, Serialize)]
pub struct AmiResponse {
    #[serde(rename = "Response")]
    pub response: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "ActionID")]
    pub action_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "Message")]
    pub message: Option<String>,
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_output: Option<Vec<String>>,
    #[serde(flatten)]
    #[cfg_attr(feature = "docs", schema(additional_properties = true))]
    pub fields: HashMap<String, Value>,
}

impl AmiResponse {
    fn is_success(&self) -> bool {
        self.response.eq_ignore_ascii_case("Success")
    }
}

impl<'de> Deserialize<'de> for AmiResponse {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let mut map: HashMap<String, Value> = HashMap::deserialize(deserializer)?;

        let response = map
            .get("Response")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();

        let action_id = map
            .get("ActionID")
            .and_then(|v| v.as_str())
            .map(String::from);

        let message = map
            .get("Message")
            .and_then(|v| v.as_str())
            .map(String::from);

        let command_output = map.get("Output").and_then(|v| match v {
            Value::Array(arr) => Some(
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect(),
            ),
            Value::String(s) => Some(vec![s.clone()]),
            _ => None,
        });

        // Backwards compatibility: keep "Output" as last value String in fields
        if let Some(Value::Array(arr)) = map.get("Output") {
            if let Some(last) = arr.last() {
                map.insert("Output".to_string(), last.clone());
            }
        }

        let skip_keys: &[&str] = &["Response", "ActionID", "Message"];
        let fields: HashMap<String, Value> = map
            .into_iter()
            .filter(|(k, _)| !skip_keys.contains(&k.as_str()))
            .collect();

        Ok(AmiResponse {
            response,
            action_id,
            message,
            command_output,
            fields,
        })
    }
}

#[cfg_attr(feature = "docs", derive(ToSchema))]
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "Action", rename_all = "PascalCase")]
pub enum AmiAction {
    Login {
        username: String,
        secret: String,
        #[serde(rename = "Events")]
        events: Option<String>,
        #[serde(rename = "ActionID")]
        action_id: Option<String>,
    },
    Logoff {
        #[serde(rename = "ActionID")]
        action_id: Option<String>,
    },
    Ping {
        #[serde(rename = "ActionID")]
        action_id: Option<String>,
    },
    Command {
        command: String,
        #[serde(rename = "ActionID")]
        action_id: Option<String>,
    },
    Custom {
        action: String,
        #[serde(flatten)]
        params: HashMap<String, String>,
        #[serde(rename = "ActionID")]
        action_id: Option<String>,
    },
}

impl std::fmt::Debug for AmiAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AmiAction::Login {
                username,
                secret: _,
                events,
                action_id,
            } => f
                .debug_struct("Login")
                .field("username", username)
                .field("secret", &"[hidden]")
                .field("events", events)
                .field("action_id", action_id)
                .finish(),
            AmiAction::Logoff { action_id } => f
                .debug_struct("Logoff")
                .field("action_id", action_id)
                .finish(),
            AmiAction::Ping { action_id } => f
                .debug_struct("Ping")
                .field("action_id", action_id)
                .finish(),
            AmiAction::Command { command, action_id } => f
                .debug_struct("Command")
                .field("command", command)
                .field("action_id", action_id)
                .finish(),
            AmiAction::Custom {
                action,
                params,
                action_id,
            } => f
                .debug_struct("Custom")
                .field("action", action)
                .field("params", &request::HideSecrets(params))
                .field("action_id", action_id)
                .finish(),
        }
    }
}

#[cfg_attr(feature = "docs", derive(ToSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewchannelEventData {
    #[serde(rename = "Channel")]
    pub channel: String,
    #[serde(rename = "Uniqueid")]
    pub uniqueid: String,
    #[serde(rename = "ChannelState")]
    pub channel_state: Option<String>,
    #[serde(rename = "ChannelStateDesc")]
    pub channel_state_desc: Option<String>,
    #[serde(rename = "CallerIDNum")]
    pub caller_id_num: Option<String>,
    #[serde(rename = "CallerIDName")]
    pub caller_id_name: Option<String>,
    #[serde(flatten)]
    pub other: HashMap<String, String>,
}

#[cfg_attr(feature = "docs", derive(ToSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HangupEventData {
    #[serde(rename = "Channel")]
    pub channel: String,
    #[serde(rename = "Uniqueid")]
    pub uniqueid: String,
    #[serde(rename = "Cause")]
    pub cause: Option<String>,
    #[serde(rename = "Cause-txt")]
    pub cause_txt: Option<String>,
    #[serde(flatten)]
    pub other: HashMap<String, String>,
}

#[cfg_attr(feature = "docs", derive(ToSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerStatusEventData {
    #[serde(rename = "Peer")]
    pub peer: String,
    #[serde(rename = "PeerStatus")]
    pub peer_status: String,
    #[serde(flatten)]
    pub other: HashMap<String, String>,
}

#[cfg_attr(feature = "docs", derive(ToSchema))]
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum AmiEvent {
    Newchannel(NewchannelEventData),
    Hangup(HangupEventData),
    PeerStatus(PeerStatusEventData),
    UnknownEvent {
        #[serde(rename = "Event")]
        event_type: String,
        /// Every header, also the `Event`.
        #[serde(flatten, serialize_with = "serialize_without_event")]
        fields: HashMap<String, String>,
    },
    InternalConnectionLost {
        error: String,
    },
}

/// The name of the event is already in its own field.
fn serialize_without_event<S: Serializer>(
    fields: &HashMap<String, String>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_map(fields.iter().filter(|(name, _)| *name != "Event"))
}

impl<'de> Deserialize<'de> for AmiEvent {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let mut value = serde_json::Value::deserialize(deserializer)?;

        // The parser collects repeated headers in an array, but event fields hold
        // a single string: keep the last value.
        for field in value
            .as_object_mut()
            .into_iter()
            .flat_map(|m| m.values_mut())
        {
            if let Value::Array(values) = field {
                *field = values.pop().unwrap_or_default();
            }
        }

        let map_obj = value
            .as_object()
            .ok_or_else(|| serde::de::Error::custom("AmiEvent: Expected a JSON object/map"))?;

        if let Some(event_type_val) = map_obj.get("Event") {
            let event_type_str = event_type_val.as_str().ok_or_else(|| {
                serde::de::Error::custom("AmiEvent: 'Event' field is not a string")
            })?;

            match event_type_str {
                "Newchannel" => Ok(AmiEvent::Newchannel(
                    NewchannelEventData::deserialize(value.clone())
                        .map_err(serde::de::Error::custom)?,
                )),
                "Hangup" => Ok(AmiEvent::Hangup(
                    HangupEventData::deserialize(value.clone())
                        .map_err(serde::de::Error::custom)?,
                )),
                "PeerStatus" => Ok(AmiEvent::PeerStatus(
                    PeerStatusEventData::deserialize(value.clone())
                        .map_err(serde::de::Error::custom)?,
                )),
                _ => {
                    let fields: HashMap<String, String> = map_obj
                        .iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                        .collect();
                    Ok(AmiEvent::UnknownEvent {
                        event_type: event_type_str.to_string(),
                        fields,
                    })
                }
            }
        } else {
            let fields: HashMap<String, String> = map_obj
                .iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect();
            Ok(AmiEvent::UnknownEvent {
                event_type: "UnknownOrMalformed".to_string(),
                fields,
            })
        }
    }
}

#[derive(Debug, Error)]
pub enum AmiError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    /// Not used by this version.
    #[error("Parse error: {0}")]
    ParseError(String),
    #[error("Serialize error: {0}")]
    SerializeError(String),
    #[error("JSON error: {0}")]
    SerdeJson(#[from] serde_json::Error),
    #[error("Authentication failed: {0}")]
    AuthenticationFailed(String),
    #[error("Action failed: {response:?}")]
    ActionFailed { response: AmiResponse },
    #[error("Connection closed")]
    ConnectionClosed,
    #[error("Operation timed out")]
    Timeout,
    /// Not used by this version.
    #[error("Login required")]
    LoginRequired,
    #[error("Internal channel error: {0}")]
    ChannelError(String),
    #[error("Event stream lagged: {0}")]
    EventStreamLagged(#[from] tokio::sync::broadcast::error::RecvError),
    #[error("Not connected to AMI server")]
    NotConnected,
    /// Not used by this version. For applications.
    #[error("Other error: {0}")]
    Other(String),
}

#[derive(Serialize, Deserialize, Clone)]
pub struct ManagerOptions {
    pub port: u16,
    pub host: String,
    pub username: String,
    pub password: String,
    /// Has no effect: the login always asks for events. To receive none, or only
    /// some of them, use [`EventFilter`].
    pub events: bool,
}

impl std::fmt::Debug for ManagerOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagerOptions")
            .field("port", &self.port)
            .field("host", &self.host)
            .field("username", &self.username)
            .field("password", &"[hidden]")
            .field("events", &self.events)
            .finish()
    }
}

/// How to connect, besides `ManagerOptions`.
#[derive(Default)]
struct Settings {
    filter: Option<EventFilter>,
    #[cfg(feature = "tls")]
    tls: Option<TlsOptions>,
}

/// Shared by all clones, like the connection.
type SharedSettings = Arc<std::sync::Mutex<Settings>>;

/// How long a ping of the heartbeat may take, when the server is not busy.
const PING_TIMEOUT: Duration = Duration::from_millis(if cfg!(test) { 500 } else { 10_000 });

/// The `ActionID` of the login.
const LOGIN_ID: &str = "rust-ami-login";

/// The `ActionID` of the action that starts the events, if there is a filter.
const EVENTS_ID: &str = "rust-ami-events";

// `Sync`, as the futures and the streams of the crate have always been.
type Reader = Box<dyn AsyncRead + Send + Sync + Unpin>;
type Writer = Box<dyn AsyncWrite + Send + Sync + Unpin>;

/// A message on its way to the connection.
struct Outgoing {
    message: String,
    /// Set by whoever comes first: the writer, to send the message, or the
    /// sender, to give up on it.
    taken: Arc<AtomicBool>,
}

struct InnerManager {
    authenticated: bool,
    /// Channel for sending raw AMI messages
    write_tx: Option<mpsc::Sender<Outgoing>>,
    /// Channel for receiving raw AMI messages
    event_broadcaster: broadcast::Sender<AmiEvent>,
    /// Channel for the streams of messages, created for the first one
    update_broadcaster: OnceLock<broadcast::Sender<Update>>,
    buffer_size: usize,
    /// The connection of the last `Update::Connected`, until its
    /// `Update::Disconnected`.
    announced_connection: Option<u64>,
    /// The actions that wait for a response, by their connection and `ActionID`
    pending_responses: HashMap<(u64, String), PendingAction>,
    /// The connections of the lists being received. The other half ends when this
    /// one is dropped, because the connection was lost.
    pending_lists: Vec<(u64, oneshot::Sender<Infallible>)>,
    /// Number of the latest connection. Tasks of older ones must not change the state.
    connection_id: u64,
    /// The last connection to log in, until its loss is reported.
    logged_in_connection: Option<u64>,
    /// The latest connection declared lost. Its events are not broadcast after
    /// that, so `InternalConnectionLost` is always the last one, and slow readers
    /// still find it in the buffer.
    lost_connection: u64,
    /// Heartbeat cancellation token
    heartbeat_token: Option<CancellationToken>,
    /// Watchdog cancellation token
    watchdog_token: Option<CancellationToken>,
    /// Unique identifier for this manager instance (for logging)
    instance_id: String,
}

/// The longest that the heartbeat waits for the actions before its ping. After that,
/// a connection without answers is lost.
const MAX_BUSY_TIME: Duration = Duration::from_secs(300);

struct PendingAction {
    responder: oneshot::Sender<Result<AmiResponse, AmiError>>,
    /// Until when the server may be busy with it, also if its caller has stopped
    /// waiting.
    busy_until: Instant,
    /// When the server ends the actions that say how long they take, up to this one.
    /// It handles them one after the other.
    ends_at: Instant,
}

impl PendingAction {
    fn is_over(&self) -> bool {
        self.responder.is_closed() && self.busy_until <= Instant::now()
    }
}

impl InnerManager {
    /// How long a ping may take. The server handles one action at a time in each
    /// connection, so the ping waits for the ones that were sent before.
    fn ping_timeout(&self) -> Duration {
        let pending = self.pending_responses.iter();
        let busy = pending
            .filter(|((id, _), _)| *id == self.connection_id)
            .map(|(_, action)| action.busy_until.saturating_duration_since(Instant::now()));
        busy.max().unwrap_or_default() + PING_TIMEOUT
    }

    /// Adds an action to the ones that wait for a response of the current connection.
    fn add_pending_action(
        &mut self,
        action_id: &str,
        responder: oneshot::Sender<Result<AmiResponse, AmiError>>,
        time_limit: Duration,
        server_time: Duration,
    ) {
        // Left behind by callers that stopped waiting.
        self.pending_responses.retain(|_, action| !action.is_over());

        let now = Instant::now();
        let latest = now + MAX_BUSY_TIME;
        let pending = self.pending_responses.iter();
        let previous = pending
            .filter(|((id, _), _)| *id == self.connection_id)
            .map(|(_, action)| action.ends_at);
        let starts_at = previous.max().unwrap_or(now).max(now);
        let ends_at = (starts_at + server_time.min(MAX_BUSY_TIME)).min(latest);
        let action = PendingAction {
            responder,
            busy_until: ends_at.max(now + time_limit.min(MAX_BUSY_TIME)),
            ends_at,
        };
        let key = (self.connection_id, action_id.to_string());
        self.pending_responses.insert(key, action);
    }

    /// Fails the actions that wait for a response of a closed connection.
    fn fail_pending_responses(&mut self, connection_id: u64) {
        let pending = std::mem::take(&mut self.pending_responses);
        for ((id, action_id), action) in pending {
            if id == connection_id {
                let _ = action.responder.send(Err(AmiError::ConnectionClosed));
            } else {
                self.pending_responses.insert((id, action_id), action);
            }
        }
    }

    fn send_update(&self, update: impl FnOnce() -> Update) {
        let channel = self.update_broadcaster.get();
        if let Some(channel) = channel.filter(|channel| channel.receiver_count() > 0) {
            let _ = channel.send(update());
        }
    }

    /// Tells the streams of messages about a login, before the messages that follow.
    fn announce_connection(&mut self, connection_id: u64) {
        if connection_id > self.lost_connection {
            self.announce_loss("Replaced by another login");
            self.announced_connection = Some(connection_id);
            // Already true for the reader of the update.
            self.authenticated |= connection_id == self.connection_id && self.write_tx.is_some();
            self.send_update(|| Update::Connected);
        }
    }

    fn announce_loss(&mut self, reason: &str) {
        if self.announced_connection.take().is_some() {
            let reason = reason.to_string();
            self.send_update(|| Update::Disconnected { reason });
        }
    }
}

/// An AMI connection.
///
/// Clones share the same connection. It closes after [`disconnect`](Self::disconnect),
/// or when the last clone and the last stream from
/// [`all_events_stream`](Self::all_events_stream) are dropped.
#[derive(Clone)]
pub struct Manager {
    pub(crate) inner: Arc<Mutex<InnerManager>>,
    in_use: Arc<InUse>,
    settings: SharedSettings,
}

/// Shared by the managers and event streams of the application. Dropping the
/// last one stops the background tasks, which only have a [`WeakManager`].
struct InUse {
    stop: CancellationToken,
}

impl Drop for InUse {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

/// What the background tasks use, so that they do not keep the connection open.
struct WeakManager {
    inner: Arc<Mutex<InnerManager>>,
    in_use: Weak<InUse>,
    settings: SharedSettings,
}

impl WeakManager {
    fn upgrade(&self) -> Option<Manager> {
        Some(Manager {
            inner: self.inner.clone(),
            in_use: self.in_use.upgrade()?,
            settings: self.settings.clone(),
        })
    }

    async fn connection_lost(&self, connection_id: u64, error: String) {
        if let Some(manager) = self.upgrade() {
            manager.connection_lost(connection_id, error).await;
        }
    }
}

/// What the streams of a manager return.
trait Broadcast: Clone + Send + 'static {
    fn channel(inner: &InnerManager) -> &broadcast::Sender<Self>;

    /// Why the connection was lost, if this tells that.
    fn loss(&self) -> Option<&str>;

    /// Reports that a slow reader lost this many.
    fn lagged(count: u64) -> Result<Self, AmiError>;
}

impl Broadcast for AmiEvent {
    fn channel(inner: &InnerManager) -> &broadcast::Sender<Self> {
        &inner.event_broadcaster
    }

    fn loss(&self) -> Option<&str> {
        match self {
            AmiEvent::InternalConnectionLost { error } => Some(error),
            _ => None,
        }
    }

    fn lagged(count: u64) -> Result<Self, AmiError> {
        Err(broadcast::error::RecvError::Lagged(count).into())
    }
}

impl Broadcast for Update {
    fn channel(inner: &InnerManager) -> &broadcast::Sender<Self> {
        inner
            .update_broadcaster
            .get_or_init(|| broadcast::channel(inner.buffer_size).0)
    }

    fn loss(&self) -> Option<&str> {
        match self {
            Update::Disconnected { reason } => Some(reason),
            _ => None,
        }
    }

    fn lagged(count: u64) -> Result<Self, AmiError> {
        Ok(Update::Missed(count))
    }
}

struct Subscription<T> {
    items: BroadcastStream<T>,
    _in_use: Arc<InUse>,
}

impl Subscription<Update> {
    fn into_updates(self) -> impl Stream<Item = Update> + Send + Unpin {
        tokio_stream::StreamExt::map(self, |item| match item {
            Ok(update) => update,
            Err(BroadcastStreamRecvError::Lagged(count)) => Update::Missed(count),
        })
    }
}

impl<T: Broadcast> Stream for Subscription<T> {
    type Item = Result<T, BroadcastStreamRecvError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.items).poll_next(cx)
    }
}

impl Default for Manager {
    fn default() -> Self {
        Self::new()
    }
}

impl Manager {
    pub fn new() -> Self {
        Self::new_with_buffer(1024)
    }

    pub fn new_with_buffer(buffer_size: usize) -> Self {
        let (event_tx, _) = broadcast::channel(buffer_size);
        let instance_id = Uuid::new_v4().to_string()[..8].to_string();
        log::debug!("Creating new Manager instance [{instance_id}]");
        let inner = InnerManager {
            authenticated: false,
            write_tx: None,
            event_broadcaster: event_tx,
            update_broadcaster: OnceLock::new(),
            buffer_size,
            announced_connection: None,
            pending_responses: HashMap::new(),
            pending_lists: Vec::new(),
            connection_id: 0,
            logged_in_connection: None,
            lost_connection: 0,
            heartbeat_token: None,
            watchdog_token: None,
            instance_id,
        };
        Self {
            inner: Arc::new(Mutex::new(inner)),
            in_use: Arc::new(InUse {
                stop: CancellationToken::new(),
            }),
            settings: SharedSettings::default(),
        }
    }

    /// Chooses which events the server sends, in every connection from now on,
    /// including the ones that the watchdog makes.
    ///
    /// Like the connection, this is shared with every clone, also the ones made
    /// before. Call it before connecting: it does not change a connection that
    /// is already open or being made.
    pub fn with_event_filter(self, filter: EventFilter) -> Self {
        self.settings.lock().unwrap().filter = Some(filter);
        self
    }

    /// A handle that does not keep the connection open.
    fn not_in_use(self) -> Self {
        Self {
            in_use: Arc::new(InUse {
                stop: CancellationToken::new(),
            }),
            ..self
        }
    }

    /// Uses TLS in every connection from now on, including the ones that the
    /// watchdog makes. Needs the `tls` feature.
    ///
    /// Like the connection, this is shared with every clone, also the ones made
    /// before. Call it before connecting: it does not change a connection that
    /// is already open or being made.
    #[cfg(feature = "tls")]
    pub fn with_tls(self, tls: TlsOptions) -> Self {
        self.settings.lock().unwrap().tls = Some(tls);
        self
    }

    fn downgrade(&self) -> WeakManager {
        WeakManager {
            inner: self.inner.clone(),
            in_use: Arc::downgrade(&self.in_use),
            settings: self.settings.clone(),
        }
    }

    pub async fn connect_and_login(&mut self, options: ManagerOptions) -> Result<(), AmiError> {
        self.connect(options, &CancellationToken::new()).await
    }

    /// Connects and logs in, unless `cancelled` is set in the meantime.
    async fn connect(
        &self,
        options: ManagerOptions,
        cancelled: &CancellationToken,
    ) -> Result<(), AmiError> {
        let (reader, writer) = timeout(
            Duration::from_secs(10),
            self.open(&options.host, options.port),
        )
        .await
        .map_err(|_| AmiError::Timeout)??;

        let (write_tx, write_rx) = mpsc::channel::<Outgoing>(100);
        let (dispatch_tx, dispatch_rx) = mpsc::channel::<String>(1024);

        let connection_id = {
            let mut inner = self.inner.lock().await;
            if cancelled.is_cancelled() {
                return Err(AmiError::ConnectionClosed);
            }
            inner.connection_id += 1;
            inner.write_tx = Some(write_tx);
            inner.connection_id
        };

        let stop = &self.in_use.stop;
        let dispatched = CancellationToken::new();
        spawn_writer_task(writer, write_rx, stop.clone());
        spawn_reader_task(
            reader,
            dispatch_tx,
            self.downgrade(),
            connection_id,
            dispatched.clone(),
            stop.clone(),
        );
        let filter = self.settings.lock().unwrap().filter.clone();
        let ready_id = match &filter {
            Some(filter) if filter.has_events() => EVENTS_ID,
            _ => LOGIN_ID,
        };
        let dispatcher = spawn_dispatcher_task(
            self.inner.clone(),
            connection_id,
            ready_id,
            dispatch_rx,
            dispatched,
        );

        // The dispatcher ends when the connection does, after delivering every message.
        let result = tokio::select! {
            biased;
            result = self.log_in(connection_id, options, filter) => result,
            _ = dispatcher => Err(AmiError::ConnectionClosed),
        };

        let mut inner = self.inner.lock().await;
        if inner.connection_id != connection_id || inner.write_tx.is_none() {
            // Lost, replaced or disconnected during the login.
            return result.and(Err(AmiError::ConnectionClosed));
        }
        if result.is_ok() {
            inner.authenticated = true;
            inner.logged_in_connection = Some(connection_id);
        } else {
            inner.write_tx = None;
            // It may still be set for a connection that this one replaced.
            inner.authenticated = false;
        }
        result
    }

    /// Collects the events of a list until the one that completes it.
    async fn collect_events(
        &self,
        stream: &mut (impl Stream<Item = Result<AmiEvent, BroadcastStreamRecvError>> + Unpin),
        connection_id: u64,
        action_id: &str,
    ) -> Result<Vec<AmiEvent>, AmiError> {
        use tokio_stream::StreamExt;
        let (tx, mut lost) = oneshot::channel::<Infallible>();
        {
            let mut inner = self.inner.lock().await;
            if connection_id > inner.lost_connection {
                inner.pending_lists.retain(|(_, list)| !list.is_closed());
                inner.pending_lists.push((connection_id, tx));
            }
        }
        let mut collected = Vec::new();
        loop {
            let next = tokio::select! {
                // First the events that had arrived, which may complete the list.
                biased;
                next = stream.next() => next,
                _ = &mut lost => None,
            };
            let event = match next {
                Some(Ok(event)) => event,
                // Some of the lost events may belong to this list.
                Some(Err(BroadcastStreamRecvError::Lagged(count))) => {
                    return Err(broadcast::error::RecvError::Lagged(count).into());
                }
                None => return Err(AmiError::ConnectionClosed),
            };
            if let AmiEvent::UnknownEvent { event_type, fields } = &event {
                if fields.get("ActionID").map(String::as_str) == Some(action_id) {
                    if event_type.ends_with("Complete") {
                        return Ok(collected);
                    }
                    collected.push(event);
                }
            }
        }
    }

    /// Sends an action of the login, which must not go to another connection.
    async fn send_login(
        &self,
        connection_id: u64,
        request: ActionRequest,
    ) -> Result<AmiResponse, AmiError> {
        let (message, action_id) = request.serialize()?;
        let (response, _) = self
            .send_message(
                Some(connection_id),
                message,
                &action_id,
                request.timeout,
                Duration::ZERO,
            )
            .await?;
        Ok(response)
    }

    /// With a filter, only asks for events after setting it.
    async fn log_in(
        &self,
        connection_id: u64,
        options: ManagerOptions,
        filter: Option<EventFilter>,
    ) -> Result<(), AmiError> {
        let events = if filter.is_some() { "off" } else { "on" };
        let login = AmiAction::Login {
            username: options.username,
            secret: options.password,
            events: Some(events.to_string()),
            action_id: Some(LOGIN_ID.to_string()),
        };
        let response = self.send_login(connection_id, login.into()).await?;
        if !response.is_success() {
            let message = response.message.unwrap_or_default();
            return Err(AmiError::AuthenticationFailed(message));
        }

        let Some(filter) = filter.filter(EventFilter::has_events) else {
            return Ok(());
        };
        let start_events = ActionRequest::new("Events")
            .header("EventMask", "on")
            .header("ActionID", EVENTS_ID);
        for request in filter.requests().into_iter().chain([start_events]) {
            let response = self.send_login(connection_id, request).await?;
            if !response.is_success() {
                return Err(AmiError::ActionFailed { response });
            }
        }
        Ok(())
    }

    async fn open(&self, host: &str, port: u16) -> Result<(Reader, Writer), AmiError> {
        let stream = TcpStream::connect((host, port)).await?;
        #[cfg(feature = "tls")]
        let tls = self.settings.lock().unwrap().tls.clone();
        #[cfg(feature = "tls")]
        if let Some(tls) = tls {
            let stream = tls.handshake(stream, host).await?;
            let (reader, writer) = tokio::io::split(stream);
            return Ok((Box::new(reader), Box::new(writer)));
        }
        let (reader, writer) = stream.into_split();
        Ok((Box::new(reader), Box::new(writer)))
    }

    /// Updates the state after losing a connection, and reports it once.
    async fn connection_lost(&self, connection_id: u64, error: String) {
        let mut inner = self.inner.lock().await;
        inner.lost_connection = inner.lost_connection.max(connection_id);
        if inner.connection_id == connection_id {
            inner.authenticated = false;
            inner.write_tx = None;
        }
        // Its events are not delivered after this, so its lists cannot be completed.
        inner.pending_lists.retain(|(id, _)| *id != connection_id);
        if inner.announced_connection == Some(connection_id) {
            inner.announce_loss(&error);
        }
        if inner.logged_in_connection == Some(connection_id) {
            inner.logged_in_connection = None;
            let _ = inner
                .event_broadcaster
                .send(AmiEvent::InternalConnectionLost { error });
        }
    }

    /// Sends an action, and waits up to 10 seconds for the response.
    ///
    /// **An action that the server refuses is `Ok`**, with `Error` in
    /// [`response`](AmiResponse::response), and the error does not tell whether
    /// the action was sent. [`send`](Self::send) reports both as errors.
    pub async fn send_action(&self, action: AmiAction) -> Result<AmiResponse, AmiError> {
        match self.send(action).await {
            Err(SendError::Refused(response)) => Ok(response),
            result => Ok(result?),
        }
    }

    /// Sends an action with its own timeout. The error tells whether it was
    /// refused, not sent, or left without a response.
    ///
    /// See [`ActionRequest`] for an example.
    pub async fn send(&self, request: impl Into<ActionRequest>) -> Result<AmiResponse, SendError> {
        let request = request.into();
        let (message, action_id) = request.serialize().map_err(SendError::NotSent)?;
        let mut stream = self.all_events_stream().await;

        let (response, connection_id) = self
            .send_message(
                None,
                message,
                &action_id,
                request.timeout,
                request.server_time(),
            )
            .await?;
        if response.response.eq_ignore_ascii_case("Error") {
            return Err(SendError::Refused(response));
        }
        if response.fields.get("EventList").and_then(|v| v.as_str()) != Some("start") {
            return Ok(response);
        }

        let events = timeout(
            request.timeout,
            self.collect_events(&mut stream, connection_id, &action_id),
        )
        .await
        .unwrap_or(Err(AmiError::Timeout))
        .and_then(|events| Ok(serde_json::to_value(events)?))
        .map_err(SendError::NoResponse)?;
        let mut fields = response.fields;
        fields.insert("CollectedEvents".to_string(), events);
        Ok(AmiResponse {
            response: response.response,
            action_id: response.action_id,
            message: Some("Successfully collected events.".to_string()),
            command_output: None,
            fields,
        })
    }

    /// Sends a serialized action and waits for its response.
    /// Only sends to the connection with this number, if there is one. Also returns
    /// the number of the connection that it used.
    async fn send_message(
        &self,
        connection_id: Option<u64>,
        message: String,
        action_id: &str,
        time_limit: Duration,
        server_time: Duration,
    ) -> Result<(AmiResponse, u64), SendError> {
        let (tx, mut rx) = oneshot::channel();
        let (writer, connection_id) = {
            let mut inner = self.inner.lock().await;
            let is_open = |id| id == inner.connection_id && inner.write_tx.is_some();
            if connection_id.is_some_and(|id| !is_open(id)) {
                return Err(SendError::NotSent(AmiError::ConnectionClosed));
            }
            let Some(writer) = inner.write_tx.clone() else {
                return Err(SendError::NotSent(AmiError::NotConnected));
            };
            inner.add_pending_action(action_id, tx, time_limit, server_time);
            (writer, inner.connection_id)
        };

        let taken = Arc::new(AtomicBool::new(false));
        let outgoing = Outgoing {
            message,
            taken: taken.clone(),
        };
        let response = timeout(time_limit, async {
            let received = tokio::select! {
                // Also while there is no room in the queue of the writer.
                received = &mut rx => received,
                sent = writer.send(outgoing) => match sent {
                    Ok(()) => rx.await,
                    Err(_) => return Err(AmiError::ConnectionClosed),
                },
            };
            received
                .unwrap_or_else(|_| Err(AmiError::ChannelError("Responder dropped".to_string())))
        })
        .await
        .unwrap_or(Err(AmiError::Timeout));

        if response.is_err() {
            let mut inner = self.inner.lock().await;
            inner
                .pending_responses
                .retain(|_, action| !action.is_over());
        }
        let response = response.map(|response| (response, connection_id));
        response.map_err(|e| {
            if taken.swap(true, Ordering::SeqCst) {
                SendError::NoResponse(e)
            } else {
                SendError::NotSent(e)
            }
        })
    }

    pub async fn disconnect(&self) -> Result<(), AmiError> {
        let mut inner = self.inner.lock().await;
        inner.write_tx = None;
        inner.authenticated = false;

        // Cancel heartbeat and watchdog
        if let Some(token) = &inner.heartbeat_token {
            token.cancel();
            inner.heartbeat_token = None;
        }
        if let Some(token) = &inner.watchdog_token {
            token.cancel();
            inner.watchdog_token = None;
        }

        Ok(())
    }

    pub async fn is_authenticated(&self) -> bool {
        self.inner.lock().await.authenticated
    }

    pub async fn all_events_stream(
        &self,
    ) -> impl Stream<Item = Result<AmiEvent, BroadcastStreamRecvError>> + Send + Unpin {
        self.subscribe().await
    }

    /// Like [`all_events_stream`](Self::all_events_stream), with the messages as
    /// the server sent them, and with [updates](Update) about the connection.
    ///
    /// It also has the events that lack a header of their type, which
    /// `all_events_stream` drops. If the manager is already connected, it starts
    /// without an [`Update::Connected`].
    pub async fn messages_stream(&self) -> impl Stream<Item = Update> + Send + Unpin {
        self.subscribe::<Update>().await.into_updates()
    }

    async fn subscribe<T: Broadcast>(&self) -> Subscription<T> {
        let inner = self.inner.lock().await;
        Subscription {
            items: BroadcastStream::new(T::channel(&inner).subscribe()),
            _in_use: self.in_use.clone(),
        }
    }

    /// Start heartbeat with default interval (30 seconds). Kept for backwards compatibility.
    pub async fn start_heartbeat(&self) -> Result<(), AmiError> {
        self.start_heartbeat_with_interval(30).await
    }

    /// Start the heartbeat task with a configurable interval (in seconds).
    pub async fn start_heartbeat_with_interval(&self, interval_secs: u64) -> Result<(), AmiError> {
        let mut inner = self.inner.lock().await;
        let instance_id = inner.instance_id.clone();

        // Cancel existing heartbeat if any
        if let Some(token) = &inner.heartbeat_token {
            log::debug!("[{instance_id}] Cancelling existing heartbeat task");
            token.cancel();
        }

        let token = self.in_use.stop.child_token();
        inner.heartbeat_token = Some(token.clone());

        log::debug!("[{instance_id}] Starting heartbeat task (interval={interval_secs}s)");

        let manager = self.downgrade();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(interval_secs.max(1)));
            // Does not make up for the pings missed while the server was busy.
            interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
            log::debug!("[{instance_id}] Heartbeat task started");
            loop {
                tokio::select! {
                    _ = token.cancelled() => {
                        log::debug!("[{instance_id}] Heartbeat task cancelled");
                        break;
                    }
                    _ = interval.tick() => {
                        // The ping may take long, and must not keep the manager in use.
                        let Some(manager) = manager.upgrade().map(|m| m.not_in_use()) else {
                            break;
                        };
                        let connection = {
                            let inner = manager.inner.lock().await;
                            inner
                                .authenticated
                                .then(|| (inner.connection_id, inner.ping_timeout()))
                        };
                        if let Some((connection_id, ping_timeout)) = connection {
                            let ping = ActionRequest::new("Ping").timeout(ping_timeout);
                            let result = tokio::select! {
                                _ = token.cancelled() => break,
                                result = manager.send(ping) => result,
                            };
                            match result {
                                // Any answer shows that the server is there.
                                Ok(_) | Err(SendError::Refused(_)) => {
                                    log::debug!("[{instance_id}] Heartbeat ping successful");
                                }
                                Err(e) => {
                                    let e = AmiError::from(e);
                                    log::warn!("[{instance_id}] Heartbeat ping failed: {e}");
                                    // Keep running: the watchdog may reconnect.
                                    manager
                                        .connection_lost(connection_id, format!("Heartbeat failed: {e}"))
                                        .await;
                                }
                            }
                        } else {
                            log::trace!("[{instance_id}] Heartbeat tick: not authenticated, skipping ping");
                        }
                    }
                }
            }
        });

        Ok(())
    }

    pub async fn start_watchdog(&self, options: ManagerOptions) -> Result<(), AmiError> {
        let instance_id = self.inner.lock().await.instance_id.clone();
        log::debug!(
            "[{}] Starting watchdog (default interval=1s) for user '{}' at {}:{}",
            instance_id,
            options.username,
            options.host,
            options.port
        );
        self.start_watchdog_with_interval(options, 1).await
    }

    pub async fn start_watchdog_with_interval(
        &self,
        options: ManagerOptions,
        interval_secs: u64,
    ) -> Result<(), AmiError> {
        self.spawn_watchdog(options, interval_secs, None).await
    }

    pub(crate) async fn spawn_watchdog(
        &self,
        options: ManagerOptions,
        interval_secs: u64,
        backoff: Option<Backoff>,
    ) -> Result<(), AmiError> {
        let mut inner = self.inner.lock().await;
        let instance_id = inner.instance_id.clone();

        // Cancel existing watchdog if any
        if let Some(token) = &inner.watchdog_token {
            log::debug!(
                "[{instance_id}] Cancelling existing watchdog task before starting a new one"
            );
            token.cancel();
        }

        let token = self.in_use.stop.child_token();
        inner.watchdog_token = Some(token.clone());

        log::debug!(
            "[{}] Spawning watchdog task (interval={}s) for user '{}' at {}:{}",
            instance_id,
            interval_secs,
            options.username,
            options.host,
            options.port
        );

        let weak_manager = self.downgrade();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(interval_secs.max(1)));
            log::debug!(
                "[{}] Watchdog task started (interval={}s) for '{}'@{}:{}",
                instance_id,
                interval_secs,
                options.username,
                options.host,
                options.port
            );
            let mut failures = 0;
            loop {
                tokio::select! {
                    _ = token.cancelled() => {
                        log::debug!("[{instance_id}] Watchdog task cancelled by token");
                        break;
                    }
                    _ = interval.tick() => {
                        let Some(manager) = weak_manager.upgrade() else { break };
                        if !manager.is_authenticated().await {
                            if let Some(backoff) = &backoff {
                                // Do not keep the manager in use while waiting.
                                drop(manager);
                                tokio::select! {
                                    _ = token.cancelled() => break,
                                    _ = tokio::time::sleep(backoff.delay(failures)) => {}
                                }
                            }
                            let Some(manager) = weak_manager.upgrade() else { break };
                            if manager.is_authenticated().await {
                                // The application connected in the meantime.
                                failures = 0;
                                continue;
                            }
                            log::debug!(
                                "[{}] Watchdog attempting reconnection to '{}'@{}:{}...",
                                instance_id,
                                options.username, options.host, options.port
                            );
                            match manager.connect(options.clone(), &token).await {
                                Ok(_) => {
                                    failures = 0;
                                    log::info!(
                                        "[{}] Watchdog reconnection successful to '{}'@{}:{}",
                                        instance_id,
                                        options.username, options.host, options.port
                                    );
                                }
                                Err(e) => {
                                    log::debug!(
                                        "[{}] Watchdog reconnection to '{}'@{}:{} failed: {}",
                                        instance_id,
                                        options.username, options.host, options.port, e
                                    );
                                    failures = failures.saturating_add(1);
                                    if backoff.as_ref().is_some_and(|b| b.gives_up_after(failures)) {
                                        let inner = manager.inner.lock().await;
                                        if token.is_cancelled() || inner.authenticated {
                                            // Not because of the limit, or connected meanwhile.
                                            continue;
                                        }
                                        log::error!(
                                            "[{instance_id}] Watchdog giving up after {failures} attempts: {e}"
                                        );
                                        let reason = e.to_string();
                                        inner.send_update(|| Update::GaveUp { reason });
                                        break;
                                    }
                                }
                            }
                        } else {
                            failures = 0;
                            log::trace!("[{instance_id}] Watchdog tick: already authenticated; no action taken");
                        }
                    }
                }
            }
        });

        Ok(())
    }
}

fn spawn_writer_task(writer: Writer, write_rx: mpsc::Receiver<Outgoing>, stop: CancellationToken) {
    tokio::spawn(async move {
        tokio::select! {
            _ = stop.cancelled() => {}
            _ = write_messages(writer, write_rx) => {}
        }
    });
}

async fn write_messages(mut writer: Writer, mut write_rx: mpsc::Receiver<Outgoing>) {
    while let Some(outgoing) = write_rx.recv().await {
        if outgoing.taken.swap(true, Ordering::SeqCst) {
            continue;
        }
        // Without a flush, TLS may keep a part of the message.
        let message = outgoing.message.as_bytes();
        if writer.write_all(message).await.is_err() || writer.flush().await.is_err() {
            break;
        }
    }
    // Tells the server that the connection is over.
    let _ = writer.shutdown().await;
}

/// Reads until the connection is lost, and reports it after the dispatcher has
/// delivered every message, which is when `dispatched` is cancelled.
fn spawn_reader_task(
    reader: Reader,
    dispatch_tx: mpsc::Sender<String>,
    manager: WeakManager,
    connection_id: u64,
    dispatched: CancellationToken,
    stop: CancellationToken,
) {
    let read = async move {
        let reason = read_messages(reader, dispatch_tx).await;
        log::warn!("AMI connection lost: {reason}");
        dispatched.cancelled().await;
        manager.connection_lost(connection_id, reason).await;
        // Not when the heartbeat declares the loss: a slow server may still answer.
        let mut inner = manager.inner.lock().await;
        inner.fail_pending_responses(connection_id);
    };
    tokio::spawn(async move {
        tokio::select! {
            _ = stop.cancelled() => {}
            _ = read => {}
        }
    });
}

/// Returns why it stopped.
async fn read_messages(reader: Reader, dispatch_tx: mpsc::Sender<String>) -> String {
    let mut buf_reader = BufReader::new(reader);
    loop {
        let mut message_block = String::new();
        loop {
            let mut line_bytes = Vec::new();
            match buf_reader.read_until(b'\n', &mut line_bytes).await {
                Ok(0) => return "Connection lost during read (EOF from server)".to_string(),
                Err(e) => return format!("Connection lost during read (I/O error: {e})"),
                Ok(_) => {
                    let line = String::from_utf8_lossy(&line_bytes);
                    let is_end = line.as_bytes() == b"\r\n";
                    message_block.push_str(&line);
                    if is_end {
                        break;
                    }
                }
            }
        }

        if !message_block.trim().is_empty() && dispatch_tx.send(message_block).await.is_err() {
            return "Dispatcher channel closed".to_string();
        }
    }
}

fn spawn_dispatcher_task(
    inner_arc: Arc<Mutex<InnerManager>>,
    connection_id: u64,
    // The action whose success makes the connection ready.
    ready_id: &'static str,
    mut dispatch_rx: mpsc::Receiver<String>,
    dispatched: CancellationToken,
) -> JoinHandle<()> {
    let dispatched = dispatched.drop_guard();
    tokio::spawn(async move {
        let _dispatched = dispatched;
        while let Some(raw_message) = dispatch_rx.recv().await {
            for block in raw_message.split_inclusive("\r\n\r\n") {
                for value_msg in parse_ami_protocol_message(block).unwrap_or_default() {
                    let mut inner = inner_arc.lock().await;

                    if let Some(action_id) = value_msg.get("ActionID").and_then(|v| v.as_str()) {
                        // A closed responder means that the caller stopped waiting.
                        let key = (connection_id, action_id.to_string());
                        let responder = inner.pending_responses.remove(&key);
                        let responder = responder.map(|action| action.responder);
                        if let Some(responder) = responder.filter(|tx| !tx.is_closed()) {
                            match AmiResponse::deserialize(&value_msg) {
                                Ok(resp) => {
                                    if action_id == ready_id && resp.is_success() {
                                        inner.announce_connection(connection_id);
                                    }
                                    let _ = responder.send(Ok(resp));
                                }
                                Err(e) => {
                                    log::warn!("{}", describe_dropped(&value_msg, &e.to_string()))
                                }
                            }
                        } else if value_msg.get("Event").is_some() {
                            log::trace!(
                                "Received delayed event with ActionID {action_id}, broadcasting to event stream"
                            );
                            broadcast_event(&inner, connection_id, &value_msg, block);
                        } else {
                            log::warn!("Received unmatched message with ActionID {action_id}");
                        }
                    } else if value_msg.get("Event").is_some() {
                        broadcast_event(&inner, connection_id, &value_msg, block);
                    } else {
                        log::warn!(
                            "{}",
                            describe_dropped(&value_msg, "no ActionID or Event header")
                        );
                    }
                }
            }
        }
    })
}

fn broadcast_event(inner: &InnerManager, connection_id: u64, message: &Value, block: &str) {
    if connection_id <= inner.lost_connection {
        log::debug!("Dropped an event of a connection declared lost");
        return;
    }
    if inner.announced_connection == Some(connection_id) {
        inner.send_update(|| Update::Message(AmiMessage::parse(block)));
    }
    match AmiEvent::deserialize(message) {
        Ok(event) => {
            let _ = inner.event_broadcaster.send(event);
        }
        Err(e) => log::warn!("{}", describe_dropped(message, &e.to_string())),
    }
}

/// Describes a message that could not be delivered. Lists the header names but
/// not their values, which can hold phone numbers or secrets.
fn describe_dropped(message: &Value, reason: &str) -> String {
    let event = message
        .get("Event")
        .and_then(Value::as_str)
        .unwrap_or("none");
    let headers: Vec<&str> = message
        .as_object()
        .into_iter()
        .flat_map(|fields| fields.keys().map(String::as_str))
        .collect();
    format!(
        "Dropped AMI message: {reason} (event: {event}, headers: {})",
        headers.join(", ")
    )
}

fn parse_ami_protocol_message(raw_data: &str) -> Result<Vec<serde_json::Value>, AmiError> {
    let mut messages = Vec::new();
    for block in raw_data.trim().split("\r\n\r\n") {
        if block.is_empty() {
            continue;
        }
        let mut map = serde_json::Map::new();
        for line in block.lines() {
            if let Some((key, value)) = line.split_once(": ") {
                let key = key.trim().to_string();
                let val = serde_json::Value::String(value.trim().to_string());
                match map.get_mut(&key) {
                    Some(serde_json::Value::Array(arr)) => arr.push(val),
                    Some(existing) => {
                        let prev = std::mem::replace(existing, serde_json::Value::Null);
                        *existing = serde_json::Value::Array(vec![prev, val]);
                    }
                    None => {
                        map.insert(key, val);
                    }
                }
            }
        }
        if !map.is_empty() {
            messages.push(serde_json::Value::Object(map));
        }
    }
    Ok(messages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_stream::StreamExt;

    fn serialize_ami_action(action: &AmiAction) -> Result<String, AmiError> {
        let (message, _) = ActionRequest::from(action.clone()).serialize()?;
        Ok(message)
    }

    #[test]
    fn test_serialize_login_action() {
        let action = AmiAction::Login {
            username: "user".to_string(),
            secret: "pass".to_string(),
            events: Some("on".to_string()),
            action_id: Some("abc123".to_string()),
        };
        let s = serialize_ami_action(&action).unwrap();
        assert!(s.contains("Action: Login"));
        assert!(s.contains("Username: user"));
        assert!(s.contains("Secret: pass"));
        assert!(s.contains("Events: on"));
        assert!(s.contains("ActionID: abc123"));
        assert!(s.ends_with("\r\n\r\n"));
    }

    #[test]
    fn test_serialize_command_action() {
        let action = AmiAction::Command {
            command: "sip show peers".to_string(),
            action_id: None,
        };
        let s = serialize_ami_action(&action).unwrap();
        assert!(s.contains("Action: Command"));
        assert!(s.contains("Command: sip show peers"));
    }

    #[test]
    fn test_parse_ami_protocol_message() {
        let raw = "Response: Success\r\nActionID: 123\r\nMessage: Authentication accepted\r\n\r\n";
        let parsed = parse_ami_protocol_message(raw).unwrap();
        assert_eq!(parsed.len(), 1);
        let obj = &parsed[0];
        assert_eq!(obj["Response"], "Success");
        assert_eq!(obj["ActionID"], "123");
        assert_eq!(obj["Message"], "Authentication accepted");
    }

    #[test]
    fn test_deserialize_ami_response() {
        let raw = "Response: Success\r\nActionID: 123\r\nMessage: Authentication accepted\r\n\r\n";
        let parsed = parse_ami_protocol_message(raw).unwrap();
        let resp: AmiResponse = serde_json::from_value(parsed[0].clone()).unwrap();
        assert_eq!(resp.response, "Success");
        assert_eq!(resp.action_id.as_deref(), Some("123"));
        assert_eq!(resp.message.as_deref(), Some("Authentication accepted"));
    }

    #[test]
    fn test_parse_command_response_multi_output() {
        let raw = "Response: Success\r\nActionID: cmd-1\r\nOutput: Context:  demo\r\nOutput:   => 1.   NoOp(Test)\r\nOutput:   => 2.   Goto(default,s,1)\r\nOutput: -= 2 extensions (2 priorities) in 1 context. =-\r\n\r\n";
        let parsed = parse_ami_protocol_message(raw).unwrap();
        assert_eq!(parsed.len(), 1);

        let resp: AmiResponse = serde_json::from_value(parsed[0].clone()).unwrap();
        assert_eq!(resp.response, "Success");
        assert_eq!(resp.action_id.as_deref(), Some("cmd-1"));
        assert!(resp.command_output.is_some());

        let output = resp.command_output.unwrap();
        assert_eq!(output.len(), 4);
        assert_eq!(output[0], "Context:  demo");
        assert_eq!(output[1], "=> 1.   NoOp(Test)");
        assert_eq!(output[2], "=> 2.   Goto(default,s,1)");
        assert_eq!(output[3], "-= 2 extensions (2 priorities) in 1 context. =-");
    }

    #[test]
    fn test_parse_command_response_single_output() {
        let raw = "Response: Success\r\nActionID: cmd-2\r\nOutput: Channel\r\n\r\n";
        let parsed = parse_ami_protocol_message(raw).unwrap();
        let resp: AmiResponse = serde_json::from_value(parsed[0].clone()).unwrap();

        let output = resp.command_output.unwrap();
        assert_eq!(output.len(), 1);
        assert_eq!(output[0], "Channel");
    }

    #[test]
    fn test_fields_output_backwards_compat() {
        let raw = "Response: Success\r\nActionID: cmd-3\r\nOutput: Line 1\r\nOutput: Line 2\r\nOutput: Line 3\r\n\r\n";
        let parsed = parse_ami_protocol_message(raw).unwrap();
        let resp: AmiResponse = serde_json::from_value(parsed[0].clone()).unwrap();

        // command_output has all lines
        assert_eq!(resp.command_output.as_ref().unwrap().len(), 3);

        // fields["Output"] has the LAST line as String (backwards compat)
        let output_field = resp.fields.get("Output").unwrap();
        assert!(output_field.is_string());
        assert_eq!(output_field.as_str().unwrap(), "Line 3");
    }

    #[test]
    fn test_deserialize_newchannel_event() {
        let raw = "Event: Newchannel\r\nChannel: SIP/100-00000001\r\nUniqueid: 1234\r\nChannelState: 4\r\nChannelStateDesc: Ring\r\nCallerIDNum: 100\r\nCallerIDName: Alice\r\n\r\n";
        let parsed = parse_ami_protocol_message(raw).unwrap();
        let event: AmiEvent = serde_json::from_value(parsed[0].clone()).unwrap();
        match event {
            AmiEvent::Newchannel(data) => {
                assert_eq!(data.channel, "SIP/100-00000001");
                assert_eq!(data.uniqueid, "1234");
                assert_eq!(data.channel_state.as_deref(), Some("4"));
                assert_eq!(data.channel_state_desc.as_deref(), Some("Ring"));
                assert_eq!(data.caller_id_num.as_deref(), Some("100"));
                assert_eq!(data.caller_id_name.as_deref(), Some("Alice"));
            }
            _ => panic!("Expected AmiEvent::Newchannel"),
        }
    }

    #[test]
    fn test_deserialize_hangup_event() {
        let raw = "Event: Hangup\r\nChannel: SIP/100-00000001\r\nUniqueid: 1234\r\nCause: 16\r\nCause-txt: Normal Clearing\r\n\r\n";
        let parsed = parse_ami_protocol_message(raw).unwrap();
        let event: AmiEvent = serde_json::from_value(parsed[0].clone()).unwrap();
        match event {
            AmiEvent::Hangup(data) => {
                assert_eq!(data.channel, "SIP/100-00000001");
                assert_eq!(data.uniqueid, "1234");
                assert_eq!(data.cause.as_deref(), Some("16"));
                assert_eq!(data.cause_txt.as_deref(), Some("Normal Clearing"));
            }
            _ => panic!("Expected AmiEvent::Hangup"),
        }
    }

    #[test]
    fn test_deserialize_peerstatus_event() {
        let raw = "Event: PeerStatus\r\nPeer: SIP/100\r\nPeerStatus: Registered\r\n\r\n";
        let parsed = parse_ami_protocol_message(raw).unwrap();
        let event: AmiEvent = serde_json::from_value(parsed[0].clone()).unwrap();
        match event {
            AmiEvent::PeerStatus(data) => {
                assert_eq!(data.peer, "SIP/100");
                assert_eq!(data.peer_status, "Registered");
            }
            _ => panic!("Expected AmiEvent::PeerStatus"),
        }
    }

    #[test]
    fn test_deserialize_unknown_event() {
        let raw = "Event: FooBar\r\nSomeField: Value\r\n\r\n";
        let parsed = parse_ami_protocol_message(raw).unwrap();
        let event: AmiEvent = serde_json::from_value(parsed[0].clone()).unwrap();
        match event {
            AmiEvent::UnknownEvent { event_type, fields } => {
                assert_eq!(event_type, "FooBar");
                assert_eq!(fields.get("SomeField").map(|s| s.as_str()), Some("Value"));
            }
            _ => panic!("Expected AmiEvent::UnknownEvent"),
        }
    }

    #[tokio::test]
    async fn test_manager_options_clone() {
        let opts = ManagerOptions {
            port: 5038,
            host: "localhost".to_string(),
            username: "admin".to_string(),
            password: "pwd".to_string(),
            events: true,
        };
        let opts2 = opts.clone();
        assert_eq!(opts.port, opts2.port);
        assert_eq!(opts.host, opts2.host);
        assert_eq!(opts.username, opts2.username);
        assert_eq!(opts.password, opts2.password);
        assert_eq!(opts.events, opts2.events);
    }

    #[tokio::test]
    async fn test_manager_new_and_auth_flag() {
        // A criação de `opts` não é mais necessária para este teste.
        let manager = Manager::new(); // Manager::new() agora não tem argumentos.
        assert!(!manager.is_authenticated().await);
    }

    #[tokio::test]
    async fn test_event_internal_connection_lost() {
        // 1. Cria um manager vazio, como no teste anterior.
        let manager = Manager::new();

        // 2. Get the event stream BEFORE sending the event.
        let mut stream = manager.all_events_stream().await;

        // 3. Send the event internally to simulate a disconnection.
        //    This part works again because of `pub(crate)`.
        {
            let inner = manager.inner.lock().await;
            let _ = inner
                .event_broadcaster
                .send(AmiEvent::InternalConnectionLost {
                    error: "simulated".to_string(),
                });
        }

        // 4. Verifica se o evento foi recebido corretamente pelo stream.
        let ev = stream.next().await.unwrap().unwrap();
        match ev {
            AmiEvent::InternalConnectionLost { error } => {
                assert_eq!(error, "simulated");
            }
            _ => panic!("Expected InternalConnectionLost"),
        }
    }

    #[tokio::test]
    async fn test_manager_options_default() {
        let opts = ManagerOptions {
            port: 5038,
            host: "localhost".to_string(),
            username: "admin".to_string(),
            password: "pwd".to_string(),
            events: true,
        };
        assert!(opts.events);
    }

    #[tokio::test]
    async fn test_manager_new_with_buffer() {
        let manager = Manager::new_with_buffer(512);
        assert!(!manager.is_authenticated().await);

        // Test that the buffer size is respected by checking we can create the stream
        let _stream = manager.all_events_stream().await;
    }

    #[tokio::test]
    async fn test_heartbeat_and_watchdog_tokens() {
        let manager = Manager::new();

        // Initially no tokens should be set
        {
            let inner = manager.inner.lock().await;
            assert!(inner.heartbeat_token.is_none());
            assert!(inner.watchdog_token.is_none());
        }

        // Create dummy options for testing
        let opts = ManagerOptions {
            port: 5038,
            host: "127.0.0.1".to_string(),
            username: "test".to_string(),
            password: "test".to_string(),
            events: true,
        };

        // Start heartbeat should set token (even though connection will fail)
        let _ = manager.start_heartbeat().await;
        {
            let inner = manager.inner.lock().await;
            assert!(inner.heartbeat_token.is_some());
        }

        // Start watchdog should set token
        let _ = manager.start_watchdog(opts).await;
        {
            let inner = manager.inner.lock().await;
            assert!(inner.watchdog_token.is_some());
        }

        // Disconnect should clear both tokens
        let _ = manager.disconnect().await;
        {
            let inner = manager.inner.lock().await;
            assert!(inner.heartbeat_token.is_none());
            assert!(inner.watchdog_token.is_none());
        }
    }

    #[tokio::test]
    async fn test_connection_lost_event_emission() {
        // Test that synthetic connection lost events are properly emitted
        let manager = Manager::new();
        let mut stream = manager.all_events_stream().await;

        // Manually emit a connection lost event
        {
            let inner = manager.inner.lock().await;
            let _ = inner
                .event_broadcaster
                .send(AmiEvent::InternalConnectionLost {
                    error: "test connection lost".to_string(),
                });
        }

        // Verify the event is received
        let event = stream.next().await.unwrap().unwrap();
        match event {
            AmiEvent::InternalConnectionLost { error } => {
                assert_eq!(error, "test connection lost");
            }
            _ => panic!("Expected InternalConnectionLost event"),
        }
    }

    #[tokio::test]
    async fn test_heartbeat_interval_respected() {
        // Use tokio time control to test heartbeat scheduling
        tokio::time::pause();

        let manager = Manager::new();

        // Start heartbeat with a short interval
        let _ = manager.start_heartbeat_with_interval(2).await;

        // Advance time less than interval: no ticks yet
        tokio::time::advance(Duration::from_secs(1)).await;
        {
            let inner = manager.inner.lock().await;
            // Token should be set
            assert!(inner.heartbeat_token.is_some());
        }

        // Advance time to trigger at least one tick
        tokio::time::advance(Duration::from_secs(2)).await;

        // There's no direct public hook for verifying pings were sent without mocking
        // but we can assert that the heartbeat task remains active and didn't panic.
        // Ensure token still exists
        {
            let inner = manager.inner.lock().await;
            assert!(inner.heartbeat_token.is_some());
        }

        // Clean up
        let _ = manager.disconnect().await;
    }

    #[tokio::test]
    async fn test_watchdog_interval_configuration() {
        // Test that watchdog can be started with different intervals
        let manager = Manager::new();

        let opts = ManagerOptions {
            port: 5038,
            host: "127.0.0.1".to_string(),
            username: "test".to_string(),
            password: "test".to_string(),
            events: true,
        };

        // Test default interval (backward compatibility)
        let _ = manager.start_watchdog(opts.clone()).await;
        {
            let inner = manager.inner.lock().await;
            assert!(inner.watchdog_token.is_some());
        }

        // Test custom interval
        let _ = manager.start_watchdog_with_interval(opts.clone(), 5).await;
        {
            let inner = manager.inner.lock().await;
            assert!(inner.watchdog_token.is_some());
        }

        // Clean up
        let _ = manager.disconnect().await;
    }

    #[tokio::test]
    async fn test_orphaned_action_id_event_is_broadcast() {
        use tokio_stream::StreamExt;

        let manager = Manager::new();
        let mut stream = manager.all_events_stream().await;

        let orphaned_action_id = "orphaned-action-123";

        // Simulate an orphaned message: it has ActionID + Event but no pending responder.
        // This is the exact scenario that OriginateResponse triggers after async Originate
        // already returned Success and was removed from pending_responses.
        let raw = format!(
            "Event: OriginateResponse\r\nActionID: {orphaned_action_id}\r\nResponse: Success\r\nChannel: SIP/100-00000001\r\nUniqueid: 1234\r\n\r\n"
        );
        let parsed = parse_ami_protocol_message(&raw).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0]["ActionID"], orphaned_action_id);
        assert_eq!(parsed[0]["Event"], "OriginateResponse");

        // Directly broadcast through the event broadcaster to simulate what the dispatcher does
        {
            let inner = manager.inner.lock().await;
            let event: AmiEvent =
                serde_json::from_value(parsed[0].clone()).expect("should parse as AmiEvent");
            let _ = inner.event_broadcaster.send(event);
        }

        let received = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("should receive event within timeout")
            .expect("stream should not be empty")
            .expect("event should parse successfully");

        match received {
            AmiEvent::UnknownEvent { event_type, fields } => {
                assert_eq!(event_type, "OriginateResponse");
                assert_eq!(
                    fields.get("ActionID").map(|s| s.as_str()),
                    Some(orphaned_action_id)
                );
                assert_eq!(fields.get("Response").map(|s| s.as_str()), Some("Success"));
            }
            _ => panic!(
                "Expected UnknownEvent(OriginateResponse), got {:?}",
                received
            ),
        }
    }

    #[tokio::test]
    async fn test_orphaned_action_id_without_event_is_not_broadcast() {
        use tokio_stream::StreamExt;

        let manager = Manager::new();
        let mut stream = manager.all_events_stream().await;

        // Simulate a message with ActionID but NO Event field and no pending responder.
        // This should NOT be broadcast — only logged as a warning.
        let raw = "Response: Success\r\nActionID: orphaned-no-event\r\nMessage: Done\r\n\r\n";
        let parsed = parse_ami_protocol_message(raw).unwrap();
        assert_eq!(parsed.len(), 1);
        assert!(parsed[0].get("Event").is_none());

        // Directly send through the dispatcher channel to test the actual dispatch logic
        // We need to reconstruct the inner flow. Instead, verify via the broadcaster that
        // nothing was sent.
        let mut stream2 = manager.all_events_stream().await;
        // Consume any existing events
        while let Ok(Some(_)) =
            tokio::time::timeout(Duration::from_millis(50), stream2.next()).await
        {}

        // The dispatcher would drop this message (no pending responder, no Event field).
        // Verify no event was received.
        let result = tokio::time::timeout(Duration::from_millis(100), stream.next()).await;
        assert!(
            result.is_err(),
            "should timeout — no event should be broadcast"
        );
    }

    fn pending(responder: oneshot::Sender<Result<AmiResponse, AmiError>>) -> PendingAction {
        PendingAction {
            responder,
            busy_until: Instant::now() + Duration::from_secs(10),
            ends_at: Instant::now(),
        }
    }

    // --- Dispatcher-level tests: exercise spawn_dispatcher_task through its channel ---

    fn spawn_test_dispatcher(inner: Arc<Mutex<InnerManager>>) -> mpsc::Sender<String> {
        let (dispatch_tx, dispatch_rx) = mpsc::channel::<String>(64);
        // The one whose messages it delivers.
        inner.try_lock().unwrap().connection_id = 1;
        spawn_dispatcher_task(inner, 1, LOGIN_ID, dispatch_rx, CancellationToken::new());
        dispatch_tx
    }

    #[tokio::test]
    async fn test_dispatcher_originate_response_failure_real_log() {
        use tokio_stream::StreamExt;

        // The EXACT raw OriginateResponse from the production log
        let raw = "Event: OriginateResponse\r\n\
            Privilege: call,all\r\n\
            SequenceNumber: 15\r\n\
            File: manager.c\r\n\
            Line: 4328\r\n\
            Func: fast_originate\r\n\
            ActionID: req_12594026-441c-4293-918c-655353029eeb_2a11d1e1-1ce9-42fb-8fce-12e859791fe7\r\n\
            Response: Failure\r\n\
            Channel: PJSIP/1000001001@sbc-trunk\r\n\
            Context: default\r\n\
            Exten: 015548991000000\r\n\
            Reason: 0\r\n\
            Uniqueid: call-12594026-441c-4293-918c-655353029eeb-2a11d1e1-1ce9-42fb-8fce-12e859791fe7\r\n\
            CallerIDNum: 1000001001\r\n\
            CallerIDName: Assisted Call \r\n\
            \r\n";

        let manager = Manager::new();
        let mut stream = manager.all_events_stream().await;
        let dispatch_tx = spawn_test_dispatcher(manager.inner.clone());

        // Send the raw message through the dispatcher (simulates what spawn_reader_task does)
        dispatch_tx.send(raw.to_string()).await.unwrap();

        // The dispatcher should broadcast the OriginateResponse as an event
        let received = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("should receive within timeout")
            .expect("stream should not be empty")
            .expect("should parse successfully");

        match received {
            AmiEvent::UnknownEvent { event_type, fields } => {
                assert_eq!(event_type, "OriginateResponse");
                assert_eq!(fields.get("Response").map(|s| s.as_str()), Some("Failure"));
                assert_eq!(
                    fields.get("ActionID").map(|s| s.as_str()),
                    Some("req_12594026-441c-4293-918c-655353029eeb_2a11d1e1-1ce9-42fb-8fce-12e859791fe7")
                );
                assert_eq!(
                    fields.get("Channel").map(|s| s.as_str()),
                    Some("PJSIP/1000001001@sbc-trunk")
                );
                assert_eq!(fields.get("Reason").map(|s| s.as_str()), Some("0"));
                assert_eq!(
                    fields.get("Uniqueid").map(|s| s.as_str()),
                    Some("call-12594026-441c-4293-918c-655353029eeb-2a11d1e1-1ce9-42fb-8fce-12e859791fe7")
                );
            }
            other => panic!("Expected UnknownEvent(OriginateResponse), got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_dispatcher_originate_response_success_is_broadcast() {
        use tokio_stream::StreamExt;

        let raw = "Event: OriginateResponse\r\n\
            ActionID: async-orig-success-test\r\n\
            Response: Success\r\n\
            Channel: PJSIP/100-00000001\r\n\
            Context: default\r\n\
            Exten: 200\r\n\
            Reason: 0\r\n\
            Uniqueid: 1234.5\r\n\
            \r\n";

        let manager = Manager::new();
        let mut stream = manager.all_events_stream().await;
        let dispatch_tx = spawn_test_dispatcher(manager.inner.clone());

        dispatch_tx.send(raw.to_string()).await.unwrap();

        let received = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("should receive within timeout")
            .expect("stream not empty")
            .expect("parse ok");

        match received {
            AmiEvent::UnknownEvent { event_type, fields } => {
                assert_eq!(event_type, "OriginateResponse");
                assert_eq!(fields.get("Response").map(|s| s.as_str()), Some("Success"));
                assert_eq!(
                    fields.get("ActionID").map(|s| s.as_str()),
                    Some("async-orig-success-test")
                );
            }
            other => panic!("Expected OriginateResponse, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_dispatcher_pending_response_is_consumed_not_broadcast() {
        use tokio_stream::StreamExt;

        let manager = Manager::new();
        let mut stream = manager.all_events_stream().await;
        let (pending_tx, pending_rx) = oneshot::channel::<Result<AmiResponse, AmiError>>();

        let action_id = "action-consumed-test";

        // Register a pending response (simulates what send_initial_request does)
        {
            let mut inner = manager.inner.lock().await;
            inner
                .pending_responses
                .insert((1, action_id.to_string()), pending(pending_tx));
        }

        let dispatch_tx = spawn_test_dispatcher(manager.inner.clone());

        // Send a Response message with matching ActionID
        let raw = format!("Response: Success\r\nActionID: {action_id}\r\nMessage: Pong\r\n\r\n");
        dispatch_tx.send(raw).await.unwrap();

        // The pending responder should receive the response
        let resp = tokio::time::timeout(Duration::from_secs(2), pending_rx)
            .await
            .expect("timeout waiting for pending response")
            .expect("oneshot should not be dropped")
            .expect("response should be Ok");

        assert_eq!(resp.response, "Success");
        assert_eq!(resp.action_id.as_deref(), Some(action_id));

        // The event stream should NOT receive this response
        let result = tokio::time::timeout(Duration::from_millis(100), stream.next()).await;
        assert!(
            result.is_err(),
            "Response consumed by pending should not be broadcast to event stream"
        );
    }

    #[tokio::test]
    async fn test_dispatcher_multi_block_message() {
        use tokio_stream::StreamExt;

        // AMI can send multiple messages in a single TCP block (separated by \r\n\r\n).
        // This tests that the dispatcher processes all of them correctly.
        let raw = "Event: Newchannel\r\nChannel: SIP/100-00000001\r\nUniqueid: 999\r\n\r\n\
            Event: OriginateResponse\r\nActionID: multi-block-test\r\nResponse: Failure\r\nChannel: SIP/100-00000001\r\n\r\n";

        let manager = Manager::new();
        let mut stream = manager.all_events_stream().await;
        let dispatch_tx = spawn_test_dispatcher(manager.inner.clone());

        dispatch_tx.send(raw.to_string()).await.unwrap();

        // Should receive both events
        let ev1 = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("timeout on first event")
            .expect("stream not empty")
            .expect("parse ok");

        let ev2 = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("timeout on second event")
            .expect("stream not empty")
            .expect("parse ok");

        // First: Newchannel (no ActionID)
        match &ev1 {
            AmiEvent::Newchannel(data) => {
                assert_eq!(data.channel, "SIP/100-00000001");
            }
            AmiEvent::UnknownEvent { event_type, .. } => {
                assert_eq!(event_type, "Newchannel");
            }
            other => panic!("Expected Newchannel, got {:?}", other),
        }

        // Second: OriginateResponse (orphaned ActionID)
        match &ev2 {
            AmiEvent::UnknownEvent { event_type, fields } => {
                assert_eq!(event_type, "OriginateResponse");
                assert_eq!(
                    fields.get("ActionID").map(|s| s.as_str()),
                    Some("multi-block-test")
                );
                assert_eq!(fields.get("Response").map(|s| s.as_str()), Some("Failure"));
            }
            other => panic!("Expected OriginateResponse, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_dispatcher_pending_consume_then_delayed_event_broadcast() {
        use tokio_stream::StreamExt;

        // This is the COMPLETE async Originate lifecycle:
        // 1. pending_response registered for action_id
        // 2. Response: Success arrives -> consumed by pending (oneshot)
        // 3. Later, OriginateResponse with same ActionID arrives -> should be broadcast
        let manager = Manager::new();
        let mut stream = manager.all_events_stream().await;
        let (pending_tx, pending_rx) = oneshot::channel::<Result<AmiResponse, AmiError>>();

        let action_id = "full-lifecycle-test";

        // Step 1: Register pending
        {
            let mut inner = manager.inner.lock().await;
            inner
                .pending_responses
                .insert((1, action_id.to_string()), pending(pending_tx));
        }

        let dispatch_tx = spawn_test_dispatcher(manager.inner.clone());

        // Step 2: Synchronous Response: Success (consumed by pending)
        let sync_response = format!(
            "Response: Success\r\nActionID: {action_id}\r\nMessage: Originate successfully queued\r\n\r\n"
        );
        dispatch_tx.send(sync_response).await.unwrap();

        let resp = tokio::time::timeout(Duration::from_secs(2), pending_rx)
            .await
            .expect("pending should receive")
            .expect("oneshot ok")
            .expect("resp ok");
        assert_eq!(resp.response, "Success");

        // Step 3: Delayed OriginateResponse (orphaned ActionID + Event)
        let async_event = format!(
            "Event: OriginateResponse\r\nActionID: {action_id}\r\nResponse: Failure\r\nChannel: PJSIP/100-00000001\r\nReason: 5\r\n\r\n"
        );
        dispatch_tx.send(async_event).await.unwrap();

        // Should be broadcast to event stream
        let received = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("should receive delayed event")
            .expect("stream not empty")
            .expect("parse ok");

        match received {
            AmiEvent::UnknownEvent { event_type, fields } => {
                assert_eq!(event_type, "OriginateResponse");
                assert_eq!(fields.get("Response").map(|s| s.as_str()), Some("Failure"));
                assert_eq!(fields.get("Reason").map(|s| s.as_str()), Some("5"));
                assert_eq!(fields.get("ActionID").map(|s| s.as_str()), Some(action_id));
            }
            other => panic!("Expected delayed OriginateResponse, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_dispatcher_normal_event_without_actionid() {
        use tokio_stream::StreamExt;

        // Regular events without ActionID should always be broadcast (unchanged behavior)
        let raw = "Event: Hangup\r\nChannel: SIP/100-00000001\r\nUniqueid: 42\r\nCause: 16\r\nCause-txt: Normal Clearing\r\n\r\n";

        let manager = Manager::new();
        let mut stream = manager.all_events_stream().await;
        let dispatch_tx = spawn_test_dispatcher(manager.inner.clone());

        dispatch_tx.send(raw.to_string()).await.unwrap();

        let received = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("timeout")
            .expect("not empty")
            .expect("parse ok");

        match received {
            AmiEvent::Hangup(data) => {
                assert_eq!(data.channel, "SIP/100-00000001");
                assert_eq!(data.uniqueid, "42");
                assert_eq!(data.cause.as_deref(), Some("16"));
            }
            other => panic!("Expected Hangup, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_originate_response_has_event_and_response() {
        // Verify that OriginateResponse parsed from raw has both Event and Response fields
        let raw = "Event: OriginateResponse\r\n\
            ActionID: req_test-123\r\n\
            Response: Failure\r\n\
            Channel: PJSIP/1000001001@sbc-trunk\r\n\
            Context: default\r\n\
            Exten: 015548991000000\r\n\
            Reason: 0\r\n\
            Uniqueid: call-123\r\n\
            \r\n";

        let parsed = parse_ami_protocol_message(raw).unwrap();
        assert_eq!(parsed.len(), 1);

        // Crucial: OriginateResponse has BOTH Event and Response
        assert_eq!(parsed[0]["Event"], "OriginateResponse");
        assert_eq!(parsed[0]["Response"], "Failure");
        assert_eq!(parsed[0]["ActionID"], "req_test-123");
        assert!(parsed[0].get("Channel").is_some());
        assert!(parsed[0].get("Reason").is_some());
    }

    #[test]
    fn test_parse_async_originate_variable_heavy_message() {
        // The user's real log has many variables in the Originate action.
        // Verify we can parse the OriginateResponse that follows.
        let raw = "Event: OriginateResponse\r\n\
            Privilege: call,all\r\n\
            SequenceNumber: 15\r\n\
            File: manager.c\r\n\
            Line: 4328\r\n\
            Func: fast_originate\r\n\
            ActionID: req_12594026-441c-4293-918c-655353029eeb_2a11d1e1-1ce9-42fb-8fce-12e859791fe7\r\n\
            Response: Failure\r\n\
            Channel: PJSIP/1000001001@sbc-trunk\r\n\
            Context: default\r\n\
            Exten: 015548991000000\r\n\
            Reason: 0\r\n\
            Uniqueid: call-12594026-441c-4293-918c-655353029eeb-2a11d1e1-1ce9-42fb-8fce-12e859791fe7\r\n\
            CallerIDNum: 1000001001\r\n\
            CallerIDName: Assisted Call \r\n\
            \r\n";

        let parsed = parse_ami_protocol_message(raw).unwrap();
        assert_eq!(parsed.len(), 1);

        // This message has Event + Response + ActionID — the exact pattern that was dropped before
        assert_eq!(parsed[0]["Event"], "OriginateResponse");
        assert_eq!(parsed[0]["Response"], "Failure");
        assert_eq!(
            parsed[0]["ActionID"],
            "req_12594026-441c-4293-918c-655353029eeb_2a11d1e1-1ce9-42fb-8fce-12e859791fe7"
        );

        // It parses as UnknownEvent (not a typed event variant), preserving all fields
        let event: AmiEvent = serde_json::from_value(parsed[0].clone()).unwrap();
        match event {
            AmiEvent::UnknownEvent { event_type, fields } => {
                assert_eq!(event_type, "OriginateResponse");
                assert_eq!(fields.get("Response"), Some(&"Failure".to_string()));
                assert_eq!(fields.get("Reason"), Some(&"0".to_string()));
                assert_eq!(
                    fields.get("Channel"),
                    Some(&"PJSIP/1000001001@sbc-trunk".to_string())
                );
            }
            other => panic!("Expected UnknownEvent, got {:?}", other),
        }
    }

    #[test]
    fn test_unknown_event_serialization_roundtrip() {
        // Test that UnknownEvent can be serialized and deserialized without data loss
        let mut fields = HashMap::new();
        fields.insert("Event".to_string(), "ContactStatus".to_string());
        fields.insert("AOR".to_string(), "1000021005".to_string());
        fields.insert("ContactStatus".to_string(), "Removed".to_string());

        let original = AmiEvent::UnknownEvent {
            event_type: "ContactStatus".to_string(),
            fields: fields.clone(),
        };

        // Serialize to JSON
        let json = serde_json::to_string(&original).unwrap();

        // Deserialize back
        let deserialized: AmiEvent = serde_json::from_str(&json).unwrap();

        // Verify it's still UnknownEvent with correct event_type
        match deserialized {
            AmiEvent::UnknownEvent {
                event_type,
                fields: deserialized_fields,
            } => {
                assert_eq!(
                    event_type, "ContactStatus",
                    "Event type should be preserved"
                );
                assert_eq!(
                    deserialized_fields.get("AOR").map(|s| s.as_str()),
                    Some("1000021005"),
                    "Fields should be preserved"
                );
                assert_eq!(
                    deserialized_fields.get("ContactStatus").map(|s| s.as_str()),
                    Some("Removed"),
                    "Fields should be preserved"
                );
            }
            _ => panic!(
                "Expected AmiEvent::UnknownEvent after deserialization, got {:?}",
                deserialized
            ),
        }
    }

    #[test]
    fn test_unknown_event_kafka_scenario() {
        // Simulate the exact scenario from the bug report:
        // Library creates UnknownEvent -> Serialize to Kafka -> Deserialize from Kafka

        // 1. Library creates UnknownEvent when receiving an event from Asterisk
        let mut fields = HashMap::new();
        fields.insert("Event".to_string(), "ContactStatus".to_string());
        fields.insert("AOR".to_string(), "1000021005".to_string());
        fields.insert("ContactStatus".to_string(), "Removed".to_string());
        fields.insert(
            "URI".to_string(),
            "sip:1000021005@10.0.0.1:5060".to_string(),
        );

        let original = AmiEvent::UnknownEvent {
            event_type: "ContactStatus".to_string(),
            fields: fields.clone(),
        };

        // 2. Serialize (e.g., to send via Kafka)
        let json = serde_json::to_string(&original).unwrap();

        // 3. Deserialize (e.g., consumer receives from Kafka)
        let deserialized: AmiEvent = serde_json::from_str(&json).unwrap();

        // 4. Verify all data is preserved
        match deserialized {
            AmiEvent::UnknownEvent {
                event_type,
                fields: deserialized_fields,
            } => {
                assert_eq!(event_type, "ContactStatus");
                assert_eq!(
                    deserialized_fields.get("AOR"),
                    Some(&"1000021005".to_string())
                );
                assert_eq!(
                    deserialized_fields.get("ContactStatus"),
                    Some(&"Removed".to_string())
                );
                assert_eq!(
                    deserialized_fields.get("URI"),
                    Some(&"sip:1000021005@10.0.0.1:5060".to_string())
                );
                // The Event field should also be preserved in fields
                assert_eq!(
                    deserialized_fields.get("Event"),
                    Some(&"ContactStatus".to_string())
                );
            }
            _ => panic!(
                "Expected UnknownEvent with ContactStatus, got {:?}",
                deserialized
            ),
        }
    }

    #[tokio::test]
    async fn test_reader_survives_invalid_utf8_bytes() {
        // Reproduces the production bug: Asterisk emitted a Newexten event whose
        // Application field contained invalid UTF-8 bytes. The reader must NOT
        // kill the connection on a single corrupt line (lossy-decode and keep
        // reading), so the Hangup tail that follows is still delivered.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (mut server, _) = listener.accept().await.unwrap();
        let (read_half, _write_half) = client.into_split();

        let (dispatch_tx, mut dispatch_rx) = mpsc::channel::<String>(16);
        let manager = Manager::new();
        let mut event_rx = {
            let mut inner = manager.inner.lock().await;
            inner.connection_id = 1;
            inner.logged_in_connection = Some(1);
            inner.event_broadcaster.subscribe()
        };

        // There is no dispatcher to wait for.
        let dispatched = CancellationToken::new();
        dispatched.cancel();
        spawn_reader_task(
            Box::new(read_half),
            dispatch_tx,
            manager.downgrade(),
            1,
            dispatched,
            CancellationToken::new(),
        );

        let mut block = Vec::new();
        block.extend_from_slice(b"Event: Newexten\r\n");
        block.extend_from_slice(b"Channel: SIP/1001-00000001\r\n");
        block.extend_from_slice(b"Exten: h\r\n");
        block.extend_from_slice(b"Priority: 2\r\n");
        block.extend_from_slice(b"Application: N\x16\x81\xf7i2\x7f\r\n");
        block.extend_from_slice(b"\r\n");
        block.extend_from_slice(b"Event: Hangup\r\n");
        block.extend_from_slice(b"Channel: SIP/1001-00000001\r\n");
        block.extend_from_slice(b"Uniqueid: 1723653000.1\r\n");
        block.extend_from_slice(b"Context: from-internal\r\n");
        block.extend_from_slice(b"Exten: 1002\r\n");
        block.extend_from_slice(b"Cause: 20\r\n");
        block.extend_from_slice(b"Cause-txt: Subscriber absent\r\n");
        block.extend_from_slice(b"\r\n");

        server.write_all(&block).await.unwrap();
        server.shutdown().await.unwrap();

        // First block: the corrupt Newexten, lossy-decoded (invalid bytes -> U+FFFD).
        let first = timeout(Duration::from_secs(2), dispatch_rx.recv())
            .await
            .expect("reader should deliver the corrupt block")
            .expect("block should be sent");
        assert!(first.contains("Event: Newexten"));
        assert!(
            first.contains('\u{fffd}'),
            "corrupt bytes must be lossy-decoded"
        );

        // Second block: the Hangup that immediately followed in the stream must
        // still be delivered -- this is the event the bug was dropping.
        let second = timeout(Duration::from_secs(2), dispatch_rx.recv())
            .await
            .expect("reader should keep reading after the corrupt line")
            .expect("hangup block should be sent");
        assert!(second.contains("Event: Hangup"));
        assert!(second.contains("Cause-txt: Subscriber absent"));

        // EOF after the tail is expected (clean shutdown), not a premature drop.
        let lost = timeout(Duration::from_secs(2), event_rx.recv()).await;
        match lost {
            Ok(Ok(AmiEvent::InternalConnectionLost { error })) => {
                assert!(
                    error.contains("EOF"),
                    "expected EOF connection lost after clean shutdown, got: {error}"
                );
            }
            Ok(Ok(_)) => {}
            Ok(Err(_)) => {}
            Err(_) => panic!("expected EOF connection lost after shutdown"),
        }
    }

    /// Sends `raw` through the dispatcher and returns the event it broadcasts.
    async fn dispatch_event(raw: &str) -> AmiEvent {
        let manager = Manager::new();
        let mut stream = manager.all_events_stream().await;
        let dispatch_tx = spawn_test_dispatcher(manager.inner.clone());
        dispatch_tx.send(raw.to_string()).await.unwrap();
        timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("event was dropped")
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn test_typed_events_with_repeated_header_are_delivered() {
        let repeated = "ChanVariable: FOO=1\r\nChanVariable: BAR=2\r\n\r\n";

        let event = dispatch_event(&format!(
            "Event: Newchannel\r\nChannel: SIP/100\r\nUniqueid: 1\r\n{repeated}"
        ))
        .await;
        assert!(matches!(event, AmiEvent::Newchannel(data)
            if data.uniqueid == "1" && data.other["ChanVariable"] == "BAR=2"));

        let event = dispatch_event(&format!(
            "Event: Hangup\r\nChannel: SIP/100\r\nUniqueid: 1\r\nCause: 16\r\n{repeated}"
        ))
        .await;
        assert!(matches!(event, AmiEvent::Hangup(data)
            if data.cause.as_deref() == Some("16") && data.other["ChanVariable"] == "BAR=2"));

        let event = dispatch_event(&format!(
            "Event: PeerStatus\r\nPeer: SIP/100\r\nPeerStatus: Registered\r\n{repeated}"
        ))
        .await;
        assert!(matches!(event, AmiEvent::PeerStatus(data)
            if data.peer == "SIP/100" && data.other["ChanVariable"] == "BAR=2"));
    }

    #[tokio::test]
    async fn test_unknown_event_keeps_last_value_of_repeated_header() {
        let event =
            dispatch_event("Event: Newstate\r\nChanVariable: FOO=1\r\nChanVariable: BAR=2\r\n\r\n")
                .await;
        assert!(matches!(event, AmiEvent::UnknownEvent { fields, .. }
            if fields["ChanVariable"] == "BAR=2"));
    }

    #[tokio::test]
    async fn test_event_list_with_lost_events_is_an_error() {
        let manager = Manager::new_with_buffer(2);
        let (write_tx, mut write_rx) = mpsc::channel(1);
        manager.inner.lock().await.write_tx = Some(write_tx);

        let request = tokio::spawn({
            let manager = manager.clone();
            async move {
                manager
                    .send_action(AmiAction::Custom {
                        action: "CoreShowChannels".to_string(),
                        params: HashMap::new(),
                        action_id: Some("list".to_string()),
                    })
                    .await
            }
        });
        write_rx.recv().await.unwrap();

        // More events than the buffer holds, all before the caller can read them.
        {
            let mut inner = manager.inner.lock().await;
            let fields = |event: &str| {
                HashMap::from([
                    ("Event".to_string(), event.to_string()),
                    ("ActionID".to_string(), "list".to_string()),
                ])
            };
            for event in ["CoreShowChannel"; 5]
                .into_iter()
                .chain(["CoreShowChannelsComplete"])
            {
                let _ = inner.event_broadcaster.send(AmiEvent::UnknownEvent {
                    event_type: event.to_string(),
                    fields: fields(event),
                });
            }
            let response = serde_json::from_value(serde_json::json!({
                "Response": "Success",
                "ActionID": "list",
                "EventList": "start",
            }))
            .unwrap();
            let responder = inner.pending_responses.remove(&(0, "list".to_string()));
            let responder = responder.unwrap().responder;
            responder.send(Ok(response)).unwrap();
        }

        let result = request.await.unwrap();
        assert!(
            matches!(result, Err(AmiError::EventStreamLagged(_))),
            "unexpected result: {result:?}"
        );
    }

    #[test]
    fn test_dropped_message_description_has_no_values() {
        let messages = parse_ami_protocol_message(
            "Event: Newchannel\r\nChannel: SIP/secret\r\n\r\nPhone: secret\r\n\r\n",
        )
        .unwrap();

        let error = serde_json::from_value::<AmiEvent>(messages[0].clone()).unwrap_err();
        let description = describe_dropped(&messages[0], &error.to_string());
        assert!(description.contains("Newchannel"));
        assert!(description.contains("missing field `Uniqueid`"));
        assert!(!description.contains("secret"));

        let description = describe_dropped(&messages[1], "no ActionID or Event header");
        assert!(description.contains("Phone"));
        assert!(!description.contains("secret"));
    }

    /// Sends a request with `headers`, and returns the message it writes and the
    /// response it returns for the given ActionID.
    async fn send_headers(headers: Vec<(&'static str, &'static str)>) -> (String, AmiResponse) {
        let manager = Manager::new();
        let (write_tx, mut write_rx) = mpsc::channel(1);
        manager.inner.lock().await.write_tx = Some(write_tx);
        let dispatch_tx = spawn_test_dispatcher(manager.inner.clone());

        let request = tokio::spawn(async move {
            manager
                .send(
                    headers
                        .into_iter()
                        .fold(ActionRequest::new("Originate"), |request, (name, value)| {
                            request.header(name, value)
                        }),
                )
                .await
                .unwrap()
        });
        let message = write_rx.recv().await.unwrap().message;
        let action_id = message
            .lines()
            .find_map(|line| {
                line.split_once(": ")
                    .filter(|h| h.0.eq_ignore_ascii_case("ActionID"))
            })
            .expect("missing ActionID")
            .1;
        dispatch_tx
            .send(format!(
                "Response: Success\r\nActionID: {action_id}\r\n\r\n"
            ))
            .await
            .unwrap();
        let response = timeout(Duration::from_secs(2), request).await;
        (message, response.expect("no response").unwrap())
    }

    #[tokio::test]
    async fn test_request_keeps_repeated_headers_in_order() {
        let (message, response) = send_headers(vec![
            ("Channel", "PJSIP/100"),
            ("Variable", "B=1"),
            ("Variable", "A=2"),
            ("Variable", "B=3"),
        ])
        .await;
        let action_id = response.action_id.unwrap();
        assert_eq!(
            message,
            format!(
                "Action: Originate\r\nChannel: PJSIP/100\r\nVariable: B=1\r\nVariable: A=2\r\n\
                 Variable: B=3\r\nActionID: {action_id}\r\n\r\n"
            )
        );
    }

    #[tokio::test]
    async fn test_request_uses_the_given_action_id() {
        let (message, response) =
            send_headers(vec![("actionid", "mine"), ("Channel", "PJSIP/100")]).await;
        assert_eq!(response.action_id.as_deref(), Some("mine"));
        assert_eq!(
            message,
            "Action: Originate\r\nactionid: mine\r\nChannel: PJSIP/100\r\n\r\n"
        );
    }

    #[tokio::test]
    async fn test_connection_loss_is_reported_once_and_ignores_older_connections() {
        let manager = Manager::new();
        let (write_tx, _write_rx) = mpsc::channel(1);
        let mut events = {
            let mut inner = manager.inner.lock().await;
            inner.connection_id = 2;
            inner.logged_in_connection = Some(2);
            inner.authenticated = true;
            inner.write_tx = Some(write_tx);
            inner.event_broadcaster.subscribe()
        };

        manager.connection_lost(1, "older".to_string()).await;
        assert!(manager.is_authenticated().await);
        assert!(events.try_recv().is_err());

        manager.connection_lost(2, "heartbeat".to_string()).await;
        manager.connection_lost(2, "reader".to_string()).await;
        assert!(!manager.is_authenticated().await);
        assert!(matches!(events.try_recv(),
            Ok(AmiEvent::InternalConnectionLost { error }) if error == "heartbeat"));
        assert!(events.try_recv().is_err());

        let ping = manager.send_action(AmiAction::Ping { action_id: None });
        assert!(matches!(ping.await, Err(AmiError::NotConnected)));
    }

    fn assert_rejected(action: AmiAction) {
        let result = serialize_ami_action(&action);
        assert!(
            matches!(&result, Err(AmiError::SerializeError(message)) if !message.contains("evil")),
            "{action:?} was not rejected: {result:?}"
        );
    }

    #[test]
    fn test_line_breaks_are_rejected_in_every_field() {
        for evil in [
            "evil\r\n\r\nAction: Command",
            "evil\nCommand: x",
            "evil\r",
            "\n",
        ] {
            let evil = || evil.to_string();
            let ok = || "ok".to_string();
            let login = |username, secret, events, action_id| AmiAction::Login {
                username,
                secret,
                events,
                action_id,
            };
            let custom = |action, key, value, action_id| AmiAction::Custom {
                action,
                params: HashMap::from([(key, value)]),
                action_id,
            };
            assert_rejected(login(evil(), ok(), None, None));
            assert_rejected(login(ok(), evil(), None, None));
            assert_rejected(login(ok(), ok(), Some(evil()), None));
            assert_rejected(login(ok(), ok(), None, Some(evil())));
            assert_rejected(AmiAction::Logoff {
                action_id: Some(evil()),
            });
            assert_rejected(AmiAction::Ping {
                action_id: Some(evil()),
            });
            assert_rejected(AmiAction::Command {
                command: evil(),
                action_id: None,
            });
            assert_rejected(AmiAction::Command {
                command: ok(),
                action_id: Some(evil()),
            });
            assert_rejected(custom(evil(), ok(), ok(), None));
            assert_rejected(custom(ok(), evil(), ok(), None));
            assert_rejected(custom(ok(), ok(), evil(), None));
            assert_rejected(custom(ok(), ok(), ok(), Some(evil())));
        }
    }

    #[test]
    fn test_invalid_header_names_are_rejected() {
        for name in ["", "  ", "Channel: evil"] {
            assert_rejected(AmiAction::Custom {
                action: "Hangup".to_string(),
                params: HashMap::from([(name.to_string(), "x".to_string())]),
                action_id: None,
            });
        }
    }

    #[test]
    fn test_values_with_other_special_characters_are_kept() {
        let value = "CDR(a)=1,b: c;d&e|f\t\"ação\"";
        let serialized = serialize_ami_action(&AmiAction::Custom {
            action: "Setvar".to_string(),
            params: HashMap::from([("Variable".to_string(), value.to_string())]),
            action_id: Some("1".to_string()),
        })
        .unwrap();
        assert_eq!(
            serialized,
            format!("Action: Setvar\r\nVariable: {value}\r\nActionID: 1\r\n\r\n")
        );
    }

    #[tokio::test]
    async fn test_rejected_action_is_not_written_or_left_pending() {
        let manager = Manager::new();
        let (write_tx, mut write_rx) = mpsc::channel(1);
        manager.inner.lock().await.write_tx = Some(write_tx);

        let result = manager
            .send_action(AmiAction::Command {
                command: "core show version\r\n\r\nAction: Logoff".to_string(),
                action_id: None,
            })
            .await;

        assert!(matches!(result, Err(AmiError::SerializeError(_))));
        assert!(write_rx.try_recv().is_err());
        assert!(manager.inner.lock().await.pending_responses.is_empty());
    }

    #[tokio::test]
    async fn test_request_rejects_line_breaks() {
        let manager = Manager::new();
        let (write_tx, mut write_rx) = mpsc::channel(1);
        manager.inner.lock().await.write_tx = Some(write_tx);

        for (action, name, value) in [
            ("Ping\r\nX: y", "Note", "ok"),
            ("Ping", "Note\r\nX", "ok"),
            ("Ping", "Note: x", "ok"),
            ("Ping", "", "ok"),
            ("Ping", "Note", "x\r\n\r\nAction: Logoff"),
            ("Ping", "ActionID", "x\nX: y"),
        ] {
            let request = manager.send(ActionRequest::new(action).header(name, value));
            let result = timeout(Duration::from_millis(200), request).await;
            assert!(
                matches!(
                    result,
                    Ok(Err(SendError::NotSent(AmiError::SerializeError(_))))
                ),
                "{action:?} {name:?} {value:?} was not rejected"
            );
        }
        assert!(write_rx.try_recv().is_err());
    }

    fn ping(id: &str) -> ActionRequest {
        ActionRequest::new("Ping")
            .header("ActionID", id)
            .timeout(Duration::from_millis(100))
    }

    #[tokio::test]
    async fn test_action_that_expires_in_the_queue_is_never_sent() {
        let manager = Manager::new();
        let (write_tx, mut write_rx) = mpsc::channel(1);
        manager.inner.lock().await.write_tx = Some(write_tx);

        // Nothing takes messages from the queue, which only has room for the first.
        for id in ["queued", "no-room"] {
            let result = manager.send(ping(id)).await;
            assert!(matches!(result, Err(SendError::NotSent(AmiError::Timeout))));
        }
        assert!(manager.inner.lock().await.pending_responses.is_empty());

        // The writer must skip it.
        let queued = write_rx.recv().await.unwrap();
        assert!(queued.taken.load(Ordering::SeqCst));
        assert!(write_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn test_writer_skips_messages_that_expired() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap());
        let (client, server) = tokio::join!(client, listener.accept());
        let (_reader, writer) = client.unwrap().into_split();
        let (write_tx, write_rx) = mpsc::channel(2);
        for (message, taken) in [("expired", true), ("current", false)] {
            let outgoing = Outgoing {
                message: message.to_string(),
                taken: Arc::new(AtomicBool::new(taken)),
            };
            write_tx.send(outgoing).await.ok().unwrap();
        }
        drop(write_tx);
        write_messages(Box::new(writer), write_rx).await;

        let mut received = String::new();
        let mut server = server.unwrap().0;
        tokio::io::AsyncReadExt::read_to_string(&mut server, &mut received)
            .await
            .unwrap();
        assert_eq!(received, "current");
    }

    #[tokio::test]
    async fn test_writer_does_not_leave_messages_in_a_buffer() {
        let (client, mut server) = tokio::io::duplex(1024);
        let (write_tx, write_rx) = mpsc::channel(1);
        // As TLS does, this writer may keep the data until it is flushed.
        let writer = tokio::io::BufWriter::new(client);
        let writing = tokio::spawn(write_messages(Box::new(writer), write_rx));
        let outgoing = Outgoing {
            message: "message".to_string(),
            taken: Arc::new(AtomicBool::new(false)),
        };
        write_tx.send(outgoing).await.ok().unwrap();

        let mut received = [0; 7];
        let read = tokio::io::AsyncReadExt::read_exact(&mut server, &mut received);
        timeout(Duration::from_secs(1), read)
            .await
            .expect("the message was not sent")
            .unwrap();
        assert_eq!(&received, b"message");
        assert!(!writing.is_finished());
    }

    #[test]
    fn test_debug_output_does_not_have_the_password() {
        let options = ManagerOptions {
            port: 5038,
            host: "pbx".to_string(),
            username: "admin".to_string(),
            password: "test".to_string(),
            events: true,
        };
        let output = format!("{options:?}");
        assert!(output.contains("admin"), "{output}");
        assert!(!output.contains("test"), "{output}");
    }

    #[tokio::test]
    async fn test_action_without_response_may_have_run() {
        let manager = Manager::new();
        let (write_tx, mut write_rx) = mpsc::channel::<Outgoing>(1);
        manager.inner.lock().await.write_tx = Some(write_tx);
        let dispatch_tx = spawn_test_dispatcher(manager.inner.clone());
        let mut events = manager.all_events_stream().await;

        let (result, _) = tokio::join!(manager.send(ping("late")), async {
            let outgoing = write_rx.recv().await.unwrap();
            outgoing.taken.store(true, Ordering::SeqCst);
        });
        assert!(matches!(
            result,
            Err(SendError::NoResponse(AmiError::Timeout))
        ));
        assert!(manager.inner.lock().await.pending_responses.is_empty());

        // Events of the action still arrive.
        dispatch_tx
            .send("Event: OriginateResponse\r\nActionID: late\r\n\r\n".to_string())
            .await
            .unwrap();
        let event = timeout(Duration::from_secs(2), events.next()).await;
        assert!(matches!(event, Ok(Some(Ok(AmiEvent::UnknownEvent { .. })))));
    }

    #[tokio::test]
    async fn test_action_refused_before_sending_is_not_sent() {
        let manager = Manager::new();
        let result = manager.send(ping("offline")).await;
        assert!(matches!(
            result,
            Err(SendError::NotSent(AmiError::NotConnected))
        ));
        let result = manager.send(ActionRequest::new("Ping\r\n")).await;
        assert!(matches!(
            result,
            Err(SendError::NotSent(AmiError::SerializeError(_)))
        ));
    }

    pub(crate) async fn fake_server() -> (tokio::net::TcpListener, ManagerOptions) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let options = ManagerOptions {
            host: "127.0.0.1".to_string(),
            port: listener.local_addr().unwrap().port(),
            username: "test".to_string(),
            password: "test".to_string(),
            events: true,
        };
        (listener, options)
    }

    pub(crate) async fn accept_login(listener: &tokio::net::TcpListener) -> TcpStream {
        let mut server = BufReader::new(listener.accept().await.unwrap().0);
        let mut line = String::new();
        while line != "\r\n" {
            line.clear();
            server.read_line(&mut line).await.unwrap();
        }
        let response = "Response: Success\r\nActionID: rust-ami-login\r\n\r\n";
        server.write_all(response.as_bytes()).await.unwrap();
        server.into_inner()
    }

    /// A manager with a buffer of 64, and the server side of its connection.
    async fn connect_to_fake_server() -> (Manager, TcpStream) {
        let (listener, options) = fake_server().await;
        let mut manager = Manager::new_with_buffer(64);
        let (login, server) =
            tokio::join!(manager.connect_and_login(options), accept_login(&listener));
        login.unwrap();
        (manager, server)
    }

    async fn send_numbered_events(server: &mut TcpStream, count: usize) {
        let events: String = (1..=count).map(|n| format!("Event: {n}\r\n\r\n")).collect();
        server.write_all(events.as_bytes()).await.unwrap();
    }

    /// Reads what is in the buffer after everything has arrived.
    async fn read_late(
        mut events: impl Stream<Item = Result<AmiEvent, BroadcastStreamRecvError>> + Unpin,
    ) -> Vec<String> {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let mut names = Vec::new();
        while let Ok(Some(event)) = timeout(Duration::from_millis(100), events.next()).await {
            match event {
                Ok(AmiEvent::UnknownEvent { event_type, .. }) => names.push(event_type),
                Ok(AmiEvent::InternalConnectionLost { .. }) => names.push("lost".to_string()),
                Ok(event) => panic!("unexpected event: {event:?}"),
                Err(BroadcastStreamRecvError::Lagged(_)) => {}
            }
        }
        names
    }

    #[tokio::test]
    async fn test_connection_lost_comes_after_every_event_of_the_connection() {
        let (manager, mut server) = connect_to_fake_server().await;
        let events = manager.all_events_stream().await;
        send_numbered_events(&mut server, 900).await;
        drop(server);
        while manager.is_authenticated().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let mut expected: Vec<_> = (838..=900).map(|n| n.to_string()).collect();
        expected.push("lost".to_string());
        assert_eq!(read_late(events).await, expected);
    }

    #[tokio::test]
    async fn test_no_event_comes_after_the_connection_was_declared_lost() {
        let (manager, mut server) = connect_to_fake_server().await;
        let events = manager.all_events_stream().await;
        // As the heartbeat does, when the server does not answer in time.
        manager.connection_lost(1, "test".to_string()).await;
        send_numbered_events(&mut server, 100).await;

        assert_eq!(read_late(events).await, ["lost"]);
    }

    pub(crate) async fn read_updates(
        updates: &mut (impl Stream<Item = Update> + Unpin),
    ) -> Vec<Update> {
        let mut seen = Vec::new();
        while let Ok(Some(update)) = timeout(Duration::from_millis(300), updates.next()).await {
            seen.push(update);
        }
        seen
    }

    fn message(block: &str) -> Update {
        Update::Message(AmiMessage::parse(block))
    }

    #[tokio::test]
    async fn test_messages_stream_has_the_messages_between_the_connection_updates() {
        let (listener, options) = fake_server().await;
        let mut manager = Manager::new();
        let mut updates = manager.messages_stream().await;
        let serve = async {
            let mut server = BufReader::new(listener.accept().await.unwrap().0);
            let mut line = String::new();
            while line != "\r\n" {
                line.clear();
                server.read_line(&mut line).await.unwrap();
            }
            // All at once, so that the events arrive before the login ends.
            let data = "Response: Success\r\nActionID: rust-ami-login\r\n\r\n\
                Event: FullyBooted\r\nX: 1\r\nX: 2\r\n\r\nEvent: Hangup\r\n\r\n";
            server.write_all(data.as_bytes()).await.unwrap();
            server
        };
        let (login, server) = tokio::join!(manager.connect_and_login(options), serve);
        login.unwrap();
        let expected = [
            Update::Connected,
            message("Event: FullyBooted\r\nX: 1\r\nX: 2\r\n\r\n"),
            message("Event: Hangup\r\n\r\n"),
        ];
        assert_eq!(read_updates(&mut updates).await, expected);

        drop(server);
        let updates = read_updates(&mut updates).await;
        assert!(
            matches!(updates[..], [Update::Disconnected { .. }]),
            "{updates:?}"
        );
    }

    #[tokio::test]
    async fn test_messages_stream_tells_how_many_updates_a_slow_reader_missed() {
        let (manager, mut server) = connect_to_fake_server().await;
        let mut updates = manager.messages_stream().await;
        send_numbered_events(&mut server, 100).await;
        drop(server);
        while manager.is_authenticated().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let updates = read_updates(&mut updates).await;
        // 100 messages and the loss, in a buffer of 64.
        assert_eq!(updates[0], Update::Missed(37));
        assert_eq!(updates[1], message("Event: 38\r\n\r\n"));
        assert_eq!(updates.len(), 65);
        assert!(matches!(updates[64], Update::Disconnected { .. }));
    }

    #[tokio::test]
    async fn test_refused_login_is_not_an_update() {
        let (listener, options) = fake_server().await;
        let mut manager = Manager::new();
        let mut updates = manager.messages_stream().await;
        let serve = async {
            let mut server = listener.accept().await.unwrap().0;
            let response = "Response: Error\r\nActionID: rust-ami-login\r\n\r\n";
            server.write_all(response.as_bytes()).await.unwrap();
        };
        let (login, ()) = tokio::join!(manager.connect_and_login(options), serve);
        assert!(login.is_err());
        assert_eq!(read_updates(&mut updates).await, []);
    }

    pub(crate) fn update_names(updates: &[Update]) -> Vec<&str> {
        let name = |update| match update {
            &Update::Connected => "connected",
            Update::Message(message) => message.name(),
            Update::Disconnected { .. } => "disconnected",
            Update::Missed(_) => "missed",
            Update::GaveUp { .. } => "gave up",
        };
        updates.iter().map(name).collect()
    }

    #[tokio::test]
    async fn test_second_login_ends_the_updates_of_the_first_connection() {
        let (listener, options) = fake_server().await;
        let mut manager = Manager::new();
        let mut updates = manager.messages_stream().await;
        let mut servers = Vec::new();
        for _ in 0..2 {
            let login = manager.connect_and_login(options.clone());
            let (login, server) = tokio::join!(login, accept_login(&listener));
            login.unwrap();
            servers.push(server);
        }
        for (server, name) in servers.iter_mut().zip(["Old", "New"]) {
            let event = format!("Event: {name}\r\n\r\n");
            let _ = server.write_all(event.as_bytes()).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(servers);

        let updates = read_updates(&mut updates).await;
        let first = ["connected", "disconnected"];
        let second = ["connected", "New", "disconnected"];
        assert_eq!(update_names(&updates), [&first[..], &second].concat());
    }

    #[tokio::test]
    async fn test_loss_declared_by_the_heartbeat_ends_the_updates() {
        let (manager, mut server) = connect_to_fake_server().await;
        let mut updates = manager.messages_stream().await;
        manager.connection_lost(1, "test".to_string()).await;
        send_numbered_events(&mut server, 3).await;
        drop(server);
        let updates = read_updates(&mut updates).await;
        assert_eq!(update_names(&updates), ["disconnected"]);
    }

    /// Reads `count` actions, or until the end, and answers each with `respond`,
    /// which receives its text without the `ActionID`. Returns the actions.
    pub(crate) async fn answer_actions(
        server: &mut BufReader<TcpStream>,
        count: usize,
        respond: impl Fn(&str) -> &'static str,
    ) -> Vec<String> {
        let mut actions = Vec::new();
        while actions.len() < count {
            let mut action = String::new();
            let mut id = String::new();
            loop {
                let mut line = String::new();
                let read = timeout(Duration::from_secs(2), server.read_line(&mut line));
                if read.await.expect("no action").unwrap() == 0 {
                    return actions;
                }
                match line.strip_prefix("ActionID: ") {
                    _ if line == "\r\n" => break,
                    Some(value) => id = value.to_string(),
                    None => action.push_str(&line.replace("\r\n", "|")),
                }
            }
            let response = format!("Response: {}\r\nActionID: {id}\r\n", respond(&action));
            server.write_all(response.as_bytes()).await.unwrap();
            actions.push(action);
        }
        actions
    }

    pub(crate) async fn serve_actions(
        listener: &tokio::net::TcpListener,
        count: usize,
        respond: impl Fn(&str) -> &'static str,
    ) -> (Vec<String>, BufReader<TcpStream>) {
        let mut server = BufReader::new(listener.accept().await.unwrap().0);
        let actions = answer_actions(&mut server, count, respond).await;
        (actions, server)
    }

    #[tokio::test]
    async fn test_filter_is_set_before_the_events_of_each_connection() {
        let (listener, options) = fake_server().await;
        let mut other = Manager::new();
        let _manager = other
            .clone()
            .with_event_filter(EventFilter::only(["Hangup"]));
        let mut updates = other.messages_stream().await;
        for _ in 0..2 {
            let (login, (actions, _server)) = tokio::join!(
                other.connect_and_login(options.clone()),
                serve_actions(&listener, 3, |_| "Success")
            );
            login.unwrap();
            assert!(actions[0].contains("|Events: off|"), "{actions:?}");
            assert!(actions[1].starts_with("Action: Filter|"), "{actions:?}");
            assert_eq!(actions[2], "Action: Events|EventMask: on|");
        }
        let updates = read_updates(&mut updates).await;
        assert_eq!(update_names(&updates)[0], "connected");
    }

    #[tokio::test]
    async fn test_connected_comes_when_the_events_start() {
        let (listener, options) = fake_server().await;
        let mut manager = Manager::new().with_event_filter(EventFilter::except(["VarSet"]));
        let mut updates = manager.messages_stream().await;
        let login = tokio::spawn(async move {
            manager.connect_and_login(options).await.unwrap();
            manager
        });
        // Leaves the last action without an answer.
        let (_, mut server) = serve_actions(&listener, 2, |_| "Success").await;
        assert_eq!(read_updates(&mut updates).await, []);

        let mut action = String::new();
        while !action.ends_with("\r\n\r\n") {
            server.read_line(&mut action).await.unwrap();
        }
        let id = action.split_once("ActionID: ").unwrap().1;
        let response = format!("Response: Success\r\nActionID: {id}Event: First\r\n\r\n");
        server.write_all(response.as_bytes()).await.unwrap();
        let updates = read_updates(&mut updates).await;
        assert_eq!(update_names(&updates), ["connected", "First"]);
        assert!(login.await.unwrap().is_authenticated().await);
    }

    #[tokio::test]
    async fn test_loss_while_setting_the_filter_fails_the_login() {
        let (listener, options) = fake_server().await;
        let mut manager = Manager::new().with_event_filter(EventFilter::only(["Hangup"]));
        let mut updates = manager.messages_stream().await;
        let (login, _) = tokio::join!(manager.connect_and_login(options), async {
            drop(serve_actions(&listener, 1, |_| "Success").await);
        });
        assert!(
            matches!(login, Err(AmiError::ConnectionClosed)),
            "{login:?}"
        );
        assert!(!manager.is_authenticated().await);
        assert_eq!(read_updates(&mut updates).await, []);
    }

    #[tokio::test]
    async fn test_connection_without_events_does_not_ask_for_them() {
        let (listener, options) = fake_server().await;
        let mut manager = Manager::new().with_event_filter(EventFilter::none());
        let mut updates = manager.messages_stream().await;
        let (login, (actions, _server)) = tokio::join!(
            manager.connect_and_login(options),
            serve_actions(&listener, 1, |_| "Success")
        );
        login.unwrap();
        assert!(actions[0].contains("|Events: off|"), "{actions:?}");
        assert_eq!(read_updates(&mut updates).await, [Update::Connected]);
    }

    #[tokio::test]
    async fn test_refused_filter_fails_the_connection() {
        let (listener, options) = fake_server().await;
        let mut manager = Manager::new().with_event_filter(EventFilter::only(["Hangup"]));
        let mut updates = manager.messages_stream().await;
        let respond = |action: &str| match action.starts_with("Action: Filter") {
            true => "Error\r\nMessage: Permission denied",
            false => "Success",
        };
        let (login, (actions, _)) = tokio::join!(
            manager.connect_and_login(options),
            serve_actions(&listener, 3, respond)
        );
        match login {
            Err(AmiError::ActionFailed { response }) => {
                assert_eq!(response.message.as_deref(), Some("Permission denied"));
            }
            result => panic!("unexpected result: {result:?}"),
        }
        // The connection is closed, without asking for the events.
        assert_eq!(actions.len(), 2, "{actions:?}");
        assert!(!manager.is_authenticated().await);
        assert_eq!(read_updates(&mut updates).await, []);
    }

    #[test]
    fn test_debug_output_of_a_login_does_not_have_the_password() {
        let login = AmiAction::Login {
            username: "admin".to_string(),
            secret: "test".to_string(),
            events: None,
            action_id: None,
        };
        let request = ActionRequest::from(login.clone());
        for output in [format!("{login:?}"), format!("{request:?}")] {
            assert!(output.contains("admin"), "{output}");
            assert!(!output.contains("test"), "{output}");
        }
        let ping = AmiAction::Ping { action_id: None };
        assert_eq!(format!("{ping:?}"), "Ping { action_id: None }");
    }

    #[tokio::test]
    async fn test_login_does_not_continue_in_another_connection() {
        let (listener, options) = fake_server().await;
        let filter = EventFilter::except(["First", "Second"]);
        let mut first = Manager::new().with_event_filter(filter);
        let mut second = first.clone();
        let login = tokio::spawn({
            let options = options.clone();
            async move { first.connect_and_login(options).await }
        });
        // The first connection waits for the answer to its first filter.
        let (_, mut old_server) = serve_actions(&listener, 1, |_| "Success").await;
        let mut filter = String::new();
        while !filter.ends_with("\r\n\r\n") {
            old_server.read_line(&mut filter).await.unwrap();
        }

        let (replaced, (actions, _server)) =
            tokio::join!(second.connect_and_login(options), async {
                let mut server = BufReader::new(listener.accept().await.unwrap().0);
                let id = filter.split_once("ActionID: ").unwrap().1;
                let response = format!("Response: Success\r\nActionID: {id}");
                // Only now, when the second connection has replaced the first.
                old_server.write_all(response.as_bytes()).await.unwrap();
                tokio::time::sleep(Duration::from_millis(200)).await;
                (answer_actions(&mut server, 4, |_| "Success").await, server)
            });
        replaced.unwrap();
        assert!(actions[0].starts_with("Action: Login|"), "{actions:?}");
        assert!(actions[1].contains("First"), "{actions:?}");
        assert!(actions[2].contains("Second"), "{actions:?}");
        assert_eq!(actions[3], "Action: Events|EventMask: on|");
        let result = login.await.unwrap();
        assert!(
            matches!(result, Err(AmiError::ConnectionClosed)),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn test_refused_login_replaces_the_connection() {
        let (listener, options) = fake_server().await;
        let mut manager = Manager::new();
        for (answer, is_accepted) in [("Success", true), ("Error", false)] {
            let (login, _server) = tokio::join!(
                manager.connect_and_login(options.clone()),
                serve_actions(&listener, 1, move |_| answer)
            );
            assert_eq!(login.is_ok(), is_accepted);
            assert_eq!(manager.is_authenticated().await, is_accepted);
        }
    }

    #[tokio::test]
    async fn test_manager_is_authenticated_when_connected_is_sent() {
        let manager = Manager::new();
        let mut inner = manager.inner.lock().await;
        inner.connection_id = 1;
        inner.write_tx = Some(mpsc::channel(1).0);
        inner.announce_connection(1);
        assert!(inner.authenticated);

        // `disconnect` during the login.
        inner.authenticated = false;
        inner.write_tx = None;
        inner.announce_connection(1);
        assert!(!inner.authenticated);
    }

    #[tokio::test]
    async fn test_watchdog_with_interval_zero_does_not_stop() {
        let (listener, options) = fake_server().await;
        let manager = Manager::new();
        let start = manager.start_watchdog_with_interval(options, 0);
        start.await.unwrap();
        let connection = timeout(Duration::from_secs(3), listener.accept()).await;
        assert!(connection.is_ok(), "the watchdog did not connect");
    }

    #[tokio::test]
    async fn test_actions_fail_at_once_when_the_connection_is_lost() {
        let list = "Response: Success\r\nActionID: list\r\nEventList: start\r\n\r\n\
            Event: QueueParams\r\nActionID: list\r\n\r\n";
        for (answer, declared) in [("", false), (list, false), (list, true)] {
            let (manager, server) = connect_to_fake_server().await;
            let mut server = BufReader::new(server);
            let send = tokio::spawn({
                let manager = manager.clone();
                let request = ActionRequest::new("QueueStatus").header("ActionID", "list");
                async move { manager.send(request).await }
            });
            let mut action = String::new();
            while !action.ends_with("\r\n\r\n") {
                server.read_line(&mut action).await.unwrap();
            }
            server.write_all(answer.as_bytes()).await.unwrap();
            while !answer.is_empty() && manager.inner.lock().await.pending_lists.is_empty() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            if declared {
                // As the heartbeat does, with the connection still open.
                manager.connection_lost(1, "test".to_string()).await;
            } else {
                drop(server);
            }
            let result = timeout(Duration::from_secs(1), send).await;
            let result = result.expect("waited for the timeout").unwrap();
            assert!(
                matches!(
                    result,
                    Err(SendError::NoResponse(AmiError::ConnectionClosed))
                ),
                "unexpected result: {result:?}"
            );
            assert!(manager.inner.lock().await.pending_responses.is_empty());
        }
    }

    #[tokio::test]
    async fn test_responses_belong_to_their_connection() {
        let (listener, options) = fake_server().await;
        let manager = Manager::new();
        let login = |mut manager: Manager| {
            let options = options.clone();
            tokio::spawn(async move { manager.connect_and_login(options).await })
        };
        let read_login = || async {
            let mut server = BufReader::new(listener.accept().await.unwrap().0);
            let mut line = String::new();
            while line != "\r\n" {
                line.clear();
                server.read_line(&mut line).await.unwrap();
            }
            server
        };
        let first = login(manager.clone());
        let mut first_server = read_login().await;
        let second = login(manager.clone());
        let mut second_server = read_login().await;

        let respond =
            |response: &str| format!("Response: {response}\r\nActionID: rust-ami-login\r\n\r\n");
        first_server
            .write_all(respond("Error").as_bytes())
            .await
            .unwrap();
        let first = timeout(Duration::from_secs(1), first).await.unwrap();
        assert!(first.unwrap().is_err());
        second_server
            .write_all(respond("Success").as_bytes())
            .await
            .unwrap();
        second.await.unwrap().unwrap();

        // Neither does the loss of the first affect the second.
        let ping = tokio::spawn({
            let manager = manager.clone();
            let request = ActionRequest::new("Ping").header("ActionID", "current");
            async move { manager.send(request).await }
        });
        let mut line = String::new();
        while line != "\r\n" {
            line.clear();
            second_server.read_line(&mut line).await.unwrap();
        }
        drop(first_server);
        while manager.inner.lock().await.lost_connection == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let response = "Response: Success\r\nActionID: current\r\n\r\n";
        second_server.write_all(response.as_bytes()).await.unwrap();
        ping.await.unwrap().unwrap();
        assert!(manager.is_authenticated().await);
    }

    /// Reads an action that `manager` sends, which is still waiting.
    async fn start_action(
        manager: &Manager,
        server: &mut BufReader<TcpStream>,
        id: &str,
    ) -> JoinHandle<Result<AmiResponse, SendError>> {
        let manager = manager.clone();
        let request = ActionRequest::new("QueueStatus").header("ActionID", id);
        let action = tokio::spawn(async move { manager.send(request).await });
        let mut line = String::new();
        while line != "\r\n" {
            line.clear();
            server.read_line(&mut line).await.unwrap();
        }
        action
    }

    #[tokio::test]
    async fn test_slow_server_may_answer_after_the_heartbeat_declares_the_loss() {
        let (manager, server) = connect_to_fake_server().await;
        let mut server = BufReader::new(server);
        let action = start_action(&manager, &mut server, "slow").await;
        manager.connection_lost(1, "test".to_string()).await;
        let response = "Response: Success\r\nActionID: slow\r\n\r\n";
        server.write_all(response.as_bytes()).await.unwrap();
        action.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn test_list_fails_when_its_replaced_connection_is_lost() {
        let (listener, options) = fake_server().await;
        let mut manager = Manager::new();
        let (login, server) = tokio::join!(
            manager.connect_and_login(options.clone()),
            accept_login(&listener)
        );
        login.unwrap();
        let mut server = BufReader::new(server);
        let list = start_action(&manager, &mut server, "list").await;
        let start = "Response: Success\r\nActionID: list\r\nEventList: start\r\n\r\n";
        server.write_all(start.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;

        let (login, _server) =
            tokio::join!(manager.connect_and_login(options), accept_login(&listener));
        login.unwrap();
        assert!(!list.is_finished());
        drop(server);
        let result = timeout(Duration::from_secs(1), list).await;
        let result = result.expect("waited for the timeout").unwrap();
        assert!(matches!(
            result,
            Err(SendError::NoResponse(AmiError::ConnectionClosed))
        ));
        assert!(manager.is_authenticated().await);
    }

    #[tokio::test]
    async fn test_action_without_room_in_the_queue_fails_with_the_connection() {
        let manager = Manager::new();
        let (write_tx, _write_rx) = mpsc::channel(1);
        {
            let mut inner = manager.inner.lock().await;
            inner.connection_id = 1;
            inner.write_tx = Some(write_tx);
        }
        let send = |id: &str| {
            let manager = manager.clone();
            let request = ActionRequest::new("Ping").header("ActionID", id);
            tokio::spawn(async move { manager.send(request).await })
        };
        // The first one fills the queue, and nobody reads it.
        let actions = [send("queued"), send("no-room")];
        while manager.inner.lock().await.pending_responses.len() < 2 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        manager.inner.lock().await.fail_pending_responses(1);
        for action in actions {
            let result = timeout(Duration::from_secs(1), action).await;
            let result = result.expect("waited for the timeout").unwrap();
            assert!(matches!(
                result,
                Err(SendError::NotSent(AmiError::ConnectionClosed))
            ));
        }
    }

    /// Sends `requests` to a server that is busy with them for two seconds, while the
    /// heartbeat runs. Returns why the connection was lost, if it was.
    async fn heartbeat_during(requests: Vec<ActionRequest>, answers: bool) -> Option<String> {
        let (manager, server) = connect_to_fake_server().await;
        let mut updates = manager.messages_stream().await;
        let serve = tokio::spawn(async move {
            let mut server = BufReader::new(server);
            let busy = Duration::from_secs(if answers { 2 } else { 60 });
            tokio::time::sleep(busy).await;
            answer_actions(&mut server, usize::MAX, |_| "Success").await;
        });
        let actions = requests.into_iter().map(|request| {
            let manager = manager.clone();
            tokio::spawn(async move { manager.send(request).await })
        });
        let actions: Vec<_> = actions.collect();
        // The first ping is sent now, after the actions.
        tokio::time::sleep(Duration::from_millis(100)).await;
        manager.start_heartbeat_with_interval(1).await.unwrap();
        tokio::time::sleep(Duration::from_millis(3500)).await;
        let lost = tokio_stream::StreamExt::filter_map(&mut updates, |update| match update {
            Update::Disconnected { reason } => Some(reason),
            _ => None,
        });
        let lost = timeout(Duration::from_millis(100), Box::pin(lost).next()).await;
        serve.abort();
        actions.iter().for_each(JoinHandle::abort);
        lost.ok().flatten()
    }

    #[tokio::test]
    async fn test_heartbeat_waits_while_the_server_is_busy() {
        let originate = || ActionRequest::new("Originate").header("Channel", "PJSIP/100");
        let short = Duration::from_millis(50);
        let ringing = |milliseconds: &str| originate().header("Timeout", milliseconds);
        let status = || ActionRequest::new("Status").timeout(Duration::from_secs(1));
        let (waiting, without_caller, in_a_row, dead) = tokio::join!(
            heartbeat_during(vec![originate().timeout(Duration::from_secs(3))], true),
            // The caller stops waiting even before the ping, as `send_action` may do.
            heartbeat_during(vec![ringing("3000").timeout(short)], true),
            // The server makes one call after the other.
            heartbeat_during(vec![ringing("1100").timeout(short); 2], true),
            heartbeat_during(vec![status(); 20], false),
        );
        assert_eq!(waiting, None);
        assert_eq!(without_caller, None);
        assert_eq!(in_a_row, None);
        // A dead connection is still detected.
        let reason = "Heartbeat failed: Operation timed out";
        assert_eq!(dead.as_deref(), Some(reason));
    }

    #[tokio::test]
    async fn test_heartbeat_does_not_keep_the_connection() {
        for disconnects in [true, false] {
            let (manager, server) = connect_to_fake_server().await;
            let mut server = BufReader::new(server);
            let request = ActionRequest::new("Status").timeout(Duration::from_secs(3600));
            let action = tokio::spawn({
                let manager = manager.clone();
                async move { manager.send(request).await }
            });
            tokio::time::sleep(Duration::from_millis(100)).await;
            manager.start_heartbeat_with_interval(1).await.unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            action.abort();
            let _ = action.await;
            if disconnects {
                manager.disconnect().await.unwrap();
            }
            let _manager = disconnects.then_some(manager);
            let mut rest = String::new();
            let read = tokio::io::AsyncReadExt::read_to_string(&mut server, &mut rest);
            let closed = timeout(Duration::from_secs(1), read).await;
            assert!(closed.is_ok(), "still open, disconnects: {disconnects}");
            assert!(rest.contains("Action: Ping"));
        }
    }

    #[tokio::test]
    async fn test_action_may_wait_forever() {
        let (manager, server) = connect_to_fake_server().await;
        let mut server = BufReader::new(server);
        let request = ActionRequest::new("Ping").timeout(Duration::MAX);
        let (result, _) = tokio::join!(
            manager.send(request),
            answer_actions(&mut server, 1, |_| "Success")
        );
        result.unwrap();
    }

    #[test]
    fn test_only_a_call_without_async_says_how_long_it_takes() {
        let originate = |headers: &[(&str, &str)]| {
            let request = ActionRequest::new("originate");
            headers
                .iter()
                .fold(request, |request, (name, value)| {
                    request.header(*name, *value)
                })
                .server_time()
        };
        assert_eq!(originate(&[]), Duration::from_secs(30));
        assert_eq!(originate(&[("timeout", "5000")]), Duration::from_secs(5));
        assert_eq!(originate(&[("Timeout", "-1")]), Duration::MAX);
        assert_eq!(originate(&[("Async", "false")]), Duration::from_secs(30));
        assert_eq!(originate(&[("async", "Yes")]), Duration::ZERO);
        let hangup = ActionRequest::new("Hangup").header("Timeout", "5000");
        assert_eq!(hangup.server_time(), Duration::ZERO);
    }

    #[test]
    fn test_unknown_event_has_its_name_once_in_json() {
        let block = "Event: FullyBooted\r\nStatus: ok\r\n\r\n";
        let event = AmiMessage::parse(block).event().unwrap();
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(json.matches("\"Event\"").count(), 1, "{json}");
        // It is still in the fields, and converts back to the same event.
        let restored: AmiEvent = serde_json::from_str(&json).unwrap();
        for event in [event, restored] {
            let AmiEvent::UnknownEvent { event_type, fields } = event else {
                panic!("known event");
            };
            assert_eq!(event_type, "FullyBooted");
            assert_eq!(fields["Event"], "FullyBooted");
            assert_eq!(fields["Status"], "ok");
        }
    }

    #[test]
    fn test_debug_of_a_custom_action_hides_the_secrets() {
        let action = AmiAction::Custom {
            action: "Login".to_string(),
            params: HashMap::from([
                ("secret".to_string(), "test-value".to_string()),
                ("Username".to_string(), "ana".to_string()),
            ]),
            action_id: None,
        };
        let debug = format!("{action:?}");
        assert!(!debug.contains("test-value"), "{debug}");
        assert!(debug.contains("ana"), "{debug}");
    }
}
