# Reviewing a change

For a person or an agent. The rules behind the questions are in
[CONTRIBUTING.md](CONTRIBUTING.md): "Designing a change" and "Compatibility".

## Correct

- Does each item of the issue hold, and does a test prove it?
- Does each header, unit, default and limit match the source of Asterisk, in every version?
- What happens with a missing, empty, repeated, escaped or huge value? With a lost
  connection, two calls at the same time, or a caller that stops waiting?
- Can it panic, wait forever, or act on something other than what the caller asked?
- What else uses the files that changed? For example, `tests/asterisk/Dockerfile` compiles
  with `Cargo.toml` alone, and the fuzz targets and the CI have their own steps.

## Compatible

- Does an application written for the last release see any difference: API, JSON, `Debug`,
  errors, order, time?
- What in the new API cannot change later? What would a user get wrong?

## Simple

- *Reuse:* does it write again something that the crate has? Name the helper.
- *Simplification:* is there state that can be derived, a copy with a small variation, deep
  nesting or dead code? Name the simpler form.
- *Efficiency:* does it repeat work or copy data for each message, or hold more than it
  needs in a long task? Name the cheaper form.
- *Altitude:* does it fix the cause, or add a special case to shared code? Name the more
  general change.

## Explained

- Is every claim of the README, the documentation, the CHANGELOG and the examples true? Run
  the examples that changed.
- Do the tests fail when you break the code? Try some mutations. Which ones could fail
  sometimes?

## Reporting

- Order the findings by severity. Each has its file and line, a concrete scenario, and
  whether you ran something or only read.
- Separate defects from suggestions, and mark what cannot change after the release.
- "No defects found" is a valid answer. Do not report style that `cargo fmt` and Clippy
  accept.
