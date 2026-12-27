#![allow(clippy::result_large_err)]

//! Resilient AMI connection module
//!
//! This module provides resilient connection management for Asterisk AMI,
//! including automatic reconnection, heartbeat monitoring, and infinite event streams.
//!
//! # Example Usage
//!
//! ```rust,no_run
//! use asterisk_manager::resilient::{ResilientOptions, connect_resilient, infinite_events_stream};
//! use asterisk_manager::ManagerOptions;
//! use tokio_stream::StreamExt;
//!
//! #[tokio::main]
//! async fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let resilient_options = ResilientOptions {
//!         manager_options: ManagerOptions {
//!             port: 5038,
//!             host: "127.0.0.1".to_string(),
//!             username: "admin".to_string(),
//!             password: "password".to_string(),
//!             events: true,
//!         },
//!         buffer_size: 2048,
//!         enable_heartbeat: true,
//!         enable_watchdog: true,
//!         heartbeat_interval: 30,
//!         watchdog_interval: 1,
//!         max_retries: 3,
//!         metrics: None,
//!         cumulative_attempts_counter: None,
//!     };
//!
//!     // Option 1: Connect with resilient features
//!     let manager = connect_resilient(resilient_options.clone()).await?;
//!     
//!     // Option 2: Create an infinite event stream that handles reconnection
//!     let mut event_stream = infinite_events_stream(resilient_options).await?;
//!     
//!     // Pin the stream for polling
//!     tokio::pin!(event_stream);
//!     
//!     while let Some(event_result) = event_stream.next().await {
//!         match event_result {
//!             Ok(event) => println!("Received event: {:?}", event),
//!             Err(e) => println!("Error receiving event: {:?}", e),
//!         }
//!     }
//!     
//!     Ok(())
//! }
//! ```

#[cfg(feature = "tls")]
use crate::TlsOptions;
use crate::{
    AmiError, AmiEvent, Broadcast, EventFilter, Manager, ManagerOptions, Subscription, Update,
};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::{Stream, StreamExt};

/// Fixed delay in seconds between reconnection attempts after exceeding max_retries
const RECONNECTION_DELAY_SECONDS: u64 = 5;

/// Simple metrics for resilient connections (optional instrumentation)
#[derive(Debug, Clone, Default)]
pub struct ResilientMetrics {
    pub reconnection_attempts: Arc<AtomicU64>,
    pub successful_reconnections: Arc<AtomicU64>,
    pub failed_reconnections: Arc<AtomicU64>,
    pub connection_lost_events: Arc<AtomicU64>,
    pub last_reconnection_duration_ms: Arc<AtomicU64>,
}

impl ResilientMetrics {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_reconnection_attempt(&self) {
        self.reconnection_attempts.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_successful_reconnection(&self, duration: Duration) {
        self.successful_reconnections
            .fetch_add(1, Ordering::Relaxed);
        self.last_reconnection_duration_ms
            .store(duration.as_millis() as u64, Ordering::Relaxed);
    }

    pub fn record_failed_reconnection(&self) {
        self.failed_reconnections.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_connection_lost(&self) {
        self.connection_lost_events.fetch_add(1, Ordering::Relaxed);
    }

    /// Get current metrics as a snapshot
    pub fn snapshot(&self) -> (u64, u64, u64, u64, u64) {
        (
            self.reconnection_attempts.load(Ordering::Relaxed),
            self.successful_reconnections.load(Ordering::Relaxed),
            self.failed_reconnections.load(Ordering::Relaxed),
            self.connection_lost_events.load(Ordering::Relaxed),
            self.last_reconnection_duration_ms.load(Ordering::Relaxed),
        )
    }
}

/// Configuration options for resilient AMI connections
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResilientOptions {
    /// Basic connection options
    pub manager_options: ManagerOptions,
    /// Buffer size for event broadcaster (default: 2048)
    pub buffer_size: usize,
    /// Enable heartbeat monitoring (default: true)
    pub enable_heartbeat: bool,
    /// Enable automatic reconnection watchdog (default: true)
    pub enable_watchdog: bool,
    /// Heartbeat interval in seconds (default: 30)
    pub heartbeat_interval: u64,
    /// Watchdog check interval in seconds (default: 1)
    pub watchdog_interval: u64,
    /// Maximum number of immediate reconnection attempts before adding delays.
    /// Retry behavior: first `max_retries` attempts are immediate (no delay),
    /// followed by one delayed attempt, then the counter resets and the cycle repeats.
    /// Default: 3.
    pub max_retries: u32,
    /// Optional metrics collection for monitoring reconnection behavior
    #[serde(skip)]
    pub metrics: Option<ResilientMetrics>,
    /// Global cumulative attempts counter shared across stream instances
    #[serde(skip)]
    pub cumulative_attempts_counter: Option<Arc<AtomicU64>>,
}

impl ResilientOptions {
    /// Create a new ResilientOptions with a shared global cumulative attempts counter.
    /// This ensures that cumulative attempt counts persist across stream recreation.
    pub fn with_global_counter(mut self) -> Self {
        self.cumulative_attempts_counter = Some(Arc::new(AtomicU64::new(0)));
        self
    }
}

impl Default for ResilientOptions {
    fn default() -> Self {
        Self {
            manager_options: ManagerOptions {
                port: 5038,
                host: "127.0.0.1".to_string(),
                username: "admin".to_string(),
                password: "admin".to_string(),
                events: true,
            },
            buffer_size: 2048,
            enable_heartbeat: true,
            enable_watchdog: true,
            heartbeat_interval: 30,
            watchdog_interval: 1,
            max_retries: 3,
            metrics: None,
            cumulative_attempts_counter: None,
        }
    }
}

/// How long to wait before each reconnection attempt.
///
/// The wait doubles after every failure, up to a maximum. Part of it is random,
/// so that clients do not all come back at the same moment when a server
/// restarts. Pass it to [`infinite_events_stream_with_backoff`] or
/// [`connect_resilient_with_backoff`].
///
/// ```rust
/// use asterisk_manager::resilient::Backoff;
/// use std::time::Duration;
///
/// let backoff = Backoff::new(Duration::from_millis(500), Duration::from_secs(30))
///     .max_attempts(20);
/// ```
#[derive(Debug, Clone)]
pub struct Backoff {
    initial: Duration,
    max: Duration,
    max_attempts: Option<u32>,
}

impl Backoff {
    /// Waits about `initial` before the first attempt, and never more than `max`.
    pub fn new(initial: Duration, max: Duration) -> Self {
        Self {
            initial,
            max,
            max_attempts: None,
        }
    }

    /// Gives up after this many failed attempts in a row. There is no limit by default.
    pub fn max_attempts(mut self, attempts: u32) -> Self {
        self.max_attempts = Some(attempts);
        self
    }

    /// The wait after a number of failures: between half and all of the time
    /// that the doubling gives.
    pub(crate) fn delay(&self, failures: u32) -> Duration {
        let full = self
            .initial
            .saturating_mul(2u32.saturating_pow(failures))
            .min(self.max);
        let random = f64::from(uuid::Uuid::new_v4().as_u128() as u32) / f64::from(u32::MAX);
        full.mul_f64(0.5 + random / 2.0)
    }

    pub(crate) fn gives_up_after(&self, failures: u32) -> bool {
        self.max_attempts.is_some_and(|max| failures >= max)
    }
}

impl Default for Backoff {
    /// From one second to one minute, without a limit of attempts.
    fn default() -> Self {
        Self::new(Duration::from_secs(1), Duration::from_secs(60))
    }
}

/// Resilient connections with more settings than [`ResilientOptions`] has.
///
/// ```rust,no_run
/// # async fn example() -> Result<(), asterisk_manager::AmiError> {
/// use asterisk_manager::resilient::{Backoff, ResilientBuilder, ResilientOptions};
///
/// let builder = ResilientBuilder::new(ResilientOptions::default()).backoff(Backoff::default());
/// let manager = builder.connect().await?;
/// let events = builder.events_stream().await?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct ResilientBuilder {
    options: ResilientOptions,
    backoff: Option<Backoff>,
    filter: Option<EventFilter>,
    #[cfg(feature = "tls")]
    tls: Option<TlsOptions>,
}

impl ResilientBuilder {
    pub fn new(options: ResilientOptions) -> Self {
        Self {
            options,
            backoff: None,
            filter: None,
            #[cfg(feature = "tls")]
            tls: None,
        }
    }

    /// Waits longer after each failed reconnection.
    pub fn backoff(mut self, backoff: Backoff) -> Self {
        self.backoff = Some(backoff);
        self
    }

    /// Chooses which events the server sends, also after each reconnection.
    pub fn event_filter(mut self, filter: EventFilter) -> Self {
        self.filter = Some(filter);
        self
    }

    /// Uses TLS in every connection, including the reconnections. Needs the
    /// `tls` feature.
    #[cfg(feature = "tls")]
    pub fn tls(mut self, tls: TlsOptions) -> Self {
        self.tls = Some(tls);
        self
    }

    /// Like [`connect_resilient`], with these settings.
    pub async fn connect(&self) -> Result<Manager, AmiError> {
        let (manager, _) = connect::<AmiEvent>(self).await?;
        Ok(manager)
    }

    /// Like [`infinite_events_stream`], with these settings.
    ///
    /// If the events are read too slowly and do not fit in the buffer, the
    /// oldest ones are lost. The stream then returns
    /// [`AmiError::EventStreamLagged`] with their number, and **goes on**: do not
    /// stop reading at this error. To avoid it, read faster or raise
    /// [`ResilientOptions::buffer_size`].
    pub async fn events_stream(
        &self,
    ) -> Result<impl Stream<Item = Result<AmiEvent, AmiError>>, AmiError> {
        self.infinite_stream().await
    }

    /// An infinite stream of messages as the server sent them, with
    /// [updates](Update) about the connection.
    ///
    /// It reconnects by itself, and only returns an error, and ends, if the
    /// [`Backoff`] has a limit of attempts.
    pub async fn messages_stream(
        &self,
    ) -> Result<impl Stream<Item = Result<Update, AmiError>> + Send, AmiError> {
        self.infinite_stream().await
    }

    /// A manager, and the messages of its connection, to receive events and send
    /// actions without a second connection.
    ///
    /// The manager reconnects by itself, also if [`ResilientOptions::enable_watchdog`]
    /// is off, and the stream goes on with the messages of the new connection. Send
    /// actions after [`Update::Connected`]: in between, they fail.
    ///
    /// Read the stream while you wait for an action, for example in another task.
    /// Otherwise the messages wait in the buffer. The events of a list also come in
    /// the stream.
    ///
    /// The stream does not end by itself. If the [`Backoff`] has a limit of attempts,
    /// the last update is [`Update::GaveUp`]. After
    /// [`disconnect`](Manager::disconnect), it is [`Update::Disconnected`]. The
    /// `max_retries`, `metrics` and `cumulative_attempts_counter` options are not
    /// used.
    ///
    /// ```rust,no_run
    /// # async fn example() -> Result<(), asterisk_manager::AmiError> {
    /// use asterisk_manager::resilient::{ResilientBuilder, ResilientOptions};
    /// use asterisk_manager::{ActionRequest, Update};
    /// use tokio_stream::StreamExt;
    ///
    /// let builder = ResilientBuilder::new(ResilientOptions::default());
    /// let (manager, mut updates) = builder.connect_with_messages().await?;
    /// while let Some(update) = updates.next().await {
    ///     match update {
    ///         Update::Connected => {
    ///             let queues = manager.send(ActionRequest::new("QueueStatus")).await;
    ///             println!("{queues:?}");
    ///         }
    ///         Update::Message(message) => println!("{}", message.name()),
    ///         Update::GaveUp { reason, .. } => return Err(asterisk_manager::AmiError::Other(reason)),
    ///         _ => {}
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn connect_with_messages(
        &self,
    ) -> Result<(Manager, impl Stream<Item = Update> + Send + Unpin), AmiError> {
        let mut builder = self.clone();
        builder.options.enable_watchdog = true;
        let (manager, updates) = connect::<Update>(&builder).await?;
        Ok((manager, updates.into_updates()))
    }

    async fn infinite_stream<T: Broadcast>(
        &self,
    ) -> Result<impl Stream<Item = Result<T, AmiError>> + Send, AmiError> {
        // The stream reconnects with a new manager, so a watchdog would only add
        // a second connection.
        let mut builder = self.clone();
        builder.options.enable_watchdog = false;
        let (manager, items) = connect(&builder).await?;
        Ok(create_infinite_stream(manager, items, builder))
    }
}

/// Connect a manager with resilient features enabled
///
/// This function creates a Manager instance with the specified buffer size,
/// connects it, and optionally starts heartbeat and watchdog monitoring.
pub async fn connect_resilient(options: ResilientOptions) -> Result<Manager, AmiError> {
    ResilientBuilder::new(options).connect().await
}

/// Like [`connect_resilient`], but the watchdog waits longer after each failure.
///
/// If the backoff has a limit of attempts and it is reached, the watchdog stops
/// and the manager stays disconnected: actions fail with
/// [`AmiError::NotConnected`]. The first connection is tried only once.
pub async fn connect_resilient_with_backoff(
    options: ResilientOptions,
    backoff: Backoff,
) -> Result<Manager, AmiError> {
    ResilientBuilder::new(options)
        .backoff(backoff)
        .connect()
        .await
}

/// Also returns a stream that has everything since the login, and the loss of
/// the connection, however early it happens.
async fn connect<T: Broadcast>(
    builder: &ResilientBuilder,
) -> Result<(Manager, Subscription<T>), AmiError> {
    let options = builder.options.clone();
    let mut manager = Manager::new_with_buffer(options.buffer_size);
    if let Some(filter) = &builder.filter {
        manager = manager.with_event_filter(filter.clone());
    }
    #[cfg(feature = "tls")]
    if let Some(tls) = &builder.tls {
        manager = manager.with_tls(tls.clone());
    }
    let instance_id = manager.inner.lock().await.instance_id.clone();

    log::debug!(
        "[{}] Connecting resilient AMI manager to '{}'@{}:{}",
        instance_id,
        options.manager_options.username,
        options.manager_options.host,
        options.manager_options.port
    );

    let items = manager.subscribe().await;
    manager
        .connect_and_login(options.manager_options.clone())
        .await?;

    // Start heartbeat if enabled
    if options.enable_heartbeat {
        log::debug!("[{instance_id}] Starting heartbeat for resilient AMI manager");
        manager
            .start_heartbeat_with_interval(options.heartbeat_interval)
            .await?;
    }

    // Start watchdog if enabled
    if options.enable_watchdog {
        log::debug!("[{instance_id}] Starting watchdog for resilient AMI manager");
        manager
            .spawn_watchdog(
                options.manager_options,
                options.watchdog_interval,
                builder.backoff.clone(),
            )
            .await?;
    }

    log::debug!("[{instance_id}] Resilient AMI manager connected successfully");
    Ok((manager, items))
}

/// Create an infinite events stream that automatically handles reconnection and lag
///
/// Once successfully created, this stream never ends on its own, and reconnects on connection losses.
/// If the events are read too slowly and do not fit in the buffer, the oldest ones are lost, with a
/// warning in the log. To know about it in the application, use [`ResilientBuilder::events_stream`].
/// However, if the initial connection fails, the stream will not be created and an error will be returned.
pub async fn infinite_events_stream(
    options: ResilientOptions,
) -> Result<impl Stream<Item = Result<AmiEvent, AmiError>>, AmiError> {
    let stream = ResilientBuilder::new(options).events_stream().await?;
    Ok(without_lag_errors(stream))
}

/// Like [`infinite_events_stream`], but waits longer after each failure.
///
/// `max_retries` in the options is not used. If the backoff has a limit of
/// attempts and it is reached, the stream returns the last error and ends.
pub async fn infinite_events_stream_with_backoff(
    options: ResilientOptions,
    backoff: Backoff,
) -> Result<impl Stream<Item = Result<AmiEvent, AmiError>>, AmiError> {
    let builder = ResilientBuilder::new(options).backoff(backoff);
    Ok(without_lag_errors(builder.events_stream().await?))
}

/// For the functions that did not report lost events in their first versions:
/// an application may stop reading at the first error.
fn without_lag_errors(
    stream: impl Stream<Item = Result<AmiEvent, AmiError>>,
) -> impl Stream<Item = Result<AmiEvent, AmiError>> {
    stream.filter(|item| !matches!(item, Err(AmiError::EventStreamLagged(_))))
}

fn create_infinite_stream<T: Broadcast>(
    manager: Manager,
    mut items: Subscription<T>,
    builder: ResilientBuilder,
) -> impl Stream<Item = Result<T, AmiError>> + Send {
    async_stream::stream! {
        let options = &builder.options;
        // Generate a unique ID for this stream instance to track lifecycle
        let stream_id = uuid::Uuid::new_v4().to_string()[..8].to_string();
        log::debug!("Creating new resilient stream instance [{}]", stream_id);

        let mut current_manager = manager;
        let mut retry_count = 0;

        // Use global counter if provided, otherwise create a local one
        let cumulative_counter = options.cumulative_attempts_counter
            .clone()
            .unwrap_or_else(|| Arc::new(AtomicU64::new(0)));

        loop {
            loop {
                match items.next().await {
                    Some(Ok(item)) => {
                        // Reset retry count on successful event
                        retry_count = 0;

                        if let Some(reason) = item.loss() {
                            log::warn!("[{stream_id}] AMI connection lost: {reason}");
                            // Record connection lost event in metrics if available
                            if let Some(ref metrics) = options.metrics {
                                metrics.record_connection_lost();
                            }
                            // Connection lost, break to outer loop to reconnect
                            yield Ok(item);
                            break;
                        }
                        yield Ok(item);
                    }
                    Some(Err(BroadcastStreamRecvError::Lagged(count))) => {
                        log::warn!("[{stream_id}] {count} events lost: they are read too slowly for the buffer");
                        // The stream goes on with the oldest event in the buffer.
                        yield T::lagged(count);
                    }
                    None => {
                        // Stream ended, try to reconnect
                        log::debug!("Event stream ended, attempting reconnection");
                        break;
                    }
                }
            }

            // Stops the heartbeat, and closes the connection if it is still open
            let _ = current_manager.disconnect().await;

            // Reconnection attempts with max_retries cycles
            let mut failures = 0;
            'reconnect_loop: loop {
                if let Some(backoff) = &builder.backoff {
                    tokio::time::sleep(backoff.delay(failures)).await;
                }

                // Start timing reconnection attempts
                let reconnection_start = Instant::now();

                // Record attempt in metrics if available
                if let Some(ref metrics) = options.metrics {
                    metrics.record_reconnection_attempt();
                }

                // Attempt reconnection
                retry_count += 1;
                let cumulative_attempts = cumulative_counter.fetch_add(1, Ordering::SeqCst) + 1;

                // Determine delay based on retry_count and max_retries
                let retry_delay = if builder.backoff.is_some() || retry_count <= options.max_retries {
                    0 // Immediate retry for the first max_retries attempts
                } else {
                    RECONNECTION_DELAY_SECONDS // Fixed delay after exceeding max_retries
                };

                // Log attempt info - use DEBUG for library internal logging
                log::debug!(
                    "[{}] Reconnection attempt #{}, cumulative #{}, delay {}s (max_retries={})",
                    stream_id,
                    retry_count,
                    cumulative_attempts,
                    retry_delay,
                    options.max_retries
                );

                // Try to reconnect and log result with attempt number
                log::debug!("[{stream_id}] Attempting to reconnect now (attempt #{retry_count}, cumulative #{cumulative_attempts})");
                match connect(&builder).await {
                    Ok((new_manager, new_items)) => {
                        let reconnection_duration = reconnection_start.elapsed();
                        // Record successful reconnection in metrics
                        if let Some(ref metrics) = options.metrics {
                            metrics.record_successful_reconnection(reconnection_duration);
                        }
                        log::debug!(
                            "[{}] Successfully reconnected to AMI on attempt #{}, cumulative #{} (total time since first failure: {:.1}s)",
                            stream_id,
                            retry_count,
                            cumulative_attempts,
                            reconnection_duration.as_secs_f64()
                        );
                        current_manager = new_manager;
                        items = new_items;
                        retry_count = 0;
                        // Note: we don't reset cumulative_attempts here to track total attempts across all failures
                        break 'reconnect_loop; // Exit reconnection loop, go back to event streaming
                    }
                    Err(e) => {
                        // Record failed reconnection in metrics
                        if let Some(ref metrics) = options.metrics {
                            metrics.record_failed_reconnection();
                        }
                        failures += 1;
                        if builder.backoff.as_ref().is_some_and(|b| b.gives_up_after(failures)) {
                            log::error!("[{stream_id}] Giving up after {failures} reconnection attempts: {e}");
                            yield Err(e);
                            return;
                        }
                        log::debug!(
                            "[{stream_id}] Reconnection attempt #{retry_count} failed: {e}, retrying in {retry_delay} seconds"
                        );

                        // Apply delay if needed
                        if retry_delay > 0 {
                            let sleep_start = std::time::Instant::now();
                            tokio::time::sleep(Duration::from_secs(retry_delay)).await;
                            let sleep_duration = sleep_start.elapsed();
                            log::debug!(
                                "[{}] Retry delay completed after {:.1}s, starting next attempt...",
                                stream_id,
                                sleep_duration.as_secs_f64()
                            );
                        }

                        // Reset retry_count after going through a full cycle (max_retries immediate + 1 delayed attempt)
                        if retry_count > options.max_retries {
                            log::debug!(
                                "[{}] Completed retry cycle ({} immediate + 1 delayed), resetting counter",
                                stream_id,
                                options.max_retries
                            );
                            retry_count = 0;
                        }

                        // Continue the reconnection loop (will loop back to retry)
                        log::trace!("[{stream_id}] Continuing reconnection loop for next attempt");
                    }
                }
            } // End of reconnection loop
        } // End of main event loop
    } // End of async_stream::stream!
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::broadcast::error::RecvError;

    #[test]
    fn test_backoff_doubles_up_to_the_maximum_with_jitter() {
        let backoff = Backoff::new(Duration::from_secs(1), Duration::from_secs(10));
        for (failures, full) in [(0, 1), (1, 2), (2, 4), (3, 8), (4, 10), (u32::MAX, 10)] {
            let full = Duration::from_secs(full);
            let delays: Vec<_> = (0..50).map(|_| backoff.delay(failures)).collect();
            assert!(delays.iter().all(|d| *d >= full / 2 && *d <= full));
            assert!(delays.iter().any(|d| *d != delays[0]), "no jitter");
        }
        assert!(!backoff.gives_up_after(u32::MAX));
        assert!(!backoff.clone().max_attempts(3).gives_up_after(2));
        assert!(backoff.max_attempts(3).gives_up_after(3));
    }

    #[test]
    fn test_resilient_options_default() {
        let opts = ResilientOptions::default();
        assert_eq!(opts.buffer_size, 2048);
        assert!(opts.enable_heartbeat);
        assert!(opts.enable_watchdog);
        assert_eq!(opts.heartbeat_interval, 30);
        assert_eq!(opts.watchdog_interval, 1);
    }

    #[test]
    fn test_resilient_options_clone() {
        let opts = ResilientOptions {
            manager_options: ManagerOptions {
                port: 5038,
                host: "localhost".to_string(),
                username: "test".to_string(),
                password: "test".to_string(),
                events: true,
            },
            buffer_size: 1024,
            enable_heartbeat: false,
            enable_watchdog: false,
            heartbeat_interval: 60,
            watchdog_interval: 2,
            max_retries: 3,
            metrics: None,
            cumulative_attempts_counter: None,
        };
        let opts2 = opts.clone();
        assert_eq!(opts.buffer_size, opts2.buffer_size);
        assert_eq!(opts.enable_heartbeat, opts2.enable_heartbeat);
        assert_eq!(opts.enable_watchdog, opts2.enable_watchdog);
    }

    #[test]
    fn test_resilient_options_serialization() {
        let opts = ResilientOptions::default();

        // Test that it can be serialized and deserialized
        let json = serde_json::to_string(&opts).expect("Failed to serialize");
        let deserialized: ResilientOptions =
            serde_json::from_str(&json).expect("Failed to deserialize");

        assert_eq!(opts.buffer_size, deserialized.buffer_size);
        assert_eq!(opts.enable_heartbeat, deserialized.enable_heartbeat);
        assert_eq!(opts.enable_watchdog, deserialized.enable_watchdog);
        assert_eq!(opts.heartbeat_interval, deserialized.heartbeat_interval);
        assert_eq!(opts.watchdog_interval, deserialized.watchdog_interval);
    }

    #[test]
    fn test_max_retries_behavior() {
        // Test that max_retries is properly included in ResilientOptions
        let opts = ResilientOptions {
            manager_options: ManagerOptions {
                port: 5038,
                host: "test".to_string(),
                username: "test".to_string(),
                password: "test".to_string(),
                events: true,
            },
            buffer_size: 1024,
            enable_heartbeat: false,
            enable_watchdog: false,
            heartbeat_interval: 30,
            watchdog_interval: 1,
            max_retries: 5, // Test custom value
            metrics: None,
            cumulative_attempts_counter: None,
        };

        assert_eq!(opts.max_retries, 5);

        // Test that default is 3
        let default_opts = ResilientOptions::default();
        assert_eq!(default_opts.max_retries, 3);
    }

    #[tokio::test]
    async fn test_connect_resilient_invalid_connection() {
        // Test connect_resilient with invalid connection parameters
        let opts = ResilientOptions {
            manager_options: ManagerOptions {
                port: 65534, // Invalid port
                host: "nonexistent.invalid".to_string(),
                username: "test".to_string(),
                password: "test".to_string(),
                events: true,
            },
            buffer_size: 1024,
            enable_heartbeat: false, // Disable to avoid heartbeat issues
            enable_watchdog: false,  // Disable to avoid watchdog reconnection
            heartbeat_interval: 30,
            watchdog_interval: 1,
            max_retries: 3,
            metrics: None,
            cumulative_attempts_counter: None,
        };

        // Should fail to connect
        let result = connect_resilient(opts).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_infinite_events_stream_creation() {
        // Test that infinite_events_stream can be created with valid options
        let opts = ResilientOptions {
            manager_options: ManagerOptions {
                port: 65535, // Invalid port to test error handling
                host: "nonexistent.invalid".to_string(),
                username: "test".to_string(),
                password: "test".to_string(),
                events: true,
            },
            buffer_size: 1024,
            enable_heartbeat: false,
            enable_watchdog: false,
            heartbeat_interval: 30,
            watchdog_interval: 1,
            max_retries: 3,
            metrics: None,
            cumulative_attempts_counter: None,
        };

        // Should fail to create due to connection failure
        let result = infinite_events_stream(opts).await;
        assert!(result.is_err());
    }

    fn numbered_event(number: u32) -> AmiEvent {
        AmiEvent::UnknownEvent {
            event_type: number.to_string(),
            fields: Default::default(),
        }
    }

    /// Reads a stream only after `events`, which do not fit in its buffer of 4.
    async fn read_late(
        events: impl IntoIterator<Item = AmiEvent>,
    ) -> impl Stream<Item = Result<AmiEvent, AmiError>> {
        let manager = Manager::new_with_buffer(4);
        let broadcaster = manager.inner.lock().await.event_broadcaster.clone();
        let builder = ResilientBuilder::new(ResilientOptions::default());
        let stream = create_infinite_stream(manager.clone(), manager.subscribe().await, builder);
        for event in events {
            broadcaster.send(event).unwrap();
        }
        stream
    }

    async fn next(
        stream: &mut (impl Stream<Item = Result<AmiEvent, AmiError>> + Unpin),
    ) -> Result<AmiEvent, AmiError> {
        let item = tokio::time::timeout(Duration::from_secs(1), stream.next()).await;
        item.expect("nothing to read").expect("stream ended")
    }

    #[tokio::test]
    async fn test_slow_reader_receives_the_events_still_in_the_buffer() {
        let mut stream = Box::pin(read_late((1..=10).map(numbered_event)).await);
        let mut received = Vec::new();
        while received.last().map(String::as_str) != Some("10") {
            if let Ok(AmiEvent::UnknownEvent { event_type, .. }) = next(&mut stream).await {
                received.push(event_type);
            }
        }
        assert_eq!(received, ["7", "8", "9", "10"]);
    }

    #[tokio::test]
    async fn test_slow_reader_knows_that_the_connection_was_lost() {
        let lost = AmiEvent::InternalConnectionLost {
            error: "test".to_string(),
        };
        let events = (1..=10).map(numbered_event).chain([lost]);
        let mut stream = Box::pin(read_late(events).await);
        while !matches!(
            next(&mut stream).await,
            Ok(AmiEvent::InternalConnectionLost { .. })
        ) {}
    }

    #[tokio::test]
    async fn test_slow_reader_knows_how_many_events_were_lost() {
        let mut stream = Box::pin(read_late((1..=10).map(numbered_event)).await);
        let first = next(&mut stream).await;
        assert!(
            matches!(
                first,
                Err(AmiError::EventStreamLagged(RecvError::Lagged(6)))
            ),
            "unexpected item: {first:?}"
        );
    }

    #[tokio::test]
    async fn test_stream_reports_what_happened_before_the_first_read() {
        let (listener, manager_options) = crate::tests::fake_server().await;
        let builder = ResilientBuilder::new(ResilientOptions {
            manager_options,
            enable_heartbeat: false,
            ..Default::default()
        });
        let (stream, mut server) = tokio::join!(
            builder.events_stream(),
            crate::tests::accept_login(&listener)
        );
        let mut stream = Box::pin(stream.unwrap());
        let event = b"Event: First\r\n\r\n";
        tokio::io::AsyncWriteExt::write_all(&mut server, event)
            .await
            .unwrap();
        drop(server);
        tokio::time::sleep(Duration::from_millis(200)).await;

        let first = next(&mut stream).await;
        assert!(
            matches!(&first, Ok(AmiEvent::UnknownEvent { event_type, .. }) if event_type == "First"),
            "unexpected item: {first:?}"
        );
        let second = next(&mut stream).await;
        assert!(
            matches!(second, Ok(AmiEvent::InternalConnectionLost { .. })),
            "unexpected item: {second:?}"
        );
    }

    #[tokio::test]
    async fn test_messages_stream_reports_each_connection() {
        let (listener, manager_options) = crate::tests::fake_server().await;
        let builder = ResilientBuilder::new(ResilientOptions {
            manager_options,
            enable_heartbeat: false,
            ..Default::default()
        });
        let message_read = Arc::new(tokio::sync::Notify::new());
        let close = message_read.clone();
        let serve = tokio::spawn(async move {
            for name in ["First", "Second"] {
                let mut server = crate::tests::accept_login(&listener).await;
                let event = format!("Event: {name}\r\n\r\n");
                tokio::io::AsyncWriteExt::write_all(&mut server, event.as_bytes())
                    .await
                    .unwrap();
                // Closing it during the login is an error of the login.
                close.notified().await;
            }
        });
        let mut stream = Box::pin(builder.messages_stream().await.unwrap());
        let mut seen = Vec::new();
        while seen.len() < 6 {
            let update = tokio::time::timeout(Duration::from_secs(1), stream.next()).await;
            seen.push(match update.expect("no update").unwrap().unwrap() {
                Update::Connected => "connected".to_string(),
                Update::Message(message) => {
                    message_read.notify_one();
                    message.name().to_string()
                }
                Update::Disconnected { .. } => "disconnected".to_string(),
                update => panic!("unexpected update: {update:?}"),
            });
        }
        let first = ["connected", "First", "disconnected"];
        let second = ["connected", "Second", "disconnected"];
        assert_eq!(seen, [first, second].concat());
        serve.await.unwrap();
    }

    #[tokio::test]
    async fn test_messages_stream_tells_how_many_updates_were_missed() {
        let manager = Manager::new_with_buffer(4);
        let items = manager.subscribe().await;
        let builder = ResilientBuilder::new(ResilientOptions::default());
        let mut stream = Box::pin(create_infinite_stream(manager.clone(), items, builder));
        {
            let mut inner = manager.inner.lock().await;
            for connection_id in 1..=3 {
                inner.announce_connection(connection_id);
            }
        }
        // Three connections, and the end of the first two.
        let first = tokio::time::timeout(Duration::from_secs(1), stream.next()).await;
        assert!(matches!(first, Ok(Some(Ok(Update::Missed(1))))));
    }

    #[tokio::test]
    async fn test_builder_sets_the_filter() {
        let (listener, manager_options) = crate::tests::fake_server().await;
        let builder = ResilientBuilder::new(ResilientOptions {
            manager_options,
            ..Default::default()
        })
        .event_filter(EventFilter::only(["Hangup"]));
        let (stream, (actions, _server)) = tokio::join!(
            builder.events_stream(),
            crate::tests::serve_actions(&listener, 3, |_| "Success")
        );
        assert!(stream.is_ok());
        assert!(actions[1].contains("^Event: Hangup"), "{actions:?}");
    }

    #[tokio::test]
    async fn test_manager_and_messages_use_one_connection() {
        use crate::tests::{answer_actions, read_updates, serve_actions, update_names};
        let (listener, manager_options) = crate::tests::fake_server().await;
        let builder = ResilientBuilder::new(ResilientOptions {
            manager_options,
            enable_heartbeat: false,
            enable_watchdog: false,
            ..Default::default()
        });
        let ((manager, mut updates), (_, mut server)) = tokio::join!(
            async { builder.connect_with_messages().await.unwrap() },
            async {
                let (actions, mut server) = serve_actions(&listener, 1, |_| "Success").await;
                let event = b"Event: Early\r\n\r\n";
                tokio::io::AsyncWriteExt::write_all(&mut server, event)
                    .await
                    .unwrap();
                (actions, server)
            }
        );
        for _ in 0..2 {
            let ping = || crate::AmiAction::Ping { action_id: None };
            let (response, actions) = tokio::join!(
                manager.send(ping()),
                answer_actions(&mut server, 1, |_| "Success")
            );
            response.unwrap();
            assert_eq!(actions, ["Action: Ping|"]);

            drop(server);
            // The watchdog connects again.
            let connection = serve_actions(&listener, 1, |_| "Success");
            let connection = tokio::time::timeout(Duration::from_secs(5), connection).await;
            (_, server) = connection.expect("did not reconnect");
            while !manager.is_authenticated().await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        let updates = read_updates(&mut updates).await;
        let names = update_names(&updates);
        assert_eq!(names[..2], ["connected", "Early"]);
        let rest = ["disconnected", "connected", "disconnected", "connected"];
        assert_eq!(names[2..], rest);
    }

    #[tokio::test]
    async fn test_messages_tell_when_the_manager_gives_up() {
        let (listener, manager_options) = crate::tests::fake_server().await;
        let delay = Duration::from_millis(1);
        let builder = ResilientBuilder::new(ResilientOptions {
            manager_options,
            enable_heartbeat: false,
            ..Default::default()
        })
        .backoff(Backoff::new(delay, delay).max_attempts(1));
        let ((_manager, mut updates), (_, server)) = tokio::join!(
            async { builder.connect_with_messages().await.unwrap() },
            crate::tests::serve_actions(&listener, 1, |_| "Success")
        );
        drop((server, listener));
        let mut seen = Vec::new();
        while !matches!(seen.last(), Some(Update::GaveUp { .. })) {
            let update = tokio::time::timeout(Duration::from_secs(3), updates.next()).await;
            seen.push(update.expect("no update").unwrap());
        }
        let expected = ["connected", "disconnected", "gave up"];
        assert_eq!(crate::tests::update_names(&seen), expected);
    }

    /// A manager that lost its connection, whose watchdog tries again once, after
    /// about `delay`.
    async fn manager_without_connection(
        listener: &tokio::net::TcpListener,
        manager_options: ManagerOptions,
        delay: Duration,
    ) -> (Manager, impl Stream<Item = Update> + Unpin) {
        let builder = ResilientBuilder::new(ResilientOptions {
            manager_options,
            enable_heartbeat: false,
            ..Default::default()
        })
        .backoff(Backoff::new(delay, delay).max_attempts(1));
        let ((manager, updates), (_, server)) = tokio::join!(
            async { builder.connect_with_messages().await.unwrap() },
            crate::tests::serve_actions(listener, 1, |_| "Success")
        );
        // The first check of the watchdog comes at once, and the next after a second.
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(server);
        while manager.is_authenticated().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        (manager, updates)
    }

    #[tokio::test]
    async fn test_watchdog_keeps_a_connection_made_while_it_waited() {
        let (listener, options) = crate::tests::fake_server().await;
        let delay = Duration::from_secs(2);
        let (mut manager, mut updates) =
            manager_without_connection(&listener, options.clone(), delay).await;
        // Waits until the watchdog is in its delay, which is at least half of it.
        tokio::time::sleep(Duration::from_millis(1400)).await;
        let (login, (_, _server)) = tokio::join!(
            manager.connect_and_login(options),
            crate::tests::serve_actions(&listener, 1, |_| "Success")
        );
        login.unwrap();

        let another = tokio::time::timeout(Duration::from_secs(2), listener.accept()).await;
        assert!(another.is_err(), "the watchdog connected again");
        assert!(manager.is_authenticated().await);
        let updates = crate::tests::read_updates(&mut updates).await;
        let expected = ["connected", "disconnected", "connected"];
        assert_eq!(crate::tests::update_names(&updates), expected);
    }

    #[tokio::test]
    async fn test_manager_does_not_give_up_after_disconnect() {
        let (listener, options) = crate::tests::fake_server().await;
        let delay = Duration::from_millis(1);
        let (manager, mut updates) = manager_without_connection(&listener, options, delay).await;
        // The watchdog waits for the answer to its login.
        let _server = listener.accept().await.unwrap();
        manager.disconnect().await.unwrap();
        drop(_server);

        tokio::time::sleep(Duration::from_millis(300)).await;
        let updates = crate::tests::read_updates(&mut updates).await;
        let expected = ["connected", "disconnected"];
        assert_eq!(crate::tests::update_names(&updates), expected);
    }
}
