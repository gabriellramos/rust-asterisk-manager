# Instructions for agents

An async client for the Asterisk Manager Interface, published as `asterisk-manager`.

Read [CONTRIBUTING.md](CONTRIBUTING.md) before you change anything. "Designing a change" and
"Compatibility" apply to every change.

## Steps

1. Write the specification in an issue, as a list of items that can be tested.
2. Read the source of Asterisk for what the change depends on.
3. Write the tests and see them fail for the expected reason. Then write the code.
4. Read your own diff with the four questions of "Keep the code simple": reuse,
   simplification, wasted work, and the cause instead of the symptom.
5. Run the checks of CONTRIBUTING.md, also without features, and the integration tests
   when the change depends on the server.
6. Start a review with REVIEW.md and the `blind-review` skill, in an agent that did not
   see the work.
   Check each finding, and fix it with a failing test first.
7. Run the `/simplify` skill on the change of the issue, and apply what is worth it.
   Before the pull request of a version, run it on everything since the last tag, while
   the names of the new API can still change.
8. Open a draft pull request. Merge or publish only when a maintainer asks.

## Easy to miss

- `src/` must compile with the `rust-version` of `Cargo.toml`, also its unit tests: no
  `async ||` closures there.
- `tests/compatibility.rs` can only grow.
- Say what was not tested. If a test failed once, say it, with the cause.
- The repository is public: no names of companies, servers or people in issues, commits
  and tests.
