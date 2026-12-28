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
mod tests;
