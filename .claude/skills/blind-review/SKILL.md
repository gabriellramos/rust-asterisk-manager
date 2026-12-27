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
   paths and [REVIEW.md](../../../REVIEW.md). **Do not explain the change**, your doubts or your
   decisions: the reviewer would look where you already looked.
4. Remove the worktree when it finishes.

For a large change, one agent for each group of questions in REVIEW.md can work at the same time.

## What to tell the reviewer

- You did not write this change, and you get no explanation on purpose.
- Where the code, the issue and the source of Asterisk are, and the command that shows the
  diff. Read REVIEW.md, and "Designing a change" and "Compatibility" in CONTRIBUTING.md.
- Work only in the worktree, and restore it. Do not commit, push, publish, use GitHub or
  start other agents.

## After it

- Check each finding in the code or in a real server. Reviewers are wrong sometimes.
- For a defect, write the failing test first. For a cleanup, skip what changes the behavior
  or goes far beyond the change, and say what you skipped and why.
- Review again if the fix changed the public API or shared code.
- Turn what can happen again into a check in CI, or into a rule of CONTRIBUTING.md.
