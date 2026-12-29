# Performance

What an event costs, the bottlenecks found, and what was done about each. Measure before
you optimize: the first guess was wrong more than once.

## Measuring

```sh
cargo bench --bench throughput
```

A server in the same process sends 10,000 events of 476 bytes and 22 headers, all at once,
and the application reads them. The bench counts every allocation of the process.

- **The allocations are the same on every run,** so compare them first.
- **The time depends on the runtime most of all,** then on the machine and on what else
  runs. The bench uses both runtimes of Tokio. With many threads, the same version can
  give twice as much in one run as in another, depending on how the tasks are scheduled.
- **To compare two versions,** run them in turns, several times, on the same machine and
  the same runtime, and look at every run, not only at the median.

To measure a published version, copy `benches/throughput.rs` to `src/main.rs` of a new
project that depends on it, on `tokio` and on `tokio-stream`: it only uses the public API.
It needs 2.3.0 or later, which has `messages_stream`.

## Results

Events per second, the median of 5 runs in turns, on 4 cores of a 2.1 GHz Xeon in a
virtual machine:

| Runtime | Reads | 2.4.0 | After 2.4.0 | |
|---|---|---|---|---|
| One thread | `all_events_stream` | 74,200 | 89,300 | +20% |
| | `messages_stream` | 60,300 | 90,100 | +49% |
| | Both | 53,300 | 67,500 | +27% |
| Many threads | `all_events_stream` | 21,200 | 24,100 | +14% |
| | `messages_stream` | 17,900 | 23,200 | +30% |
| | Both | 13,800 | 19,700 | +43% |

With one thread, most rows had a run that was a fifth to a third slower than the others, so
take the differences as approximate. The allocations do not vary:

| Reads | Allocations per event, 2.4.0 | After 2.4.0 | Bytes per event, 2.4.0 | After 2.4.0 |
|---|---|---|---|---|
| `all_events_stream` | 214 | 171 | 13,463 | 13,100 |
| `messages_stream` | 262 | 172 | 16,216 | 12,587 |
| Both | 305 | 215 | 18,171 | 14,542 |

The application of the bench does nothing with the events.

## Where the time goes

Each step alone, for the event of the bench, after 2.4.0. These come from a program that
called each step 20,000 times, which is not in the repository:

| Step | Time | Allocations |
|---|---|---|
| Read the lines | 1.3 µs | 29 |
| Parse into an `AmiMessage` | 1.6 µs | 44 |
| Group the headers, and make the `AmiEvent` | 4.5 µs | 52 |
| Copy it for each stream | 1.4 µs | 43 |
| **Total of the work** | **about 9 µs** | **168** |
| Time for each event in the bench, one thread | about 11 µs | 171 |
| Time for each event in the bench, many threads | about 42 µs | 171 |

With one thread, almost all of the time is work. With many threads, most of it is the
handover between threads: an event goes from the reader to the dispatcher, and then to the
stream, and each one may have to wake up another thread.

## The state of `Live`

What `live::Live` adds for each event, with the three parts, 5,000 channels and 1,024 that
ended. One run of a program that applied each event 100,000 times, which is not in the
repository:

| Event | Time |
|---|---|
| `QueueMemberStatus`, in a queue of 10, 200 or 1,000 members | about 0.45 µs |
| `Newstate` | about 1 µs |
| `VarSet`, which changes nothing | about 0.4 µs |

[`calls`](src/live/calls.rs) adds up to 0.4 µs to each event, with 5,000 calls, and about
2.5 µs to the ones of a conference while 1,000 channels enter it.

The first version copied the whole queue to know whether it had changed: 63 µs with 200
members, and 340 µs with 1,000.

## Bottlenecks found

### Fixed after 2.4.0

**Each message was parsed twice, and the event was copied twice.** The dispatcher had
its own parser, and parsed the message again for `messages_stream`. Making an `AmiEvent`
from the parsed headers then copied all of them two times. Now `AmiMessage` is the only
parser, and the event takes the headers instead of copying them. This also removed code
that had to agree with the other parser.

### Fixed in 2.3.1

**The memory of a lost connection was kept for 10 seconds.** The ping of the heartbeat held
the manager while it waited for an answer that could not come. A program that lost its
connection 1,500 times in a row reached 894 MB in 2.3.0, and 6.4 MB in 2.3.1. The ping now
has a handle that does not keep the connection, and fails as soon as it closes.

## Known, and not done

Each one was tried in a copy of the code, both together:

| Change | Effect |
|---|---|
| Use the same buffer for every line | 23 allocations less for each event |
| Do not make the `AmiEvent` when nobody reads `all_events_stream` | Only helps `messages_stream`. An event that lacks a header would no longer be in the log |

With many threads, `messages_stream` went from 22,600 to 26,300 events per second,
`all_events_stream` from 23,900 to 25,000, and both from 19,500 to 20,600. With one thread
they were not measured, and could give more, because the work is most of the time there.

With many threads, fewer handovers would probably give more. For example, the reader could
give the dispatcher all the messages that have arrived at once. This was not tried.

## Many calls at the same time

The test in `volume` of `tests/integration.rs` has 300 calls at once: direct, busy, with a
menu, with a queue, and transferred by the phone. They wait until the test sees all of them,
and go on together. In a machine with 4 CPUs, with a build without optimizations, it reads
about 25,000 events, and is over in 21 to 24 seconds. No event was lost, and each call had
only its own steps, on Asterisk 20, 22 and 24.

The buffer of the test has 16,384 events. In a machine that is busy with other work, the
default one of 1,024 was too small once for a test with fewer calls: its trace said that it
was not complete.

It checks that nothing is lost or mixed, and does not look for a limit.

## For applications

- **If events are most of what the application does,** try Tokio with one thread:
  `#[tokio::main(flavor = "current_thread")]`. Slow work must then go to
  `spawn_blocking`, because it stops everything else. Measure it with your application.
- **Read only one stream.** `messages_stream` has everything, and
  `events::Event::from` makes a typed event without another stream.
- **Ask for fewer events.** `EventFilter` makes the server not send them, which is cheaper
  than any optimization here.
- **Do the slow work in another task.** A stream that is read too slowly loses events when
  its buffer is full: see "Slow Readers" in the [README](README.md#slow-readers).
