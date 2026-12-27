---
name: blind-review
description: Review a finished change of this crate with an agent that did not see how it was made. Use after the tests pass and before opening or merging a pull request, or to review the whole crate.
---

# Blind review

## Start it

1. Commit the change, and create a worktree for the reviewer, so that it can experiment:
   `git worktree add --detach <path> <branch>`.
2. Save the issue in a file, and the files of the Asterisk source that matter.
3. Start **one** agent, with a smaller model than the author's if there is one. Give it the
   paths and the questions below. **Do not explain the change**, your doubts or your
   decisions: the reviewer would look where you already looked.
4. Remove the worktree when it finishes.

For a large change, one agent for each group of questions can work at the same time.

## What to tell the reviewer

- You did not write this change, and you get no explanation on purpose.
- Where the code, the issue and the source of Asterisk are, and the command that shows the
  diff. Read "Designing a change" and "Compatibility" in CONTRIBUTING.md.
- Work only in the worktree, and restore it. Do not commit, push, publish, use GitHub or
  start other agents.
- Report the findings by severity, each with its file and line, a concrete scenario, and
  whether you ran something or only read. Mark what cannot change after the release.
  "No defects found" is a valid answer.

## Questions

**Correct**

- Does each item of the issue hold, and does a test prove it?
- Does each header, unit, default and limit match the source of Asterisk, in every version?
- What happens with a missing, empty, repeated, escaped or huge value? With a lost
  connection, two calls at the same time, or a caller that stops waiting?
- Can it panic, wait forever, or act on something other than what the caller asked?

**Compatible**

- Does an application written for the last release see any difference: API, JSON, `Debug`,
  errors, order, time?
- What in the new API cannot change later? What would a user get wrong?

**Simple**

- *Reuse:* does it write again something that the crate has? Name the helper.
- *Simplification:* is there state that can be derived, a copy with a small variation, deep
  nesting or dead code? Name the simpler form.
- *Efficiency:* does it repeat work or copy data for each message, or hold more than it
  needs in a long task? Name the cheaper form.
- *Altitude:* does it fix the cause, or add a special case to shared code? Name the more
  general change.

**Explained**

- Is every claim of the README, the documentation, the CHANGELOG and the examples true? Run
  the examples that changed.
- Do the tests fail when you break the code? Try some mutations. Which ones could fail
  sometimes?

## After it

- Check each finding in the code or in a real server. Reviewers are wrong sometimes.
- For a defect, write the failing test first. For a cleanup, skip what changes the behavior
  or goes far beyond the change, and say what you skipped and why.
- Review again if the fix changed the public API or shared code.
- Turn what can happen again into a check in CI, or into a rule of CONTRIBUTING.md.
