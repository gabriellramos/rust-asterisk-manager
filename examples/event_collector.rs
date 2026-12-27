//! A complete collector: receives the events of one Asterisk server and publishes
//! them as JSON lines, ready for a message broker. Run one for each server.
//!
//! ```sh
//! AMI_HOST=127.0.0.1 AMI_USERNAME=admin AMI_PASSWORD=secret \
//!     cargo run --example event_collector
//! curl -i http://127.0.0.1:8080
//! ```
//!
//! Each event has an `id`, the same in every collector of a server, so that the
//! consumers can ignore duplicates. It needs `timestampevents = yes` in `manager.conf`,
//! and the same `AMI_SERVER` in those collectors. The messages without an `id` belong
//! to a connection: `FullyBooted`, after a login, and the answers to the queries of the
//! current state, which have an `ActionID` and replace what the consumers had.
//!
//! Other variables: `AMI_SERVER`, a fixed name for the server (`AMI_HOST`),
//! `AMI_PORT` (5038), `AMI_BUFFER_SIZE` (2048), `HEALTH_ADDRESS`
//! (127.0.0.1:8080), and `EXCLUDED_EVENTS`, such as `VarSet,RTCPSent`, for a user
//! with the `system` class in the `write` option of `manager.conf`.

use asterisk_manager::resilient::{Backoff, ResilientBuilder, ResilientOptions};
use asterisk_manager::{ActionRequest, AmiMessage, EventFilter, Manager, ManagerOptions, Update};
use serde_json::{json, Value};
use std::env;
use std::error::Error;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_stream::StreamExt;
use uuid::Uuid;

/// What the health check shows.
#[derive(Default)]
struct Status {
    connected: AtomicBool,
    connections: AtomicU64,
    received: AtomicU64,
    missed: AtomicU64,
}

fn variable<T: std::str::FromStr>(name: &str, default: &str) -> Result<T, String> {
    let value = env::var(name).unwrap_or_else(|_| default.to_string());
    value.parse().map_err(|_| format!("{name} is not valid"))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    env_logger::init_from_env(env_logger::Env::default().default_filter_or("info"));
    let host: String = variable("AMI_HOST", "127.0.0.1")?;
    let server: String = variable("AMI_SERVER", &host)?;
    let options = ResilientOptions {
        manager_options: ManagerOptions {
            host,
            port: variable("AMI_PORT", "5038")?,
            username: env::var("AMI_USERNAME").map_err(|_| "AMI_USERNAME is not set")?,
            password: env::var("AMI_PASSWORD").map_err(|_| "AMI_PASSWORD is not set")?,
            events: true,
        },
        buffer_size: variable("AMI_BUFFER_SIZE", "2048")?,
        ..Default::default()
    };
    let backoff = Backoff::new(Duration::from_millis(500), Duration::from_secs(30));
    let mut builder = ResilientBuilder::new(options).backoff(backoff);
    if let Ok(names) = env::var("EXCLUDED_EVENTS") {
        let names: Vec<_> = names
            .split(',')
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .collect();
        if !names.is_empty() {
            builder = builder.event_filter(EventFilter::except(names));
        }
    }

    let status = Arc::new(Status::default());
    let listener =
        TcpListener::bind(variable::<String>("HEALTH_ADDRESS", "127.0.0.1:8080")?).await?;
    tokio::spawn(serve_health(listener, status.clone()));

    // The first connection is tried only once: let the container restart.
    let (manager, mut updates) = builder.connect_with_messages().await?;
    let query = Arc::new(Notify::new());
    tokio::spawn(query_state(manager.clone(), query.clone()));

    let mut stop = pin!(stop_signal());
    loop {
        let update = tokio::select! {
            _ = &mut stop => break,
            Some(update) = updates.next() => update,
        };
        match update {
            Update::Connected => {
                status.connected.store(true, Relaxed);
                status.connections.fetch_add(1, Relaxed);
                query.notify_one();
            }
            Update::Message(message) => {
                status.received.fetch_add(1, Relaxed);
                publish(record(&server, &message)?).await;
            }
            Update::Disconnected { reason, .. } => {
                status.connected.store(false, Relaxed);
                log::warn!("disconnected: {reason}");
            }
            Update::Missed(count) => {
                status.missed.fetch_add(count, Relaxed);
                log::error!("{count} updates lost: publishing is too slow");
                // One of them may be about the connection.
                status
                    .connected
                    .store(manager.is_authenticated().await, Relaxed);
                query.notify_one();
            }
            Update::GaveUp { reason, .. } => return Err(reason.into()),
            _ => {}
        }
    }
    log::info!("stopping");
    manager.disconnect().await?;
    Ok(())
}

/// `docker stop` sends SIGTERM.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut terminate = signal(SignalKind::terminate()).expect("cannot handle SIGTERM");
        tokio::select! {
            _ = terminate.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

/// Asks for what may have changed, when it is told to. The answers also arrive in the
/// stream, as `CoreShowChannel`, `QueueMember` and other messages, so there is nothing
/// else to publish.
///
/// It runs in its own task, to not stop the stream. There is only one, and it waits
/// between queries: they cause more messages, which would make a slow collector lose
/// even more.
async fn query_state(manager: Manager, query: Arc<Notify>) {
    loop {
        query.notified().await;
        for action in ["CoreShowChannels", "QueueStatus"] {
            if let Err(error) = manager.send(ActionRequest::new(action)).await {
                log::warn!("{action} failed: {error}");
            }
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

/// The message with every header in order, `[["Event","Hangup"],["Cause","16"],...]`,
/// its ID, and a key for the call, so that a broker keeps its events in order. A call
/// can get another key when it is transferred or joined with another one.
fn record(server: &str, message: &AmiMessage) -> serde_json::Result<Value> {
    let body = serde_json::to_string(message)?;
    // The server writes the time once, so all the connections receive the same.
    let id = message
        .get("Timestamp")
        .map(|_| Uuid::new_v5(&Uuid::NAMESPACE_OID, format!("{server}{body}").as_bytes()));
    let call = ["Linkedid", "DestLinkedid", "Uniqueid"]
        .into_iter()
        .find_map(|name| message.get(name));
    Ok(json!({
        "id": id.map(|id| id.to_string()),
        "key": format!("{server}/{}", call.unwrap_or_default()),
        "message": message,
    }))
}

/// Replace this with your message broker.
async fn publish(record: Value) {
    println!("{record}");
}

/// Answers any HTTP request with the counters, and with 503 while disconnected.
async fn serve_health(listener: TcpListener, status: Arc<Status>) {
    loop {
        let Ok((mut client, _)) = listener.accept().await else {
            // For example, too many open files.
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        };
        let connected = status.connected.load(Relaxed);
        let body = format!(
            "connected {}\nconnections {}\nreceived {}\nmissed {}\n",
            u8::from(connected),
            status.connections.load(Relaxed),
            status.received.load(Relaxed),
            status.missed.load(Relaxed),
        );
        let code = if connected {
            "200 OK"
        } else {
            "503 Service Unavailable"
        };
        let response = format!(
            "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        tokio::spawn(async move {
            let mut buffer = [0; 1024];
            let request = client.read(&mut buffer);
            let _ = tokio::time::timeout(Duration::from_secs(2), request).await;
            let _ = client.write_all(response.as_bytes()).await;
        });
    }
}
