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
- **The time depends on the machine and on what else runs.** Run both versions on the same
  machine, one after the other and several times, and compare the medians.

To measure a published version, copy `benches/throughput.rs` to `src/main.rs` of a new
project that depends on it: it only uses the public API.

## Results

The median of 5 runs of the bench, on 4 cores of a 2.1 GHz Xeon in a virtual machine:

| Reads | Version | Events per second | Allocations per event | Bytes per event |
|---|---|---|---|---|
| `all_events_stream` | 2.4.0 | 22,400 | 214 | 13,463 |
| | after 2.4.0 | 23,900 (+7%) | 171 | 13,100 |
| `messages_stream` | 2.4.0 | 18,500 | 262 | 16,216 |
| | after 2.4.0 | 22,600 (+22%) | 172 | 12,587 |
| Both | 2.4.0 | 14,000 | 305 | 18,171 |
| | after 2.4.0 | 19,500 (+39%) | 215 | 14,542 |

This is the limit of the library, with an application that does nothing with the events.

## Where the time goes

Each step alone, for the event of the bench, after 2.4.0:

| Step | Time | Allocations |
|---|---|---|
| Read the lines | 1.3 µs | 29 |
| Parse into an `AmiMessage` | 1.6 µs | 44 |
| Group the headers, and make the `AmiEvent` | 4.5 µs | 52 |
| Copy it for each stream | 1.4 µs | 43 |
| **Total of the work** | **about 9 µs** | **168** |
| Time for each event in the bench | about 42 µs | 171 |

The work is less than a quarter of the time. The rest is most likely the handover between
tasks: an event goes from the reader to the dispatcher, and then to the stream. Handing a
message to another task and back took about 35 µs in the same machine.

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

`messages_stream` went from 22,600 to 26,300 events per second, `all_events_stream` from
23,900 to 25,000, and both from 19,500 to 20,600.

Fewer handovers would probably give more, because that is where most of the time goes. For
example, the reader could give the dispatcher all the messages that have arrived at once.
This was not tried.

## For applications

- **Read only one stream.** `messages_stream` has everything, and
  `events::Event::from` makes a typed event without another stream.
- **Ask for fewer events.** `EventFilter` makes the server not send them, which is cheaper
  than any optimization here.
- **Do the slow work in another task.** A stream that is read too slowly loses events when
  its buffer is full: see "Slow Readers" in the [README](README.md#slow-readers).
