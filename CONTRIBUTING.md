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
