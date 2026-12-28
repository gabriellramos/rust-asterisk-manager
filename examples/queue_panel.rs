//! A panel of queues in the terminal, in real time: who waits, and what each agent does.
//!
//! ```sh
//! AMI_HOST=127.0.0.1 AMI_USERNAME=admin AMI_PASSWORD=secret \
//!     cargo run --example queue_panel
//! ```
//!
//! It does not ask for the state every few seconds: `Live` keeps it from the events, and
//! asks again only after a connection or a loss.
//!
//! The user needs the `agent` class in the `read` option of `manager.conf`.

use asterisk_manager::events::QueueMember;
use asterisk_manager::live::{Change, DeviceState, Live, State};
use asterisk_manager::resilient::{ResilientBuilder, ResilientOptions};
use asterisk_manager::ManagerOptions;
use std::env;
use std::error::Error;
use std::time::Duration;

fn print(state: &State) {
    // Clears the terminal.
    print!("\x1b[2J\x1b[H");
    if !state.is_ready() {
        println!("(what was known before the connection was lost)");
    }
    for queue in state.queues() {
        println!("{}: {} waiting", queue.name, queue.callers.len());
        for (caller, position) in queue.callers.iter().zip(1..) {
            let number = caller.caller_id_number.as_deref().unwrap_or("unknown");
            let wait = caller.since.elapsed().as_secs();
            println!("  {position}. {number}, for {wait} s");
        }
        for (interface, member) in &queue.members {
            let name = member.member_name.as_ref().unwrap_or(interface);
            println!("  - {name}: {}", describe(member));
        }
    }
}

fn describe(member: &QueueMember) -> String {
    if member.paused == Some(true) {
        let reason = member.paused_reason.as_deref().unwrap_or("no reason");
        return format!("paused ({reason})");
    }
    let state = match DeviceState::from_number(member.status.unwrap_or_default()) {
        DeviceState::NotInUse => "available",
        DeviceState::InUse | DeviceState::Busy | DeviceState::RingInUse => "busy",
        DeviceState::Unavailable | DeviceState::Invalid => "unavailable",
        DeviceState::Ringing => "ringing",
        DeviceState::OnHold => "on hold",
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
    let (manager, updates) = builder.connect_with_messages().await?;
    let mut live = Live::new(manager, updates).queues();

    // Instead of after each change: a busy server has hundreds in a second.
    let mut refresh = tokio::time::interval(Duration::from_millis(500));
    loop {
        tokio::select! {
            _ = refresh.tick() => print(live.state()),
            change = live.next() => match change {
                Some(Change::GaveUp { reason, .. }) => return Err(reason.into()),
                Some(Change::Refused { message, .. }) => return Err(message.into()),
                Some(_) => {}
                None => return Ok(()),
            },
        }
    }
}
