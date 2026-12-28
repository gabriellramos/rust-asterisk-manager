use crate::backoff::Backoff;
use crate::{AmiError, Manager, ManagerOptions, Update, LOG_TARGET};
use tokio::time::Duration;

impl Manager {
    pub async fn start_watchdog(&self, options: ManagerOptions) -> Result<(), AmiError> {
        let instance_id = self.inner.lock().await.instance_id.clone();
        log::debug!(target: LOG_TARGET,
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
            log::debug!(target: LOG_TARGET,
                "[{instance_id}] Cancelling existing watchdog task before starting a new one"
            );
            token.cancel();
        }

        let token = self.in_use.stop.child_token();
        inner.watchdog_token = Some(token.clone());

        log::debug!(target: LOG_TARGET,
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
            log::debug!(target: LOG_TARGET,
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
                        log::debug!(target: LOG_TARGET, "[{instance_id}] Watchdog task cancelled by token");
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
                            log::debug!(target: LOG_TARGET,
                                "[{}] Watchdog attempting reconnection to '{}'@{}:{}...",
                                instance_id,
                                options.username, options.host, options.port
                            );
                            match manager.connect(options.clone(), &token).await {
                                Ok(_) => {
                                    failures = 0;
                                    log::info!(target: LOG_TARGET,
                                        "[{}] Watchdog reconnection successful to '{}'@{}:{}",
                                        instance_id,
                                        options.username, options.host, options.port
                                    );
                                }
                                Err(e) => {
                                    log::debug!(target: LOG_TARGET,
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
                                        log::error!(target: LOG_TARGET,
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
                            log::trace!(target: LOG_TARGET, "[{instance_id}] Watchdog tick: already authenticated; no action taken");
                        }
                    }
                }
            }
        });

        Ok(())
    }
}
