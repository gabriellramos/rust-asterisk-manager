//! Actions with their own settings, sent with [`Manager::send`](crate::Manager::send).

use crate::{AmiAction, AmiError, AmiResponse, Tenant};
use std::collections::HashMap;
use std::time::Duration;
use thiserror::Error;
use uuid::Uuid;

/// How long to wait for a response when the request does not say.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// An action to send with [`Manager::send`](crate::Manager::send).
///
/// Headers keep their order and can repeat. An `ActionID` is added unless there is one.
///
/// ```rust,no_run
/// # async fn example(manager: asterisk_manager::Manager) {
/// use asterisk_manager::{ActionRequest, SendError};
/// use std::time::Duration;
///
/// let request = ActionRequest::new("Originate")
///     .header("Channel", "PJSIP/100")
///     .header("Context", "default")
///     .header("Exten", "200")
///     .header("Priority", "1")
///     // Without it, the server holds the connection until the call is answered.
///     .header("Async", "true")
///     .header("Variable", "CUSTOMER=42")
///     .header("Variable", "CAMPAIGN=summer")
///     .timeout(Duration::from_secs(5));
///
/// match manager.send(request).await {
///     Ok(_) => println!("calling"),
///     // For example, when the extension does not exist.
///     Err(SendError::Refused(response)) => println!("refused: {:?}", response.message),
///     // It is safe to try again: the call was not placed.
///     Err(SendError::NotSent(e)) => println!("not sent: {e}"),
///     // Trying again could place the call twice.
///     Err(e) => println!("the call may have been placed: {e}"),
/// }
/// # }
/// ```
///
/// Any [`AmiAction`] can be turned into a request:
///
/// ```rust
/// use asterisk_manager::{ActionRequest, AmiAction};
/// use std::time::Duration;
///
/// let request = ActionRequest::from(AmiAction::Ping { action_id: None })
///     .timeout(Duration::from_secs(2));
/// ```
#[derive(Clone)]
#[must_use = "a request does nothing until it is sent"]
pub struct ActionRequest {
    action: String,
    headers: Vec<(String, String)>,
    /// Why it must not be sent, if so.
    invalid: Option<String>,
    /// The customers that it is restricted to.
    tenants: Vec<Tenant>,
    pub(crate) timeout: Duration,
}

/// The value of a header of an action, for the `Debug` output.
fn shown<'a>(action: &str, name: &str, value: &'a str) -> &'a str {
    let is = |secret: &str| name.eq_ignore_ascii_case(secret);
    // The key of an MD5 login lets others guess the password.
    let is_login_key = is("key") && action.eq_ignore_ascii_case("Login");
    if is("secret") || is("password") || is_login_key {
        "[hidden]"
    } else {
        value
    }
}

/// The action and the parameters of [`AmiAction::Custom`], for its `Debug` output.
pub(crate) struct HideSecrets<'a>(pub(crate) &'a str, pub(crate) &'a HashMap<String, String>);

impl std::fmt::Debug for HideSecrets<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let shown = |(name, value): (&'_ String, &'_ String)| {
            (name.clone(), shown(self.0, name, value).to_string())
        };
        f.debug_map().entries(self.1.iter().map(shown)).finish()
    }
}

impl std::fmt::Debug for ActionRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let headers = self.headers.iter();
        let headers = headers.map(|(name, value)| (name, shown(&self.action, name, value)));
        f.debug_struct("ActionRequest")
            .field("action", &self.action)
            .field("headers", &headers.collect::<Vec<_>>())
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl ActionRequest {
    /// Like [`header`](Self::header), but replaces the one that it has.
    pub(crate) fn set_header(&mut self, name: &str, value: impl Into<String>) {
        self.headers.retain(|(header, _)| header != name);
        self.headers.push((name.to_string(), value.into()));
    }

    /// Adds a header before the others with the same name.
    pub(crate) fn header_before(&mut self, name: &str, value: String) {
        let mut headers = self.headers.iter();
        let first = headers.position(|(header, _)| header == name);
        let index = first.unwrap_or(self.headers.len());
        self.headers.insert(index, (name.to_string(), value));
    }

    pub(crate) fn name(&self) -> &str {
        &self.action
    }

    pub(crate) fn headers(&self) -> impl Iterator<Item = (&str, &str)> {
        self.headers.iter().map(|(name, value)| (&**name, &**value))
    }

    /// The values of a header, whose name is not case-sensitive.
    pub(crate) fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        let found = self
            .headers()
            .filter(move |(header, _)| header.eq_ignore_ascii_case(name));
        found.map(|(_, value)| value)
    }

    /// Makes [`serialize`](Self::serialize) fail unless it is only about this customer.
    pub(crate) fn restrict_to(&mut self, tenant: Tenant) {
        self.tenants.push(tenant);
    }

    /// Makes [`serialize`](Self::serialize) fail, for the first reason given.
    pub(crate) fn refuse(&mut self, reason: String) {
        self.invalid.get_or_insert(reason);
    }

    /// How long the server may be busy with it, if it says so. Without `Async`, an
    /// `Originate` takes until the call is answered.
    pub(crate) fn server_time(&self) -> Duration {
        let header = |name| {
            let value = self.values(name).next();
            value.map(|value| value.trim().to_ascii_lowercase())
        };
        let is_true = |value: &str| ["yes", "true", "y", "t", "1", "on"].contains(&value);
        if !self.action.eq_ignore_ascii_case("Originate")
            || header("Async").is_some_and(|value| is_true(&value))
        {
            return Duration::ZERO;
        }
        let milliseconds = header("Timeout").and_then(|value| value.parse::<i64>().ok());
        // A negative value has no limit.
        u64::try_from(milliseconds.unwrap_or(30_000)).map_or(Duration::MAX, Duration::from_millis)
    }

    pub fn new(action: impl Into<String>) -> Self {
        Self {
            action: action.into(),
            headers: Vec::new(),
            invalid: None,
            tenants: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Sets how long to wait for the response. The default is 10 seconds.
    ///
    /// When the response starts a list of events, waiting for the rest of the
    /// list can take this long again.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Returns the message and its ActionID.
    ///
    /// AMI has no escaping: a line break ends the header, and a blank line ends
    /// the action, so a value containing them could add headers or a whole new
    /// action. The server also cuts a value at a NUL, and could take the rest for
    /// another one, such as every queue. They are refused.
    pub(crate) fn serialize(&self) -> Result<(String, String), AmiError> {
        if let Some(reason) = &self.invalid {
            return Err(AmiError::SerializeError(reason.clone()));
        }
        for tenant in &self.tenants {
            tenant.check(self).map_err(AmiError::SerializeError)?;
        }
        let mut message = String::new();
        push_header(&mut message, "Action", &self.action)?;
        let mut action_id = None;
        for (name, value) in &self.headers {
            push_header(&mut message, name, value)?;
            if name.eq_ignore_ascii_case("ActionID") {
                action_id = Some(value.clone());
            }
        }
        let action_id = match action_id {
            Some(id) => id,
            None => {
                let new_id = Uuid::new_v4().to_string();
                push_header(&mut message, "ActionID", &new_id)?;
                new_id
            }
        };
        message.push_str("\r\n");
        Ok((message, action_id))
    }
}

impl From<AmiAction> for ActionRequest {
    fn from(action: AmiAction) -> Self {
        let (request, action_id) = match action {
            AmiAction::Login {
                username,
                secret,
                events,
                action_id,
            } => {
                let mut request = Self::new("Login")
                    .header("Username", username)
                    .header("Secret", secret);
                if let Some(events) = events {
                    request = request.header("Events", events);
                }
                (request, action_id)
            }
            AmiAction::Logoff { action_id } => (Self::new("Logoff"), action_id),
            AmiAction::Ping { action_id } => (Self::new("Ping"), action_id),
            AmiAction::Command { command, action_id } => {
                (Self::new("Command").header("Command", command), action_id)
            }
            AmiAction::Custom {
                action,
                params,
                action_id,
            } => {
                let mut request = Self::new(action);
                request.headers.extend(params);
                (request, action_id)
            }
        };
        match action_id {
            Some(id) => request.header("ActionID", id),
            None => request,
        }
    }
}

/// The errors do not include the value, which can be a secret.
fn push_header(message: &mut String, name: &str, value: &str) -> Result<(), AmiError> {
    if name.trim().is_empty() || name.contains([':', '\r', '\n', '\0']) {
        return Err(AmiError::SerializeError(
            "header name is empty or contains ':', a line break or a NUL".to_string(),
        ));
    }
    if value.contains(['\r', '\n', '\0']) {
        return Err(AmiError::SerializeError(format!(
            "value of header '{name}' contains a line break or a NUL"
        )));
    }
    message.push_str(&format!("{name}: {value}\r\n"));
    Ok(())
}

/// Why an action sent with [`Manager::send`](crate::Manager::send) failed.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum SendError {
    /// The action did not reach the connection and never will, so sending it
    /// again cannot run it twice. An [`AmiError::SerializeError`] is permanent:
    /// sending the same action again always fails.
    #[error("action not sent: {0}")]
    NotSent(#[source] AmiError),
    /// The action was sent, or at least part of it, but a complete response did
    /// not arrive. **The server may have run it.**
    #[error("action sent, but there was no complete response: {0}")]
    NoResponse(#[source] AmiError),
    /// The server answered with `Response: Error`. The reason is usually in
    /// [`message`](AmiResponse::message).
    ///
    /// This does not always mean that nothing happened: an `Originate` that is
    /// not `Async` also ends this way when the call is placed and not answered.
    #[error("action refused: {}", .0.message.as_deref().unwrap_or("no reason given"))]
    Refused(AmiResponse),
}

impl From<SendError> for AmiError {
    fn from(error: SendError) -> Self {
        match error {
            SendError::NotSent(e) | SendError::NoResponse(e) => e,
            SendError::Refused(response) => AmiError::ActionFailed { response },
        }
    }
}
