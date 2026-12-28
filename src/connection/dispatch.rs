use super::InnerManager;
use crate::{AmiError, AmiEvent, AmiMessage, AmiResponse, Update, LOG_TARGET};
use serde::Deserialize;
use serde_json::Value;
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
                                    log::warn!(target: LOG_TARGET, "{}", describe_dropped(&value_msg, &e.to_string()))
                                }
                            }
                        } else if value_msg.get("Event").is_some() {
                            log::trace!(target: LOG_TARGET,
                                "Received delayed event with ActionID {action_id}, broadcasting to event stream"
                            );
                            broadcast_event(&inner, connection_id, &value_msg, block);
                        } else {
                            log::warn!(target: LOG_TARGET, "Received unmatched message with ActionID {action_id}");
                        }
                    } else if value_msg.get("Event").is_some() {
                        broadcast_event(&inner, connection_id, &value_msg, block);
                    } else {
                        log::warn!(target: LOG_TARGET,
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
        log::debug!(target: LOG_TARGET, "Dropped an event of a connection declared lost");
        return;
    }
    if inner.announced_connection == Some(connection_id) {
        inner.send_update(|| Update::Message(AmiMessage::parse(block)));
    }
    match AmiEvent::deserialize(message) {
        Ok(event) => {
            let _ = inner.event_broadcaster.send(event);
        }
        Err(e) => log::warn!(target: LOG_TARGET, "{}", describe_dropped(message, &e.to_string())),
    }
}

/// Describes a message that could not be delivered. Lists the header names but
/// not their values, which can hold phone numbers or secrets.
pub(crate) fn describe_dropped(message: &Value, reason: &str) -> String {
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

pub(crate) fn parse_ami_protocol_message(
    raw_data: &str,
) -> Result<Vec<serde_json::Value>, AmiError> {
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
