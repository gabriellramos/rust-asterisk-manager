//! The state of the queues, the channels and the phones, kept from the events.
//!
//! [`Live`] reads the updates of a connection. It asks the server for the state after each
//! connection, and when it loses events, and tells what changes.
//!
//! ```rust,no_run
//! # async fn example(options: asterisk_manager::resilient::ResilientOptions) -> Result<(), asterisk_manager::AmiError> {
//! use asterisk_manager::live::{Change, Live};
//! use asterisk_manager::resilient::ResilientBuilder;
//!
//! let (manager, updates) = ResilientBuilder::new(options).connect_with_messages().await?;
//! let mut live = Live::new(manager, updates).queues().phones();
//! while let Some(change) = live.next().await {
//!     match change {
//!         Change::Ready => println!("{} queues", live.state().queues().count()),
//!         Change::Queue(name) => match live.state().queue(&name) {
//!             Some(queue) => println!("{name}: {} waiting", queue.callers.len()),
//!             None => println!("{name} does not exist anymore"),
//!         },
//!         _ => {}
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # What it cannot know
//!
//! - The server has no event for `QueueChangePriorityCaller`, for a queue that a reload adds
//!   or removes, nor for an endpoint that a reload changes. Use [`Live::refresh`] after them.
//! - The counts of [`Queue::params`] are the ones of the last answer.
//! - Whether a member can ring in another call, until it changes. `QueueStatus` does not
//!   have it.
//! - The application that `Originate` connects a channel to. The server only has an event for
//!   the steps of the dialplan.
//! - The state of a phone needs the module `res_manager_devicestate` to follow its changes.
//! - The events that an [`EventFilter`](crate::EventFilter) leaves out.

#![warn(missing_docs)]

mod state;
#[cfg(test)]
mod tests;

pub use state::{Caller, Contact, DeviceState, LiveChannel, Phone, Queue, State};

use crate::actions::{CoreShowChannels, PJSIPShowEndpoints, QueueStatus};
use crate::{ActionRequest, Manager, SendError, Update, LOG_TARGET};
use std::collections::VecDeque;
use std::time::Duration;
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_stream::{Stream, StreamExt};
use uuid::Uuid;

/// How long to wait before asking again, after losing events or without an answer. The
/// answers are events too, so a slow reader could lose even more.
const PAUSE: Duration = Duration::from_secs(5);

/// A long list takes more than the other actions.
const TIMEOUT: Duration = Duration::from_secs(30);

/// A part of the state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Part {
    /// The queues, with their members and callers.
    Queues,
    /// The channels, with their bridges.
    Channels,
    /// The PJSIP endpoints, with their contacts.
    Phones,
}

impl Part {
    fn request(self) -> ActionRequest {
        match self {
            Self::Queues => QueueStatus::new().into(),
            Self::Channels => CoreShowChannels::new().into(),
            Self::Phones => PJSIPShowEndpoints::new().into(),
        }
    }
}

/// What changed in a [`State`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Change {
    /// Every part is known now.
    Ready,
    /// The state may be wrong until the next [`Ready`](Self::Ready), because the connection
    /// or some events were lost. It still has what was known.
    NotReady,
    /// The queue with this name, one of its members or one of its callers.
    Queue(String),
    /// The channel with this unique ID.
    Channel(String),
    /// The endpoint with this name.
    Phone(String),
    /// The server does not give this part, for example because the user has no permission or
    /// a module is not loaded. The state is not ready without it.
    #[non_exhaustive]
    Refused {
        /// What it refused.
        part: Part,
        /// The reason of the server.
        message: String,
    },
    /// The manager will not connect again. See [`Update::GaveUp`].
    #[non_exhaustive]
    GaveUp {
        /// The last error.
        reason: String,
    },
}

/// Keeps a [`State`] from the updates of a connection. See the [module](self).
///
/// Choose at least one part: [`queues`](Self::queues), [`channels`](Self::channels) or
/// [`phones`](Self::phones).
#[must_use = "it only works while you call `next`"]
pub struct Live<S> {
    manager: Manager,
    updates: S,
    state: State,
    /// The actions that wait for an answer, with their `ActionID`.
    answers: JoinSet<(Part, String, Result<(), SendError>)>,
    /// When to ask, if it has to.
    ask_at: Option<Instant>,
    asked_at: Option<Instant>,
    changes: VecDeque<Change>,
}

impl<S: Stream<Item = Update> + Unpin> Live<S> {
    /// `updates` has to be of the same `manager`, as the ones of
    /// [`ResilientBuilder::connect_with_messages`](crate::resilient::ResilientBuilder::connect_with_messages).
    /// With others, the answers never arrive.
    pub fn new(manager: Manager, updates: S) -> Self {
        Self {
            manager,
            updates,
            state: State::default(),
            answers: JoinSet::new(),
            ask_at: Some(Instant::now()),
            asked_at: None,
            changes: VecDeque::new(),
        }
    }

    /// Keeps the queues, with their members and callers.
    pub fn queues(self) -> Self {
        self.with(Part::Queues)
    }

    /// Keeps the channels, with their bridges. The user needs the `system` or the
    /// `reporting` class in the `write` option of `manager.conf`.
    pub fn channels(self) -> Self {
        self.with(Part::Channels)
    }

    /// Keeps the PJSIP endpoints, with their contacts. The user needs the `system` class in
    /// the `write` option of `manager.conf`.
    pub fn phones(self) -> Self {
        self.with(Part::Phones)
    }

    fn with(mut self, part: Part) -> Self {
        self.state.keep(part);
        self
    }

    /// The state now.
    pub fn state(&self) -> &State {
        &self.state
    }

    /// Asks the server for the state again, for what has no event. The state stays ready.
    pub fn refresh(&mut self) {
        self.ask_at = Some(Instant::now());
    }

    /// Reads the updates until something changes. It returns `None` when they end.
    ///
    /// Nothing is lost if it is cancelled, for example in a `select!`.
    pub async fn next(&mut self) -> Option<Change> {
        loop {
            if let Some(change) = self.changes.pop_front() {
                return Some(change);
            }
            let ask_at = self.ask_at.unwrap_or_else(Instant::now);
            tokio::select! {
                // First the updates that arrived: one of them may be the connection.
                biased;
                update = self.updates.next() => self.read(update?),
                Some(answer) = self.answers.join_next() => {
                    // It only fails if the runtime stops, or by a panic.
                    if let Ok((part, id, result)) = answer {
                        self.read_answer(part, &id, result);
                    }
                }
                () = tokio::time::sleep_until(ask_at), if self.ask_at.is_some() => self.ask(),
            }
        }
    }

    fn read(&mut self, update: Update) {
        match update {
            Update::Message(message) => self.state.apply(&message, &mut self.changes),
            Update::Connected => self.ask_at = Some(Instant::now()),
            Update::Missed(_) => {
                self.state.lose(&mut self.changes);
                self.ask_later();
            }
            Update::Disconnected { .. } => {
                self.state.lose(&mut self.changes);
                self.ask_at = None;
            }
            Update::GaveUp { reason } => self.changes.push_back(Change::GaveUp { reason }),
        }
    }

    fn ask_later(&mut self) {
        let now = Instant::now();
        let at = self.asked_at.map_or(now, |asked_at| asked_at + PAUSE);
        self.ask_at = Some(at.max(now));
    }

    fn ask(&mut self) {
        self.ask_at = None;
        self.asked_at = Some(Instant::now());
        for part in self.state.parts() {
            let id = Uuid::new_v4().to_string();
            let request = part.request().header("ActionID", &id).timeout(TIMEOUT);
            self.state.expect(part, id.clone());
            let manager = self.manager.clone();
            // In another task, to not stop reading. The answer also arrives in the updates.
            self.answers.spawn(async move {
                let result = manager.list(request).await;
                (part, id, result.map(|_| ()))
            });
        }
    }

    fn read_answer(&mut self, part: Part, id: &str, result: Result<(), SendError>) {
        if !self.state.expects(part, id) {
            return;
        }
        match result {
            // The updates have the end of the list.
            Ok(()) => {}
            Err(SendError::Refused(response)) => {
                let message = response.message.unwrap_or_default();
                // The server says it like this when the list is empty.
                if part == Part::Phones && message.starts_with("No endpoints") {
                    self.state.complete(part, &mut self.changes);
                } else {
                    self.state.give_up(part);
                    self.changes.push_back(Change::Refused { part, message });
                }
            }
            Err(error) => {
                log::warn!(target: LOG_TARGET, "cannot ask for the state: {error}");
                self.ask_later();
            }
        }
    }
}
