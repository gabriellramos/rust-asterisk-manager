//! A web server that uses one resilient connection to receive events and to send
//! actions. See `RESILIENT_EXAMPLE.md`.

use actix_web::{web, App, HttpResponse, HttpServer, Responder};
use asterisk_manager::resilient::{Backoff, ResilientBuilder, ResilientOptions};
use asterisk_manager::{ActionRequest, AmiMessage, Manager, ManagerOptions, SendError, Update};
use serde::Deserialize;
use serde_json::json;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_stream::StreamExt;

const MAX_MESSAGES: usize = 1000;

struct AppState {
    // `Manager` is made to be shared: it needs no lock.
    manager: Manager,
    messages: Mutex<VecDeque<AmiMessage>>,
    connected: AtomicBool,
    connections: AtomicU64,
    losses: AtomicU64,
    missed: AtomicU64,
}

#[derive(Deserialize)]
struct ActionBody {
    action: String,
    /// A list of pairs, so that a header can repeat.
    #[serde(default)]
    headers: Vec<(String, String)>,
}

/// The last events, the newest first.
async fn get_events(state: web::Data<AppState>) -> impl Responder {
    let messages = state.messages.lock().unwrap();
    HttpResponse::Ok().json(messages.iter().rev().collect::<Vec<_>>())
}

async fn post_action(state: web::Data<AppState>, body: web::Json<ActionBody>) -> impl Responder {
    let ActionBody { action, headers } = body.into_inner();
    let request = headers
        .into_iter()
        .fold(ActionRequest::new(action), |request, (name, value)| {
            request.header(name, value)
        });
    match state.manager.send(request).await {
        Ok(response) => HttpResponse::Ok().json(response),
        Err(error) => error_response(error),
    }
}

/// The channels that exist now. `send` waits for the whole list.
async fn get_calls(state: web::Data<AppState>) -> impl Responder {
    let request = ActionRequest::new("CoreShowChannels");
    match state.manager.send(request).await {
        Ok(mut response) => {
            let calls = response.fields.remove("CollectedEvents");
            HttpResponse::Ok().json(json!({ "calls": calls.unwrap_or_else(|| json!([])) }))
        }
        Err(error) => error_response(error),
    }
}

fn error_response(error: SendError) -> HttpResponse {
    let body = json!({ "error": error.to_string() });
    match error {
        SendError::Refused(_) => HttpResponse::BadRequest().json(body),
        // The server did not get it: the client can try again.
        SendError::NotSent(_) => HttpResponse::ServiceUnavailable().json(body),
        _ => HttpResponse::BadGateway().json(body),
    }
}

async fn get_health(state: web::Data<AppState>) -> impl Responder {
    let connected = state.connected.load(Ordering::Relaxed);
    let body = json!({
        "connected": connected,
        "connections": state.connections.load(Ordering::Relaxed),
        "losses": state.losses.load(Ordering::Relaxed),
        "missed": state.missed.load(Ordering::Relaxed),
    });
    match connected {
        true => HttpResponse::Ok().json(body),
        false => HttpResponse::ServiceUnavailable().json(body),
    }
}

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

fn number<T: std::str::FromStr>(name: &str, default: &str) -> T {
    let value = env_or(name, default).parse().ok();
    value.unwrap_or_else(|| panic!("{name} is not a valid number"))
}

#[actix_web::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenv::dotenv().ok();
    env_logger::init_from_env(env_logger::Env::new().default_filter_or("info"));

    let options = ResilientOptions {
        manager_options: ManagerOptions {
            port: number("AMI_PORT", "5038"),
            host: env_or("AMI_HOST", "localhost"),
            username: env_or("AMI_USERNAME", "admin"),
            password: env_or("AMI_PASSWORD", "password"),
            events: true,
        },
        heartbeat_interval: number("AMI_HEARTBEAT_INTERVAL", "30"),
        ..Default::default()
    };
    let builder = ResilientBuilder::new(options).backoff(Backoff::default());

    // It reconnects by itself after this first connection.
    let (manager, mut updates) = loop {
        match builder.connect_with_messages().await {
            Ok(connected) => break connected,
            Err(error) => log::error!("cannot connect: {error}"),
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    };

    let state = Arc::new(AppState {
        manager,
        messages: Mutex::default(),
        connected: AtomicBool::new(false),
        connections: AtomicU64::new(0),
        losses: AtomicU64::new(0),
        missed: AtomicU64::new(0),
    });

    let reader = state.clone();
    tokio::spawn(async move {
        while let Some(update) = updates.next().await {
            match update {
                Update::Connected => {
                    log::info!("connected");
                    reader.connected.store(true, Ordering::Relaxed);
                    reader.connections.fetch_add(1, Ordering::Relaxed);
                }
                Update::Message(message) => {
                    let mut messages = reader.messages.lock().unwrap();
                    if messages.len() == MAX_MESSAGES {
                        messages.pop_front();
                    }
                    messages.push_back(message);
                }
                Update::Disconnected { reason, .. } => {
                    log::warn!("disconnected: {reason}");
                    reader.connected.store(false, Ordering::Relaxed);
                    reader.losses.fetch_add(1, Ordering::Relaxed);
                }
                Update::Missed(count) => {
                    log::error!("{count} updates lost");
                    reader.missed.fetch_add(count, Ordering::Relaxed);
                }
                _ => {}
            }
        }
    });

    let address = env_or("HTTP_ADDRESS", "127.0.0.1:8080");
    log::info!("listening on http://{address}");
    HttpServer::new(move || {
        App::new()
            .app_data(web::Data::from(state.clone()))
            .route("/events", web::get().to(get_events))
            .route("/action", web::post().to(post_action))
            .route("/calls", web::get().to(get_calls))
            .route("/health", web::get().to(get_health))
    })
    .bind(address)?
    .run()
    .await?;
    Ok(())
}
