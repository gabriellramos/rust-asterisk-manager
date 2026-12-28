//! Tests that need the inside of the crate, by theme. This file has what they share.

use crate::connection::*;
use crate::manager::LOGIN_ID;
use crate::*;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio::task::JoinHandle;
use tokio::time::{timeout, Duration, Instant};
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::{Stream, StreamExt};
use tokio_util::sync::CancellationToken;

mod actions;
mod dispatch;
mod login;
mod streams;
mod tasks;
mod types;

/// What the parser finds in a message.
fn fields(block: &str) -> Value {
    Value::Object(AmiMessage::parse(block).fields())
}

fn serialize_ami_action(action: &AmiAction) -> Result<String, AmiError> {
    let (message, _) = ActionRequest::from(action.clone()).serialize()?;
    Ok(message)
}

fn pending(responder: oneshot::Sender<Result<AmiResponse, AmiError>>) -> PendingAction {
    PendingAction {
        responder,
        busy_until: Instant::now() + Duration::from_secs(10),
        ends_at: Instant::now(),
    }
}

fn spawn_test_dispatcher(inner: Arc<Mutex<InnerManager>>) -> mpsc::Sender<String> {
    let (dispatch_tx, dispatch_rx) = mpsc::channel::<String>(64);
    // The one whose messages it delivers.
    inner.try_lock().unwrap().connection_id = 1;
    spawn_dispatcher_task(inner, 1, LOGIN_ID, dispatch_rx, CancellationToken::new());
    dispatch_tx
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
    let (login, server) = tokio::join!(manager.connect_and_login(options), accept_login(&listener));
    login.unwrap();
    (manager, server)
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

/// Reads `count` actions, or until the end, and answers each with `respond`,
/// which receives its text without the `ActionID`. Returns the actions.
/// The next action, with `|` as line breaks, and its `ActionID` with its line break. `None` if
/// the connection was closed.
pub(crate) async fn read_action(server: &mut BufReader<TcpStream>) -> Option<(String, String)> {
    let mut action = String::new();
    let mut id = String::new();
    loop {
        let mut line = String::new();
        let read = timeout(Duration::from_secs(2), server.read_line(&mut line));
        if read.await.expect("no action").unwrap() == 0 {
            return None;
        }
        match line.strip_prefix("ActionID: ") {
            _ if line == "\r\n" => return Some((action, id)),
            Some(value) => id = value.to_string(),
            None => action.push_str(&line.replace("\r\n", "|")),
        }
    }
}

pub(crate) async fn answer_actions(
    server: &mut BufReader<TcpStream>,
    count: usize,
    respond: impl Fn(&str) -> &'static str,
) -> Vec<String> {
    let mut actions = Vec::new();
    while actions.len() < count {
        let Some((action, id)) = read_action(server).await else {
            break;
        };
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

#[test]
fn test_every_log_call_has_a_fixed_target() {
    fn check(folder: &std::path::Path) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                check(&path);
            } else if !path.ends_with("resilient.rs") {
                let code = std::fs::read_to_string(&path).unwrap();
                for level in ["trace", "debug", "info", "warn", "error"] {
                    for call in code.split(&format!("log::{level}!(")).skip(1) {
                        let has_target = call.trim_start().starts_with("target: LOG_TARGET");
                        assert!(has_target, "{level} in {path:?}");
                    }
                }
            }
        }
    }
    check(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
}
