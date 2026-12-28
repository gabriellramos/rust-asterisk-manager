use crate::{ActionRequest, AmiError, Manager, SendError, LOG_TARGET};
use tokio::time::{Duration, MissedTickBehavior};

impl Manager {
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
            log::debug!(target: LOG_TARGET, "[{instance_id}] Cancelling existing heartbeat task");
            token.cancel();
        }

        let token = self.in_use.stop.child_token();
        inner.heartbeat_token = Some(token.clone());

        log::debug!(target: LOG_TARGET, "[{instance_id}] Starting heartbeat task (interval={interval_secs}s)");

        let manager = self.downgrade();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(interval_secs.max(1)));
            // Does not make up for the pings missed while the server was busy.
            interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
            log::debug!(target: LOG_TARGET, "[{instance_id}] Heartbeat task started");
            loop {
                tokio::select! {
                    _ = token.cancelled() => {
                        log::debug!(target: LOG_TARGET, "[{instance_id}] Heartbeat task cancelled");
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
                                    log::debug!(target: LOG_TARGET, "[{instance_id}] Heartbeat ping successful");
                                }
                                Err(e) => {
                                    let e = AmiError::from(e);
                                    log::warn!(target: LOG_TARGET, "[{instance_id}] Heartbeat ping failed: {e}");
                                    // Keep running: the watchdog may reconnect.
                                    manager
                                        .connection_lost(connection_id, format!("Heartbeat failed: {e}"))
                                        .await;
                                }
                            }
                        } else {
                            log::trace!(target: LOG_TARGET, "[{instance_id}] Heartbeat tick: not authenticated, skipping ping");
                        }
                    }
                }
            }
        });

        Ok(())
    }
}
