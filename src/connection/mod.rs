//! What a connection needs, without the public API: its state, and the tasks that read,
//! write and deliver the messages.
//!
//! The reader task cuts the stream into messages, the dispatcher gives each one to the
//! action that waits for it or to the streams, and the writer sends the actions. They
//! end with the connection.

mod dispatch;
mod io;
mod state;

pub(crate) use dispatch::spawn_dispatcher_task;
#[cfg(any(test, fuzzing))]
pub(crate) use dispatch::{describe_dropped, parse_ami_protocol_message};
#[cfg(test)]
pub(crate) use io::write_messages;
pub(crate) use io::{spawn_reader_task, spawn_writer_task, Outgoing, Reader, Writer};
pub(crate) use state::InnerManager;
#[cfg(test)]
pub(crate) use state::PendingAction;
