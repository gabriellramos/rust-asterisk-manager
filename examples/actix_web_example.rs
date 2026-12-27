use actix_web::{web, App, HttpResponse, HttpServer, Responder};
use asterisk_manager::{AmiAction, AmiError, AmiEvent, AmiResponse, Manager, ManagerOptions};
use chrono::Local;
use env_logger::{Builder, Env};
use log::{error, info};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio::time::Duration;
use tokio_stream::StreamExt;

const RETRY_LIMIT: usize = 100;
const MAX_EVENT_BUFFER_SIZE: usize = 1000;

#[derive(Clone)]
struct AppState {
    manager: Arc<Mutex<Manager>>,
    events: Arc<Mutex<Vec<AmiEvent>>>,
    manager_options: ManagerOptions,
}

#[derive(Deserialize)]
struct ActionRequest {
    action: String,
    params: Option<std::collections::HashMap<String, String>>,
}

#[derive(Serialize)]
struct ActionResponse {
    result: String,
    response: Option<AmiResponse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Serialize)]
struct CallsResponse {
    calls: Value,
}

async fn get_events(data: web::Data<AppState>) -> impl Responder {
    let events = data.events.lock().await;
    info!("[HTTP] GET /events - returning {} events", events.len());
    HttpResponse::Ok().json(&*events)
}

async fn ensure_manager_connected(app_state: &AppState) -> Result<(), Box<AmiError>> {
    let mut attempts = 0;
    loop {
        let mut manager_guard = app_state.manager.lock().await;
        if manager_guard.is_authenticated().await {
            return Ok(());
        }

        attempts += 1;
        info!("[RECONNECT] Trying to reconnect to AMI... attempt {attempts}");

        match manager_guard
            .connect_and_login(app_state.manager_options.clone())
            .await
        {
            Ok(_) => {
                info!("[RECONNECT] Reconnection successful!");
                return Ok(());
            }
            Err(e) => {
                error!("[RECONNECT] Failed to reconnect: {e}");
                match &e {
                    AmiError::Timeout | AmiError::ConnectionClosed | AmiError::Io(_)
                        if attempts < RETRY_LIMIT =>
                    {
                        info!("[RECONNECT] Retrying in 5 seconds...");
                        drop(manager_guard);
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        continue;
                    }
                    _ => {
                        return Err(Box::new(e));
                    }
                }
            }
        }
    }
}

async fn post_action(data: web::Data<AppState>, req: web::Json<ActionRequest>) -> impl Responder {
    if let Err(e) = ensure_manager_connected(&data).await {
        return HttpResponse::InternalServerError().json(ActionResponse {
            result: "error".into(),
            response: None,
            error: Some(e.to_string()),
        });
    }

    let manager = data.manager.lock().await;
    let action = AmiAction::Custom {
        action: req.action.clone(),
        params: req.params.clone().unwrap_or_default(),
        action_id: None,
    };

    match manager.send_action(action).await {
        Ok(resp) => HttpResponse::Ok().json(ActionResponse {
            result: "ok".into(),
            response: Some(resp),
            error: None,
        }),
        Err(e) => HttpResponse::InternalServerError().json(ActionResponse {
            result: "error".into(),
            response: None,
            error: Some(e.to_string()),
        }),
    }
}

/// The channels that exist now. `send_action` waits for the whole list, so its events
/// are already in the response.
async fn get_calls(data: web::Data<AppState>) -> impl Responder {
    info!("[HTTP] GET /calls - requesting list of active calls");

    if let Err(e) = ensure_manager_connected(&data).await {
        return HttpResponse::InternalServerError().body(format!("Error reconnecting: {e}"));
    }

    let manager = data.manager.lock().await;
    let action = AmiAction::Custom {
        action: "CoreShowChannels".to_string(),
        params: std::collections::HashMap::new(),
        action_id: None,
    };

    match manager.send_action(action).await {
        Ok(mut resp) if resp.response.eq_ignore_ascii_case("Success") => {
            let calls = resp.fields.remove("CollectedEvents");
            let calls = calls.unwrap_or_else(|| Value::Array(Vec::new()));
            HttpResponse::Ok().json(CallsResponse { calls })
        }
        Ok(resp) => {
            let err_msg = format!("CoreShowChannels action failed with response: {resp:?}");
            error!("[HTTP] GET /calls - {err_msg}");
            HttpResponse::InternalServerError().body(err_msg)
        }
        Err(e) => {
            let err_msg = format!("Error sending CoreShowChannels action: {e}");
            error!("[HTTP] GET /calls - {err_msg}");
            HttpResponse::InternalServerError().body(err_msg)
        }
    }
}

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    dotenv::dotenv().ok();
    // Optional AMI connection environment variables (.env or exported):
    //   AMI_HOST=localhost
    //   AMI_PORT=5038
    //   AMI_USERNAME=admin
    //   AMI_PASSWORD=password
    // Defaults below are applied when variables are missing.

    Builder::from_env(Env::new().default_filter_or("info"))
        .format(|buf, record| {
            let ts = Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
            writeln!(
                buf,
                "[{} {} {}] {}",
                ts,
                record.level(),
                record.target(),
                record.args()
            )
        })
        .init();

    let options = ManagerOptions {
        port: std::env::var("AMI_PORT")
            .unwrap_or_else(|_| "5038".to_string())
            .parse()
            .unwrap_or(5038),
        host: std::env::var("AMI_HOST").unwrap_or_else(|_| "localhost".to_string()),
        username: std::env::var("AMI_USERNAME").unwrap_or_else(|_| "admin".to_string()),
        password: std::env::var("AMI_PASSWORD").unwrap_or_else(|_| "password".to_string()),
        events: true,
    };

    let mut initial_manager = Manager::new();

    if let Err(e) = initial_manager.connect_and_login(options.clone()).await {
        error!("Failed to connect to AMI on startup: {e}. The application will run, but will try to reconnect on first action.");
    }

    let app_state = AppState {
        manager: Arc::new(Mutex::new(initial_manager)),
        events: Arc::new(Mutex::new(Vec::new())),
        manager_options: options,
    };

    //==================================================================================//
    // EVENT COLLECTION TASK - RESILIENT LOGIC
    //==================================================================================//
    let app_state_for_task = app_state.clone();
    tokio::spawn(async move {
        loop {
            info!("[EVENT_TASK] Starting event collection cycle...");

            if let Err(e) = ensure_manager_connected(&app_state_for_task).await {
                error!("[EVENT_TASK] Failed to ensure manager connection: {e}. Retrying in 5s...");
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }

            let manager = app_state_for_task.manager.lock().await.clone();
            let mut event_stream = manager.all_events_stream().await;
            info!("[EVENT_TASK] Connected and subscribed to event stream.");

            while let Some(event_result) = event_stream.next().await {
                match event_result {
                    // The stream does not end: it goes on after the next login.
                    Ok(AmiEvent::InternalConnectionLost { error }) => {
                        error!("[EVENT_TASK] Connection lost: {error}");
                        break;
                    }
                    Ok(event) => {
                        info!("[AMI_EVENT] Received: {event:?}");
                        let mut evs = app_state_for_task.events.lock().await;
                        evs.push(event);

                        let len = evs.len();
                        if len > MAX_EVENT_BUFFER_SIZE {
                            let amount_to_drain = len - MAX_EVENT_BUFFER_SIZE;
                            info!(
                                "[EVENT_TASK] Event limit reached, discarding {amount_to_drain} old events."
                            );
                            evs.drain(0..amount_to_drain);
                        }
                    }
                    Err(e) => {
                        error!("[EVENT_TASK] Error receiving event from stream: {e:?}. Restarting cycle.");
                        break;
                    }
                }
            }

            info!("[EVENT_TASK] Event stream ended or was broken. Restarting collection cycle in 2 seconds...");
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });

    info!("Actix Web server running at http://0.0.0.0:8080");
    HttpServer::new(move || {
        App::new()
            .app_data(web::Data::new(app_state.clone()))
            .route("/events", web::get().to(get_events))
            .route("/action", web::post().to(post_action))
            .route("/calls", web::get().to(get_calls))
    })
    .bind(("0.0.0.0", 8080))?
    .run()
    .await
}
