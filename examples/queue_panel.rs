//! A panel of queues in the terminal, in real time: who waits, and what each agent does.
//!
//! ```sh
//! AMI_HOST=127.0.0.1 AMI_USERNAME=admin AMI_PASSWORD=secret \
//!     cargo run --example queue_panel
//! ```
//!
//! It asks for the whole state only after a connection, or when it lost events. The
//! events keep it correct after that, so it does not have to ask every few seconds. The
//! exception is `QueueChangePriorityCaller`, which has no event: an application that
//! sends it has to ask for the queue again.
//!
//! The user needs the `agent` class in the `read` option of `manager.conf`.

use asterisk_manager::actions::QueueStatus;
use asterisk_manager::events::{Event, QueueMember};
use asterisk_manager::resilient::{ResilientBuilder, ResilientOptions};
use asterisk_manager::{ManagerOptions, Update};
use std::collections::BTreeMap;
use std::env;
use std::error::Error;
use std::time::{Duration, Instant};
use tokio_stream::StreamExt;

struct Caller {
    uniqueid: String,
    number: Option<String>,
    since: Instant,
}

#[derive(Default)]
struct Queue {
    /// In the order of the queue.
    callers: Vec<Caller>,
    /// By interface, such as `PJSIP/100`.
    members: BTreeMap<String, QueueMember>,
}

#[derive(Default)]
struct Panel {
    queues: BTreeMap<String, Queue>,
}

impl Panel {
    /// Returns whether something changed.
    ///
    /// An event from just before the answer of `QueueStatus` can arrive after it, so
    /// each one replaces or removes what it is about, instead of counting.
    fn apply(&mut self, event: Event) -> bool {
        match event {
            // The state of a queue starts here, and its members and callers follow.
            Event::QueueParams(queue) => {
                self.queues.insert(queue.queue, Queue::default());
            }
            Event::QueueEntry(entry) => {
                let since = Instant::now().checked_sub(entry.wait.unwrap_or_default());
                let caller = Caller {
                    uniqueid: entry.uniqueid,
                    number: entry.caller_id_number,
                    since: since.unwrap_or_else(Instant::now),
                };
                self.enter(entry.queue, entry.position, caller);
            }
            Event::QueueCallerJoin(join) => {
                let caller = Caller {
                    uniqueid: join.caller.uniqueid,
                    number: join.caller.caller_id_number,
                    since: Instant::now(),
                };
                self.enter(join.queue, join.position, caller);
            }
            // Also comes after an agent answers, and after the caller gives up.
            Event::QueueCallerLeave(leave) => {
                let queue = self.queues.entry(leave.queue).or_default();
                let uniqueid = leave.caller.uniqueid;
                queue.callers.retain(|caller| caller.uniqueid != uniqueid);
            }
            Event::QueueMember(member)
            | Event::QueueMemberAdded(member)
            | Event::QueueMemberPause(member)
            | Event::QueueMemberPenalty(member)
            | Event::QueueMemberRinginuse(member)
            | Event::QueueMemberStatus(member) => {
                let queue = self.queues.entry(member.queue.clone()).or_default();
                queue.members.insert(member.interface.clone(), member);
            }
            Event::QueueMemberRemoved(member) => {
                let queue = self.queues.entry(member.queue).or_default();
                queue.members.remove(&member.interface);
            }
            _ => return false,
        }
        true
    }

    fn enter(&mut self, queue: String, position: Option<u32>, mut caller: Caller) {
        let callers = &mut self.queues.entry(queue).or_default().callers;
        if let Some(known) = callers.iter().find(|c| c.uniqueid == caller.uniqueid) {
            caller.since = caller.since.min(known.since);
        }
        callers.retain(|other| other.uniqueid != caller.uniqueid);
        let index = position.map_or(callers.len(), |position| position as usize);
        callers.insert(index.saturating_sub(1).min(callers.len()), caller);
    }

    fn print(&self) {
        // Clears the terminal.
        print!("\x1b[2J\x1b[H");
        for (name, queue) in &self.queues {
            println!("{name}: {} waiting", queue.callers.len());
            for (caller, position) in queue.callers.iter().zip(1..) {
                let number = caller.number.as_deref().unwrap_or("unknown");
                let wait = caller.since.elapsed().as_secs();
                println!("  {position}. {number}, for {wait} s");
            }
            for (interface, member) in &queue.members {
                let name = member.member_name.as_ref().unwrap_or(interface);
                println!("  - {name}: {}", state(member));
            }
        }
    }
}

fn state(member: &QueueMember) -> String {
    if member.paused == Some(true) {
        let reason = member.paused_reason.as_deref().unwrap_or("no reason");
        return format!("paused ({reason})");
    }
    let state = match member.status {
        Some(1) => "available",
        Some(2 | 3 | 7) => "busy",
        Some(4 | 5) => "unavailable",
        Some(6) => "ringing",
        Some(8) => "on hold",
        _ => "unknown",
    };
    state.to_string()
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    env_logger::init();
    let options = ResilientOptions {
        manager_options: ManagerOptions {
            host: env::var("AMI_HOST").unwrap_or_else(|_| "127.0.0.1".to_string()),
            port: env::var("AMI_PORT").map_or(Ok(5038), |port| port.parse())?,
            username: env::var("AMI_USERNAME").map_err(|_| "AMI_USERNAME is not set")?,
            password: env::var("AMI_PASSWORD").map_err(|_| "AMI_PASSWORD is not set")?,
            events: true,
        },
        ..Default::default()
    };
    let builder = ResilientBuilder::new(options);
    let (manager, mut updates) = builder.connect_with_messages().await?;

    let mut panel = Panel::default();
    // For the seconds that each caller has waited.
    let mut second = tokio::time::interval(Duration::from_secs(1));
    loop {
        let update = tokio::select! {
            _ = second.tick() => {
                panel.print();
                continue;
            }
            Some(update) = updates.next() => update,
        };
        match update {
            Update::Connected | Update::Missed(_) => {
                panel = Panel::default();
                // The answer arrives in `updates`, in order with the other events. In
                // another task, to not stop reading them.
                let manager = manager.clone();
                tokio::spawn(async move {
                    if let Err(error) = manager.send(QueueStatus::new()).await {
                        eprintln!("cannot read the queues: {error}");
                    }
                });
            }
            Update::Message(message) => {
                if panel.apply(Event::from(&message)) {
                    panel.print();
                }
            }
            Update::Disconnected { reason, .. } => eprintln!("disconnected: {reason}"),
            Update::GaveUp { reason, .. } => return Err(reason.into()),
            _ => {}
        }
    }
}
