# Contributing

## Checks

CI runs these commands, and you can run them locally:

```sh
cargo fmt --all --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
```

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
cargo test --features tls --test integration -- --ignored
docker compose -f tests/asterisk/docker-compose.yml down
```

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
- Changes that break the public API or the serialized format wait for the next
  major version. CI checks the API with `cargo semver-checks`, which does not
  detect changes in behavior, so describe those in the pull request.

## Releasing

Open a pull request that:

1. sets the version in `Cargo.toml`, and in the examples of `README.md`;
2. moves `Unreleased` in `CHANGELOG.md` to a section with the version and the date;
3. adds the release notes as `.github/releases/vX.Y.Z.md`, from `TEMPLATE.md`.

After the merge, `release.yml` repeats every check and waits for a maintainer's
approval. Then it publishes to crates.io, creates the tag, and creates the GitHub
release with the package attached. A version that already has a tag is ignored.

If it fails halfway, run the failed job again: it continues from where it stopped.

This needs a one-time setup:

- **GitHub**, *Settings > Environments*: an environment called `release`, with
  *Required reviewers* and deployment limited to `master`. The workflow
  does not publish without the reviewers.
- **crates.io**, *Settings > Trusted Publishing* of the crate: this repository,
  the workflow `release.yml` and the environment `release`.
