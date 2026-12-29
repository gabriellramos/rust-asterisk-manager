# Contributing

## Checks

CI runs these commands, and you can run them locally:

```sh
cargo fmt --all --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
```

## Language

The repository is public, so everything in it is in technical English: code, comments,
tests, documentation, commits, issues and pull requests.

## Designing a change

Each rule here comes from a defect that a review or a real server found.

**Start from the server**

- Read what Asterisk does in its source, in the versions that CI covers, and confirm it
  in a test with a real server. Its documentation can be wrong: `RingTime` is in seconds
  in one event and in milliseconds in another.
- Ask of each value: what is its unit, can it be missing or repeated, does the server
  escape or split it, and what does it do with an empty one? An empty channel in `Setvar`
  sets a global variable.
- Do not suppose an order between events, or that an event always has every channel.

**Write the test first**

- The issue is the specification. Each item of it needs a test that fails before the
  change, for the expected reason.
- A test that fails sometimes has a cause. Find it before you change the test.

**Keep the code simple**

- **Reuse:** look for a helper before you write one, in the module and next to it.
- **Simplify:** no state that can be derived, no copies with small variations, no dead
  code. Prefer an early return to more nesting.
- **Do not waste work:** each message of a busy server goes through the parser and the
  dispatcher, so avoid copies and allocations there. Measure before and after, and add
  what you find to [PERFORMANCE.md](PERFORMANCE.md). A task that lives long holds only
  what it needs: a strong reference to the manager keeps its connection open.
- **Fix the cause, not the symptom:** if a change adds a special case to shared code,
  look for the more general change under it.

**Think of who uses it**

- What is published cannot change, so review names, types and defaults before. A wrong
  or empty value should fail before it is sent, not act on something else.
- Every public item has documentation, which says what the code does, also when the
  server omits something. Run the examples that you change.
- Never show a password, in `Debug` or in the log.

## Review

After the tests pass, someone who did not write the change reviews it, without an
explanation from the author: only the issue, the diff and the source of Asterisk. Small
fixes to the documentation do not need it.
[REVIEW.md](REVIEW.md) has the questions. For agents, the
[`blind-review`](.claude/skills/blind-review/SKILL.md) skill says how to start one.

- The author checks each finding before acting on it, and writes a failing test for each
  defect.
- Review again after a fix that changes the public API or shared code.
- Another reading looks for what can be simpler: at the end of each issue, and before each
  version on everything since the last one. After a version is published, the names of its
  API cannot change.
- A finding that can happen again becomes a check in CI. If that is not possible, it
  becomes a rule above.

## Integration tests

`tests/integration.rs` runs against a real Asterisk server, and SIP
phones played by [SIPp](https://sipp.sourceforge.net). With Docker, this
builds and runs everything:

```sh
docker compose -f tests/asterisk/docker-compose.yml run --rm --build tests
```

While changing the code, it is faster to keep the server up and use Cargo:

```sh
docker compose -f tests/asterisk/docker-compose.yml up -d --build --wait
cargo test --features tls --test integration -- --ignored --skip volume::
cargo test --features tls --test integration -- --ignored volume::
docker compose -f tests/asterisk/docker-compose.yml down
```

- The test in `volume` has hundreds of calls at the same time, so it runs alone, after the
  others. With the container, it is `run --rm tests --ignored volume::`.
- `ASTERISK_VERSION` selects the Asterisk version (default `22`). CI covers 20, 22 and 24.
- `AMI_TEST_PORT` and `AMI_TEST_TLS_PORT` change the ports, if 5038 or 5039 are already in
  use. Set them for both commands.
- The server image has only the modules listed in `tests/asterisk/modules.conf`.
  Add a line there when a test needs another one.
- To add a SIP scenario, put the XML in `tests/asterisk/sipp`, then add a service
  in `docker-compose.yml` and an endpoint with the same name in `pjsip.conf`.
  Include `[service]` in its tags and branches, as the others do: SIPp builds them
  from the process ID, which is 1 in every container, and Asterisk confuses
  phones that use the same ones.

Add an integration test when a change depends on what Asterisk sends or accepts.
Tests run in parallel on the same server, so identify calls by a unique ID.
A test that puts callers in a queue needs its own queue in
`tests/asterisk/queues.conf`, and only one run of the suite can use a server at a
time: callers of another run would be ahead in the same queues.

## What has no type

[`scripts/coverage.py`](scripts/coverage.py) compares the events and the actions that Asterisk
documents with the types of this crate. It needs Python 3.9 and the whole source of Asterisk:

```sh
git clone --depth 1 --branch 22 https://github.com/asterisk/asterisk.git ../asterisk
scripts/coverage.py list ../asterisk               # which ones have no type
scripts/coverage.py headers ../asterisk            # the headers that a type leaves out
scripts/coverage.py diff ../asterisk-20 ../asterisk # what changed between two versions
scripts/coverage.py skeleton ../asterisk MCID      # the start of a type
```

- What is left out on purpose is in [`scripts/left_out.txt`](scripts/left_out.txt), with the
  reason.
- The skeleton only has the names. The documentation does not say the type of a header, nor
  when it is missing, and it can be wrong: read the C source, and confirm it with a test.
- Do not copy the texts of the documentation, which has another license.
- Its tests are `python3 -m unittest discover scripts`.

## Fuzzing

`fuzz/` feeds random input to the message parser and to the action serializer. It
needs a nightly Rust and [`cargo-fuzz`](https://github.com/rust-fuzz/cargo-fuzz):

```sh
mkdir -p fuzz/corpus/incoming_message
cargo +nightly fuzz run incoming_message fuzz/corpus/incoming_message \
    fuzz/seeds/incoming_message -- -dict=fuzz/ami.dict -max_total_time=60
```

The other target is `outgoing_action`. What they check is in `src/fuzzing.rs`. When
one finds a bug, add a unit test with the input to the fix.

## Versions and releases

- One release groups several issues, tracked by a milestone. Merged changes wait
  under `Unreleased` in `CHANGELOG.md`.
- A patch release goes out on its own only for security fixes, data loss or regressions.
- `rust-version` in `Cargo.toml` is the oldest Rust that the library supports, with
  every feature. Raising it needs a minor version. `tests/` and `examples/` can use
  newer versions, but not the unit tests in `src/`: their syntax must also be valid.

## Compatibility

An application that works with one version must keep working after an upgrade,
without changes. This includes the API, the serialized format and the default
behavior.

- **Add, do not change.** A new behavior is a new function or option, and the
  existing one stays as it is. For example, `send` returns refused actions as an
  error, and `send_action` still returns them as `Ok`.
- **Deprecate, do not remove.** When there is a better way, mark the old one with
  `#[deprecated]`, and say what to use instead. It keeps working, with its tests.
- **Leave room to grow.** New structs have private fields and methods to set them.
  New enums are `#[non_exhaustive]`. The older types are not like this, so they
  cannot have new fields or variants: put new data in a new type.
- **Fixing a bug may change what an application sees.** Keep the format and the
  signatures, and describe the change under "Compatibility Notes" of the release.

There are two exceptions. A minor version may need a newer Rust, because the
dependencies do. A security fix may break compatibility when there is no other way,
and the release notes must say so.

A major version is the last resort, for something that cannot be done by adding. It
only removes what an earlier release has already deprecated, when that is possible,
and comes with a migration guide.

CI checks this in two ways. `cargo semver-checks` compares the API with the last
release. `tests/compatibility.rs` is an application written for the first versions of
2.x: only add to it, never change it to make a new version pass. It does not cover
everything, so review the behavior too, and add what is missing.

## Releasing

Open a pull request that:

1. sets the version in `Cargo.toml`, and in the examples of `README.md`;
2. moves `Unreleased` in `CHANGELOG.md` to a section with the version and the date;
3. adds the release notes as `.github/releases/vX.Y.Z.md`, from `TEMPLATE.md`.

After the merge, `release.yml` repeats every check and waits for a maintainer's
approval. Then it publishes to crates.io, creates the tag, and creates the GitHub
release with the package attached. A version that already has a tag is ignored.

If it fails halfway, run the failed job again: it continues from where it stopped.

To publish a patch when `master` already has changes for the next minor version, use
a maintenance branch, such as `2.2.x`, created from the last tag of that version:

1. allow the branch in the `release` environment, with a rule of the type *Branch*;
2. open the pull request to that branch, with only the fix, and add the branch to
   `branches` in `release.yml` and `rust.yml`;
3. after the release, bring its changelog section and release notes to `master`.

This needs a one-time setup:

- **GitHub**, *Settings > Environments*: an environment called `release`, with
  *Required reviewers* and deployment limited to `master` and to the maintenance
  branches. The workflow does not publish without the reviewers.
- **crates.io**, *Settings > Trusted Publishing* of the crate: this repository,
  the workflow `release.yml` and the environment `release`.
