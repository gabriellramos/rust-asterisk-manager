//! What is behind a [`Manager`](crate::Manager): the state of its connection, and the
//! tasks that read, write and deliver the messages.
//!
//! The reader task cuts the stream into messages, the dispatcher gives each one to the
//! action that waits for it or to the streams, and the writer sends the actions. They
//! end with the connection.

mod dispatch;
mod io;
mod state;

#[cfg(any(test, fuzzing))]
pub(crate) use dispatch::describe_dropped;
pub(crate) use dispatch::spawn_dispatcher_task;
#[cfg(test)]
pub(crate) use io::write_messages;
pub(crate) use io::{spawn_reader_task, spawn_writer_task, Outgoing, Reader, Writer};
pub(crate) use state::InnerManager;
#[cfg(test)]
pub(crate) use state::PendingAction;
