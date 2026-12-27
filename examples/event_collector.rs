//! A complete collector: receives the events of one Asterisk server and publishes
//! them as JSON lines, ready for a message broker. Run one for each server.
//!
//! ```sh
//! AMI_HOST=127.0.0.1 AMI_USERNAME=admin AMI_PASSWORD=secret \
//!     cargo run --example event_collector
//! curl -i http://127.0.0.1:8080
//! ```
//!
//! Other variables: `AMI_PORT` (5038), `AMI_BUFFER_SIZE` (2048), `HEALTH_ADDRESS`
//! (127.0.0.1:8080), and `EXCLUDED_EVENTS`, such as `VarSet,RTCPSent`, for a user
//! with the `system` class in the `write` option of `manager.conf`.

use asterisk_manager::resilient::{Backoff, ResilientBuilder, ResilientOptions};
use asterisk_manager::{ActionRequest, EventFilter, Manager, ManagerOptions, Update};
use std::env;
use std::error::Error;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_stream::StreamExt;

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
    env_logger::init();
    let options = ResilientOptions {
        manager_options: ManagerOptions {
            host: variable("AMI_HOST", "127.0.0.1")?,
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
        builder = builder.event_filter(EventFilter::except(names.split(',')));
    }

    let status = Arc::new(Status::default());
    let listener =
        TcpListener::bind(variable::<String>("HEALTH_ADDRESS", "127.0.0.1:8080")?).await?;
    tokio::spawn(serve_health(listener, status.clone()));

    // The first connection is tried only once: let the container restart.
    let (manager, mut updates) = builder.connect_with_messages().await?;
    while let Some(update) = updates.next().await {
        match update {
            Update::Connected => {
                status.connected.store(true, Relaxed);
                status.connections.fetch_add(1, Relaxed);
                tokio::spawn(query_state(manager.clone()));
            }
            Update::Message(message) => {
                status.received.fetch_add(1, Relaxed);
                publish(serde_json::to_string(&message)?).await;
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
                tokio::spawn(query_state(manager.clone()));
            }
            Update::GaveUp { reason, .. } => return Err(reason.into()),
            _ => {}
        }
    }
    Ok(())
}

/// Asks for what may have changed without a connection. The answers also arrive in
/// the stream, as `CoreShowChannel`, `QueueMember` and other messages, so there is
/// nothing else to publish. Runs in its own task, to not stop the stream.
async fn query_state(manager: Manager) {
    for action in ["CoreShowChannels", "QueueStatus"] {
        if let Err(error) = manager.send(ActionRequest::new(action)).await {
            log::warn!("{action} failed: {error}");
        }
    }
}

/// Replace this with your message broker. The order of the headers and the repeated
/// ones are kept: `[["Event","Hangup"],["Channel","PJSIP/100-00000001"],...]`.
async fn publish(message: String) {
    println!("{message}");
}

/// Answers any HTTP request with the counters, and with 503 while disconnected.
async fn serve_health(listener: TcpListener, status: Arc<Status>) {
    while let Ok((mut client, _)) = listener.accept().await {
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
