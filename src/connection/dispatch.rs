use super::InnerManager;
use crate::{AmiEvent, AmiMessage, AmiResponse, Update, LOG_TARGET};
use serde_json::{Map, Value};
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

pub(crate) fn spawn_dispatcher_task(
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
        while let Some(block) = dispatch_rx.recv().await {
            let message = AmiMessage::parse(&block);
            let fields = message.fields_of(&block);
            let mut inner = inner_arc.lock().await;
            deliver(&mut inner, connection_id, ready_id, message, fields);
        }
    })
}

/// Gives a message to the action that waits for it, or to the streams.
fn deliver(
    inner: &mut InnerManager,
    connection_id: u64,
    ready_id: &str,
    message: AmiMessage,
    fields: Map<String, Value>,
) {
    let is_event = fields.contains_key("Event");
    if let Some(action_id) = fields.get("ActionID").and_then(Value::as_str) {
        // A closed responder means that the caller stopped waiting.
        let key = (connection_id, action_id.to_string());
        let pending = inner.pending_responses.remove(&key);
        let responder = pending.map(|action| action.responder);
        if let Some(responder) = responder.filter(|tx| !tx.is_closed()) {
            let response = AmiResponse::from_fields(fields);
            if key.1 == ready_id && response.is_success() {
                inner.announce_connection(connection_id);
            }
            let _ = responder.send(Ok(response));
            return;
        }
        if !is_event {
            log::warn!(target: LOG_TARGET, "Received unmatched message with ActionID {action_id}");
            return;
        }
        log::trace!(target: LOG_TARGET,
            "Received delayed event with ActionID {action_id}, broadcasting to event stream"
        );
    }
    if is_event {
        broadcast_event(inner, connection_id, message, fields);
    } else if !fields.is_empty() {
        let reason = "no ActionID or Event header";
        log::warn!(target: LOG_TARGET, "{}", describe_dropped(&message, reason));
    }
}

fn broadcast_event(
    inner: &InnerManager,
    connection_id: u64,
    message: AmiMessage,
    fields: Map<String, Value>,
) {
    if connection_id <= inner.lost_connection {
        log::debug!(target: LOG_TARGET, "Dropped an event of a connection declared lost");
        return;
    }
    let event = AmiEvent::from_fields(fields);
    if let Err(e) = &event {
        log::warn!(target: LOG_TARGET, "{}", describe_dropped(&message, &e.to_string()));
    }
    if inner.announced_connection == Some(connection_id) {
        inner.send_update(|| Update::Message(message));
    }
    if let Ok(event) = event {
        let _ = inner.event_broadcaster.send(event);
    }
}

/// Describes a message that could not be delivered. Lists the header names but
/// not their values, which can hold phone numbers or secrets.
pub(crate) fn describe_dropped(message: &AmiMessage, reason: &str) -> String {
    let event = message.get("Event").unwrap_or("none");
    let mut headers = Vec::new();
    for (name, _) in message.headers() {
        if !headers.contains(&name) {
            headers.push(name);
        }
    }
    format!(
        "Dropped AMI message: {reason} (event: {event}, headers: {})",
        headers.join(", ")
    )
}
