use super::Outgoing;
use crate::{AmiError, AmiEvent, AmiResponse, Update};
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::OnceLock;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// How long a ping of the heartbeat may take, when the server is not busy.
const PING_TIMEOUT: Duration = Duration::from_millis(if cfg!(test) { 500 } else { 10_000 });

/// The longest that the heartbeat waits for the actions before its ping. After that,
/// a connection without answers is lost.
const MAX_BUSY_TIME: Duration = Duration::from_secs(300);

/// The state of a manager, which its clones and its tasks share.
pub(crate) struct InnerManager {
    pub(crate) authenticated: bool,
    /// Channel for sending raw AMI messages
    pub(crate) write_tx: Option<mpsc::Sender<Outgoing>>,
    /// Channel for receiving raw AMI messages
    pub(crate) event_broadcaster: broadcast::Sender<AmiEvent>,
    /// Channel for the streams of messages, created for the first one
    pub(crate) update_broadcaster: OnceLock<broadcast::Sender<Update>>,
    pub(crate) buffer_size: usize,
    /// The connection of the last `Update::Connected`, until its
    /// `Update::Disconnected`.
    pub(crate) announced_connection: Option<u64>,
    /// The actions that wait for a response, by their connection and `ActionID`
    pub(crate) pending_responses: HashMap<(u64, String), PendingAction>,
    /// The connections of the lists being received. The other half ends when this
    /// one is dropped, because the connection was lost.
    pub(crate) pending_lists: Vec<(u64, oneshot::Sender<Infallible>)>,
    /// Number of the latest connection. Tasks of older ones must not change the state.
    pub(crate) connection_id: u64,
    /// The last connection to log in, until its loss is reported.
    pub(crate) logged_in_connection: Option<u64>,
    /// The latest connection declared lost. Its events are not broadcast after
    /// that, so `InternalConnectionLost` is always the last one, and slow readers
    /// still find it in the buffer.
    pub(crate) lost_connection: u64,
    /// Heartbeat cancellation token
    pub(crate) heartbeat_token: Option<CancellationToken>,
    /// Watchdog cancellation token
    pub(crate) watchdog_token: Option<CancellationToken>,
    /// Unique identifier for this manager instance (for logging)
    pub(crate) instance_id: String,
}

pub(crate) struct PendingAction {
    pub(crate) responder: oneshot::Sender<Result<AmiResponse, AmiError>>,
    /// Until when the server may be busy with it, also if its caller has stopped
    /// waiting.
    pub(crate) busy_until: Instant,
    /// When the server ends the actions that say how long they take, up to this one.
    /// It handles them one after the other.
    pub(crate) ends_at: Instant,
}

impl PendingAction {
    pub(crate) fn is_over(&self) -> bool {
        self.responder.is_closed() && self.busy_until <= Instant::now()
    }
}

impl InnerManager {
    /// How long a ping may take. The server handles one action at a time in each
    /// connection, so the ping waits for the ones that were sent before.
    pub(crate) fn ping_timeout(&self) -> Duration {
        let pending = self.pending_responses.iter();
        let busy = pending
            .filter(|((id, _), _)| *id == self.connection_id)
            .map(|(_, action)| action.busy_until.saturating_duration_since(Instant::now()));
        busy.max().unwrap_or_default() + PING_TIMEOUT
    }

    /// Adds an action to the ones that wait for a response of the current connection.
    pub(crate) fn add_pending_action(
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
    pub(crate) fn fail_pending_responses(&mut self, connection_id: u64) {
        let pending = std::mem::take(&mut self.pending_responses);
        for ((id, action_id), action) in pending {
            if id == connection_id {
                let _ = action.responder.send(Err(AmiError::ConnectionClosed));
            } else {
                self.pending_responses.insert((id, action_id), action);
            }
        }
    }

    pub(crate) fn send_update(&self, update: impl FnOnce() -> Update) {
        let channel = self.update_broadcaster.get();
        if let Some(channel) = channel.filter(|channel| channel.receiver_count() > 0) {
            let _ = channel.send(update());
        }
    }

    /// Tells the streams of messages about a login, before the messages that follow.
    pub(crate) fn announce_connection(&mut self, connection_id: u64) {
        if connection_id > self.lost_connection {
            self.announce_loss("Replaced by another login");
            self.announced_connection = Some(connection_id);
            // Already true for the reader of the update.
            self.authenticated |= connection_id == self.connection_id && self.write_tx.is_some();
            self.send_update(|| Update::Connected);
        }
    }

    pub(crate) fn announce_loss(&mut self, reason: &str) {
        if self.announced_connection.take().is_some() {
            let reason = reason.to_string();
            self.send_update(|| Update::Disconnected { reason });
        }
    }
}
