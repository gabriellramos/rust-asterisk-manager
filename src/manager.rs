use crate::connection::{
    spawn_dispatcher_task, spawn_reader_task, spawn_writer_task, InnerManager, Outgoing, Reader,
    Writer,
};
use crate::stream::{Broadcast, Subscription};
#[cfg(feature = "tls")]
use crate::TlsOptions;
use crate::{
    ActionRequest, AmiAction, AmiError, AmiEvent, AmiMessage, AmiResponse, EventFilter,
    ManagerOptions, SendError, Update, LOG_TARGET,
};
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc, oneshot, Mutex};
use tokio::time::{timeout, Duration};
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::Stream;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// How to connect, besides `ManagerOptions`.
#[derive(Default)]
struct Settings {
    filter: Option<EventFilter>,
    md5_login: bool,
    #[cfg(feature = "tls")]
    tls: Option<TlsOptions>,
}

/// Shared by all clones, like the connection.
type SharedSettings = Arc<std::sync::Mutex<Settings>>;

/// The `ActionID` of the login.
pub(crate) const LOGIN_ID: &str = "rust-ami-login";

/// The `ActionID` of the action that starts the events, if there is a filter.
const EVENTS_ID: &str = "rust-ami-events";

/// An AMI connection.
///
/// Clones share the same connection. It closes after [`disconnect`](Self::disconnect),
/// or when the last clone and the last stream from
/// [`all_events_stream`](Self::all_events_stream) are dropped.
#[derive(Clone)]
pub struct Manager {
    pub(crate) inner: Arc<Mutex<InnerManager>>,
    pub(crate) in_use: Arc<InUse>,
    settings: SharedSettings,
}

/// Shared by the managers and event streams of the application. Dropping the
/// last one stops the background tasks, which only have a [`WeakManager`].
pub(crate) struct InUse {
    pub(crate) stop: CancellationToken,
}

impl Drop for InUse {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

/// What the background tasks use, so that they do not keep the connection open.
pub(crate) struct WeakManager {
    pub(crate) inner: Arc<Mutex<InnerManager>>,
    in_use: Weak<InUse>,
    settings: SharedSettings,
}

impl WeakManager {
    pub(crate) fn upgrade(&self) -> Option<Manager> {
        Some(Manager {
            inner: self.inner.clone(),
            in_use: self.in_use.upgrade()?,
            settings: self.settings.clone(),
        })
    }

    pub(crate) async fn connection_lost(&self, connection_id: u64, error: String) {
        if let Some(manager) = self.upgrade() {
            manager.connection_lost(connection_id, error).await;
        }
    }
}

impl Default for Manager {
    fn default() -> Self {
        Self::new()
    }
}

impl Manager {
    pub fn new() -> Self {
        Self::new_with_buffer(1024)
    }

    pub fn new_with_buffer(buffer_size: usize) -> Self {
        let (event_tx, _) = broadcast::channel(buffer_size);
        let instance_id = Uuid::new_v4().to_string()[..8].to_string();
        log::debug!(target: LOG_TARGET, "Creating new Manager instance [{instance_id}]");
        let inner = InnerManager {
            authenticated: false,
            write_tx: None,
            event_broadcaster: event_tx,
            update_broadcaster: OnceLock::new(),
            buffer_size,
            announced_connection: None,
            pending_responses: HashMap::new(),
            pending_lists: Vec::new(),
            connection_id: 0,
            logged_in_connection: None,
            lost_connection: 0,
            heartbeat_token: None,
            watchdog_token: None,
            instance_id,
        };
        Self {
            inner: Arc::new(Mutex::new(inner)),
            in_use: Arc::new(InUse {
                stop: CancellationToken::new(),
            }),
            settings: SharedSettings::default(),
        }
    }

    /// Logs in with a key made from the password, instead of sending the password. Also
    /// when it connects again. If the server does not accept it, the login fails: the
    /// password is never sent.
    ///
    /// It is for all the clones of this manager, from the next connection on.
    ///
    /// The rest of the connection can still be read by others, and MD5 is a weak
    /// algorithm: someone who sees the login can try passwords until one fits. Use it with
    /// a long password, and only when you cannot use TLS, which protects everything.
    pub fn with_md5_login(self) -> Self {
        self.settings.lock().unwrap().md5_login = true;
        self
    }

    /// Chooses which events the server sends, in every connection from now on,
    /// including the ones that the watchdog makes.
    ///
    /// Like the connection, this is shared with every clone, also the ones made
    /// before. Call it before connecting: it does not change a connection that
    /// is already open or being made.
    pub fn with_event_filter(self, filter: EventFilter) -> Self {
        self.settings.lock().unwrap().filter = Some(filter);
        self
    }

    /// A handle that does not keep the connection open.
    pub(crate) fn not_in_use(self) -> Self {
        Self {
            in_use: Arc::new(InUse {
                stop: CancellationToken::new(),
            }),
            ..self
        }
    }

    /// Uses TLS in every connection from now on, including the ones that the
    /// watchdog makes. Needs the `tls` feature.
    ///
    /// Like the connection, this is shared with every clone, also the ones made
    /// before. Call it before connecting: it does not change a connection that
    /// is already open or being made.
    #[cfg(feature = "tls")]
    pub fn with_tls(self, tls: TlsOptions) -> Self {
        self.settings.lock().unwrap().tls = Some(tls);
        self
    }

    pub(crate) fn downgrade(&self) -> WeakManager {
        WeakManager {
            inner: self.inner.clone(),
            in_use: Arc::downgrade(&self.in_use),
            settings: self.settings.clone(),
        }
    }

    pub async fn connect_and_login(&mut self, options: ManagerOptions) -> Result<(), AmiError> {
        self.connect(options, &CancellationToken::new()).await
    }

    /// Connects and logs in, unless `cancelled` is set in the meantime.
    pub(crate) async fn connect(
        &self,
        options: ManagerOptions,
        cancelled: &CancellationToken,
    ) -> Result<(), AmiError> {
        let (reader, writer) = timeout(
            Duration::from_secs(10),
            self.open(&options.host, options.port),
        )
        .await
        .map_err(|_| AmiError::Timeout)??;

        let (write_tx, write_rx) = mpsc::channel::<Outgoing>(100);
        let (dispatch_tx, dispatch_rx) = mpsc::channel::<String>(1024);

        let connection_id = {
            let mut inner = self.inner.lock().await;
            if cancelled.is_cancelled() {
                return Err(AmiError::ConnectionClosed);
            }
            inner.connection_id += 1;
            inner.write_tx = Some(write_tx);
            inner.connection_id
        };

        let stop = &self.in_use.stop;
        let dispatched = CancellationToken::new();
        spawn_writer_task(writer, write_rx, stop.clone());
        spawn_reader_task(
            reader,
            dispatch_tx,
            self.downgrade(),
            connection_id,
            dispatched.clone(),
            stop.clone(),
        );
        let filter = self.settings.lock().unwrap().filter.clone();
        let ready_id = match &filter {
            Some(filter) if filter.has_events() => EVENTS_ID,
            _ => LOGIN_ID,
        };
        let dispatcher = spawn_dispatcher_task(
            self.inner.clone(),
            connection_id,
            ready_id,
            dispatch_rx,
            dispatched,
        );

        // The dispatcher ends when the connection does, after delivering every message.
        let result = tokio::select! {
            biased;
            result = self.log_in(connection_id, options, filter) => result,
            _ = dispatcher => Err(AmiError::ConnectionClosed),
        };

        let mut inner = self.inner.lock().await;
        if inner.connection_id != connection_id || inner.write_tx.is_none() {
            // Lost, replaced or disconnected during the login.
            return result.and(Err(AmiError::ConnectionClosed));
        }
        if result.is_ok() {
            inner.authenticated = true;
            inner.logged_in_connection = Some(connection_id);
        } else {
            inner.write_tx = None;
            // It may still be set for a connection that this one replaced.
            inner.authenticated = false;
        }
        result
    }

    /// Collects the events of a list until the one that completes it.
    async fn collect_events<T: Broadcast>(
        &self,
        stream: &mut Subscription<T>,
        connection_id: u64,
        action_id: &str,
    ) -> Result<Vec<T>, AmiError> {
        use tokio_stream::StreamExt;
        let (tx, mut lost) = oneshot::channel::<Infallible>();
        {
            let mut inner = self.inner.lock().await;
            if connection_id > inner.lost_connection {
                inner.pending_lists.retain(|(_, list)| !list.is_closed());
                inner.pending_lists.push((connection_id, tx));
            }
        }
        let mut collected = Vec::new();
        loop {
            let next = tokio::select! {
                // First the events that had arrived, which may complete the list.
                biased;
                next = stream.next() => next,
                _ = &mut lost => None,
            };
            let event = match next {
                Some(Ok(event)) => event,
                // Some of the lost events may belong to this list.
                Some(Err(BroadcastStreamRecvError::Lagged(count))) => {
                    return Err(broadcast::error::RecvError::Lagged(count).into());
                }
                None => return Err(AmiError::ConnectionClosed),
            };
            let is_last = match event.list_item() {
                Some((name, id)) if id == action_id => name.ends_with("Complete"),
                _ => continue,
            };
            if is_last {
                return Ok(collected);
            }
            collected.push(event);
        }
    }

    /// Sends an action of the login, which must not go to another connection.
    async fn send_login(
        &self,
        connection_id: u64,
        request: ActionRequest,
    ) -> Result<AmiResponse, AmiError> {
        let (message, action_id) = request.serialize()?;
        let (response, _) = self
            .send_message(
                Some(connection_id),
                message,
                &action_id,
                request.timeout,
                Duration::ZERO,
            )
            .await?;
        Ok(response)
    }

    /// Like `send_login`, for the actions with the credentials.
    async fn authenticate(
        &self,
        connection_id: u64,
        request: ActionRequest,
    ) -> Result<AmiResponse, AmiError> {
        let response = self.send_login(connection_id, request).await?;
        if response.is_success() {
            return Ok(response);
        }
        let message = response.message.unwrap_or_default();
        Err(AmiError::AuthenticationFailed(message))
    }

    /// What the key of an MD5 login starts with. The server sends one for each connection.
    async fn challenge(&self, connection_id: u64) -> Result<String, AmiError> {
        let request = ActionRequest::new("Challenge").header("AuthType", "MD5");
        let response = self.authenticate(connection_id, request).await?;
        match response.field("Challenge") {
            Some(challenge) if !challenge.is_empty() => Ok(challenge.to_string()),
            _ => {
                let message = "the server sent no challenge".to_string();
                Err(AmiError::AuthenticationFailed(message))
            }
        }
    }

    /// With a filter, only asks for events after setting it.
    async fn log_in(
        &self,
        connection_id: u64,
        options: ManagerOptions,
        filter: Option<EventFilter>,
    ) -> Result<(), AmiError> {
        let events = if filter.is_some() { "off" } else { "on" };
        let md5_login = self.settings.lock().unwrap().md5_login;
        let login = if md5_login {
            let challenge = self.challenge(connection_id).await?;
            // The server ignores what comes before a value, also in its configuration.
            let password = options.password.trim_start_matches(|c| c <= ' ');
            let key = md5::compute(challenge + password);
            ActionRequest::new("Login")
                .header("Username", options.username)
                .header("AuthType", "MD5")
                .header("Key", format!("{key:x}"))
                .header("Events", events)
                .header("ActionID", LOGIN_ID)
        } else {
            let login = AmiAction::Login {
                username: options.username,
                secret: options.password,
                events: Some(events.to_string()),
                action_id: Some(LOGIN_ID.to_string()),
            };
            login.into()
        };
        self.authenticate(connection_id, login).await?;

        let Some(filter) = filter.filter(EventFilter::has_events) else {
            return Ok(());
        };
        let start_events = ActionRequest::new("Events")
            .header("EventMask", "on")
            .header("ActionID", EVENTS_ID);
        for request in filter.requests().into_iter().chain([start_events]) {
            let response = self.send_login(connection_id, request).await?;
            if !response.is_success() {
                return Err(AmiError::ActionFailed { response });
            }
        }
        Ok(())
    }

    async fn open(&self, host: &str, port: u16) -> Result<(Reader, Writer), AmiError> {
        let stream = TcpStream::connect((host, port)).await?;
        #[cfg(feature = "tls")]
        let tls = self.settings.lock().unwrap().tls.clone();
        #[cfg(feature = "tls")]
        if let Some(tls) = tls {
            let stream = tls.handshake(stream, host).await?;
            let (reader, writer) = tokio::io::split(stream);
            return Ok((Box::new(reader), Box::new(writer)));
        }
        let (reader, writer) = stream.into_split();
        Ok((Box::new(reader), Box::new(writer)))
    }

    /// Updates the state after losing a connection, and reports it once.
    pub(crate) async fn connection_lost(&self, connection_id: u64, error: String) {
        let mut inner = self.inner.lock().await;
        inner.lost_connection = inner.lost_connection.max(connection_id);
        if inner.connection_id == connection_id {
            inner.authenticated = false;
            inner.write_tx = None;
        }
        // Its events are not delivered after this, so its lists cannot be completed.
        inner.pending_lists.retain(|(id, _)| *id != connection_id);
        if inner.announced_connection == Some(connection_id) {
            inner.announce_loss(&error);
        }
        if inner.logged_in_connection == Some(connection_id) {
            inner.logged_in_connection = None;
            let _ = inner
                .event_broadcaster
                .send(AmiEvent::InternalConnectionLost { error });
        }
    }

    /// Sends an action, and waits up to 10 seconds for the response.
    ///
    /// **An action that the server refuses is `Ok`**, with `Error` in
    /// [`response`](AmiResponse::response), and the error does not tell whether
    /// the action was sent. [`send`](Self::send) reports both as errors.
    pub async fn send_action(&self, action: AmiAction) -> Result<AmiResponse, AmiError> {
        match self.send(action).await {
            Err(SendError::Refused(response)) => Ok(response),
            result => Ok(result?),
        }
    }

    /// Sends an action with its own timeout. The error tells whether it was
    /// refused, not sent, or left without a response.
    ///
    /// See [`ActionRequest`] for an example.
    pub async fn send(&self, request: impl Into<ActionRequest>) -> Result<AmiResponse, SendError> {
        let (response, events) = self.send_and_collect::<AmiEvent>(request.into()).await?;
        let Some(events) = events else {
            return Ok(response);
        };
        let events = serde_json::to_value(events).map_err(|e| SendError::NoResponse(e.into()))?;
        let mut fields = response.fields;
        fields.insert("CollectedEvents".to_string(), events);
        Ok(AmiResponse {
            response: response.response,
            action_id: response.action_id,
            message: Some("Successfully collected events.".to_string()),
            command_output: None,
            fields,
        })
    }

    /// Sends an action that asks for a list, and returns the messages of the list,
    /// without the one that ends it.
    ///
    /// Use [`events::Event`](crate::events::Event) to read them. The errors are the ones
    /// of [`send`](Self::send). It is empty if the answer is not a list.
    ///
    /// ```rust,no_run
    /// # async fn example(manager: asterisk_manager::Manager) -> Result<(), asterisk_manager::SendError> {
    /// use asterisk_manager::{actions::QueueStatus, events::Event};
    ///
    /// for message in manager.list(QueueStatus::new().queue("sales")).await? {
    ///     if let Event::QueueEntry(caller) = Event::from(&message) {
    ///         println!("{:?} has waited {:?}", caller.caller_id_number, caller.wait);
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn list(
        &self,
        request: impl Into<ActionRequest>,
    ) -> Result<Vec<AmiMessage>, SendError> {
        let (_, updates) = self.send_and_collect::<Update>(request.into()).await?;
        let messages = updates.unwrap_or_default().into_iter();
        let messages = messages.filter_map(|update| match update {
            Update::Message(message) => Some(message),
            _ => None,
        });
        Ok(messages.collect())
    }

    /// Also returns the events of the list, if the response starts one.
    async fn send_and_collect<T: Broadcast>(
        &self,
        request: ActionRequest,
    ) -> Result<(AmiResponse, Option<Vec<T>>), SendError> {
        let mut stream = self.subscribe::<T>().await;
        let (response, connection_id, action_id) = self.ask(&request).await?;
        if response.field("EventList") != Some("start") {
            return Ok((response, None));
        }

        let events = timeout(
            request.timeout,
            self.collect_events(&mut stream, connection_id, &action_id),
        )
        .await
        .unwrap_or(Err(AmiError::Timeout))
        .map_err(SendError::NoResponse)?;
        Ok((response, Some(events)))
    }

    /// Only waits for the response, and not for the list that it may start. Returns it with
    /// its connection and its `ActionID`.
    pub(crate) async fn ask(
        &self,
        request: &ActionRequest,
    ) -> Result<(AmiResponse, u64, String), SendError> {
        let (message, action_id) = request.serialize().map_err(SendError::NotSent)?;
        let (response, connection_id) = self
            .send_message(
                None,
                message,
                &action_id,
                request.timeout,
                request.server_time(),
            )
            .await?;
        if response.response.eq_ignore_ascii_case("Error") {
            return Err(SendError::Refused(response));
        }
        Ok((response, connection_id, action_id))
    }

    /// Sends a serialized action and waits for its response.
    /// Only sends to the connection with this number, if there is one. Also returns
    /// the number of the connection that it used.
    pub(crate) async fn send_message(
        &self,
        connection_id: Option<u64>,
        message: String,
        action_id: &str,
        time_limit: Duration,
        server_time: Duration,
    ) -> Result<(AmiResponse, u64), SendError> {
        let (tx, mut rx) = oneshot::channel();
        let (writer, connection_id) = {
            let mut inner = self.inner.lock().await;
            let is_open = |id| id == inner.connection_id && inner.write_tx.is_some();
            if connection_id.is_some_and(|id| !is_open(id)) {
                return Err(SendError::NotSent(AmiError::ConnectionClosed));
            }
            let Some(writer) = inner.write_tx.clone() else {
                return Err(SendError::NotSent(AmiError::NotConnected));
            };
            inner.add_pending_action(action_id, tx, time_limit, server_time);
            (writer, inner.connection_id)
        };

        let taken = Arc::new(AtomicBool::new(false));
        let outgoing = Outgoing {
            message,
            taken: taken.clone(),
        };
        let response = timeout(time_limit, async {
            let received = tokio::select! {
                // Also while there is no room in the queue of the writer.
                received = &mut rx => received,
                sent = writer.send(outgoing) => match sent {
                    Ok(()) => rx.await,
                    Err(_) => return Err(AmiError::ConnectionClosed),
                },
            };
            received
                .unwrap_or_else(|_| Err(AmiError::ChannelError("Responder dropped".to_string())))
        })
        .await
        .unwrap_or(Err(AmiError::Timeout));

        if response.is_err() {
            let mut inner = self.inner.lock().await;
            inner
                .pending_responses
                .retain(|_, action| !action.is_over());
        }
        let response = response.map(|response| (response, connection_id));
        response.map_err(|e| {
            if taken.swap(true, Ordering::SeqCst) {
                SendError::NoResponse(e)
            } else {
                SendError::NotSent(e)
            }
        })
    }

    pub async fn disconnect(&self) -> Result<(), AmiError> {
        let mut inner = self.inner.lock().await;
        inner.write_tx = None;
        inner.authenticated = false;

        // Cancel heartbeat and watchdog
        if let Some(token) = &inner.heartbeat_token {
            token.cancel();
            inner.heartbeat_token = None;
        }
        if let Some(token) = &inner.watchdog_token {
            token.cancel();
            inner.watchdog_token = None;
        }

        Ok(())
    }

    pub async fn is_authenticated(&self) -> bool {
        self.inner.lock().await.authenticated
    }

    pub async fn all_events_stream(
        &self,
    ) -> impl Stream<Item = Result<AmiEvent, BroadcastStreamRecvError>> + Send + Unpin {
        self.subscribe().await
    }

    /// Like [`all_events_stream`](Self::all_events_stream), with the messages as
    /// the server sent them, and with [updates](Update) about the connection.
    ///
    /// It also has the events that lack a header of their type, which
    /// `all_events_stream` drops. If the manager is already connected, it starts
    /// without an [`Update::Connected`].
    pub async fn messages_stream(&self) -> impl Stream<Item = Update> + Send + Unpin {
        self.subscribe::<Update>().await.into_updates()
    }

    pub(crate) async fn subscribe<T: Broadcast>(&self) -> Subscription<T> {
        let inner = self.inner.lock().await;
        Subscription {
            items: BroadcastStream::new(T::channel(&inner).subscribe()),
            _in_use: self.in_use.clone(),
        }
    }
}
