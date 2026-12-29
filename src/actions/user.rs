//! Events of the application.

use crate::ActionRequest;

/// What the server drops or puts itself, and what would make the message look like another one.
const RESERVED: [&str; 4] = ["Action", "ActionID", "Event", "UserEvent"];

action! {
    /// Sends an event to every connection that receives them, with the names and the values
    /// that you choose. It arrives as [`Event::UserEvent`](crate::events::Event::UserEvent),
    /// without a channel. The user needs the `user` class in the `write` option of
    /// `manager.conf`, and who receives it needs it in `read`.
    ///
    /// ```rust,no_run
    /// # async fn example(manager: asterisk_manager::Manager) -> Result<(), asterisk_manager::SendError> {
    /// use asterisk_manager::actions::UserEvent;
    ///
    /// let event = UserEvent::new("Ticket").field("Number", "7");
    /// manager.send(event).await?;
    /// # Ok(())
    /// # }
    /// ```
    UserEvent
}

impl UserEvent {
    /// An event with this name.
    pub fn new(name: impl Into<String>) -> Self {
        Self::action().with_required("UserEvent", name)
    }

    /// Adds a value. The same name can be repeated. `Action`, `ActionID`, `Event` and
    /// `UserEvent` are refused, because they have a meaning for the server.
    pub fn field(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        let name = name.into();
        if RESERVED
            .iter()
            .any(|reserved| super::is_word(&name, reserved))
        {
            self.0.refuse(format!("the field '{name}' is reserved"));
        }
        Self(self.0.header(name, value))
    }
}

into_request!(UserEvent);
