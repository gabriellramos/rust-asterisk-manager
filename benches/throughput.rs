//! How fast the events arrive, and how much memory each one allocates, from a server in
//! the same process. See `PERFORMANCE.md`.
//!
//!     cargo bench --bench throughput

use asterisk_manager::{Manager, ManagerOptions, Update};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_stream::StreamExt;

const EVENTS: usize = 10_000;
const ROUNDS: usize = 7;

/// Counts the allocations of the whole process.
struct Counting;

static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

fn count(size: usize) {
    ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    BYTES.fetch_add(size as u64, Ordering::Relaxed);
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        System.alloc(layout)
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(size);
        System.realloc(block, layout, size)
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        System.dealloc(block, layout)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// As a real server sends it, with 22 headers.
const EVENT: &str = "Event: Newexten\r\nPrivilege: dialplan,all\r\n\
    Timestamp: 1700000000.123456\r\nChannel: PJSIP/100-00000001\r\nChannelState: 6\r\n\
    ChannelStateDesc: Up\r\nCallerIDNum: 100\r\nCallerIDName: Ana\r\n\
    ConnectedLineNum: <unknown>\r\nConnectedLineName: <unknown>\r\nLanguage: en\r\n\
    AccountCode: \r\nContext: default\r\nExten: 200\r\nPriority: 3\r\n\
    Uniqueid: 1700000000.42\r\nLinkedid: 1700000000.42\r\nChanVariable: CUSTOMER=42\r\n\
    ChanVariable: CAMPAIGN=summer\r\nExtension: 200\r\nApplication: Dial\r\n\
    AppData: PJSIP/200,30\r\n\r\n";

#[derive(Clone, Copy, PartialEq)]
enum Reads {
    Events,
    Messages,
    Both,
}

async fn round(reads: Reads) -> (Duration, u64, u64) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let options = ManagerOptions {
        port: listener.local_addr().unwrap().port(),
        host: "127.0.0.1".to_string(),
        username: "bench".to_string(),
        password: "test".to_string(),
        events: true,
    };
    let events = EVENT.repeat(EVENTS);
    let (start, started) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let mut client = BufReader::new(listener.accept().await.unwrap().0);
        let mut line = String::new();
        while line != "\r\n" {
            line.clear();
            client.read_line(&mut line).await.unwrap();
        }
        let answer = b"Response: Success\r\nActionID: rust-ami-login\r\n\r\n";
        client.write_all(answer).await.unwrap();
        started.await.unwrap();
        client.write_all(events.as_bytes()).await.unwrap();
        client
    });

    let mut manager = Manager::new_with_buffer(EVENTS + 10);
    manager.connect_and_login(options).await.unwrap();
    let events = match reads {
        Reads::Messages => None,
        _ => Some(manager.all_events_stream().await),
    };
    let messages = match reads {
        Reads::Events => None,
        _ => Some(manager.messages_stream().await),
    };

    let before = (
        ALLOCATIONS.load(Ordering::Relaxed),
        BYTES.load(Ordering::Relaxed),
    );
    let begin = Instant::now();
    start.send(()).unwrap();
    let read_events = async {
        if let Some(mut events) = events {
            for _ in 0..EVENTS {
                events.next().await.unwrap().unwrap();
            }
        }
    };
    let read_messages = async {
        if let Some(mut messages) = messages {
            for _ in 0..EVENTS {
                let update = messages.next().await.unwrap();
                assert!(matches!(update, Update::Message(_)), "{update:?}");
            }
        }
    };
    tokio::join!(read_events, read_messages);
    let time = begin.elapsed();
    let allocations = ALLOCATIONS.load(Ordering::Relaxed) - before.0;
    let bytes = BYTES.load(Ordering::Relaxed) - before.1;
    server.await.unwrap();
    (time, allocations, bytes)
}

fn main() {
    println!("| Runtime | Reads | Events per second | Allocations per event | Bytes per event |");
    println!("|---|---|---|---|---|");
    let mut one_thread = tokio::runtime::Builder::new_current_thread();
    let mut many_threads = tokio::runtime::Builder::new_multi_thread();
    for (name, builder) in [
        ("One thread", &mut one_thread),
        ("Many threads", &mut many_threads),
    ] {
        builder
            .enable_all()
            .build()
            .unwrap()
            .block_on(measure(name));
    }
}

async fn measure(runtime: &str) {
    for (name, reads) in [
        ("`all_events_stream`", Reads::Events),
        ("`messages_stream`", Reads::Messages),
        ("Both", Reads::Both),
    ] {
        let mut rounds = Vec::new();
        for _ in 0..ROUNDS {
            rounds.push(round(reads).await);
        }
        // The median is not affected by one slow round.
        rounds.sort();
        let (time, allocations, bytes) = rounds[ROUNDS / 2];
        let events = EVENTS as f64;
        println!(
            "| {runtime} | {name} | {:.0} | {:.1} | {:.0} |",
            events / time.as_secs_f64(),
            allocations as f64 / events,
            bytes as f64 / events
        );
    }
}
