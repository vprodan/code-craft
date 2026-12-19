---
name: review-own-diff
description: Review your own change before reporting it done, as the maintainer who has to live with it, and remove everything the task did not need. Use after any code change and before the final answer.
---

# Review your own diff

Do this after the change works and before you report. The question is not "is anything missing?" but "what here should not be here?" Most first drafts are too big.

## 1. Get the facts

Run the facts command that ships with this skill. Run it from the project directory:

```
sh <directory of this SKILL.md>/scripts/change-facts
```

It parses the code as it was when your current task began and as it is now, and prints what the change did, with file and line. In code that already existed it lists protection placed around working code, functions rewritten, signatures changed, the same edit repeated in several places, helpers that only forward, and imports that break the layering. In new code it lists long functions, shared state and oversized files. Each list says what its entries have to answer. Answer that for every entry. When a list ends with "and N more", find the rest in the diff.

The lists are where to start, not the whole review. A change can be wrong in ways a parser does not see, so read the complete diff as well, including new files.

If the work is in a repository below the directory you started in, pass that directory as an argument. If the command says its program is missing, tell the user, and review from `git diff` alone.

## 2. Question every hunk

For a change of a few lines this takes a moment. Do it anyway.

- **Needed?** Trace each hunk to the request or to the cause you found. If it traces to neither, revert it.
- **Protection.** For every added guard, try/catch, fallback, validation, retry or lock, name the failure you reproduced or the user reported. If there is none, remove it and mention the risk in your answer instead.
- **Constructed failures.** For each fix beyond what the user reported, check that normal use reaches it. If you had to damage a file, mock an error or call an internal function directly to show the failure, and the docs do not promise that case is handled, remove the fix and its test and list the idea as a suggestion.
- **Cause or symptom.** For a fix, check that the change is where the wrong value is first produced, not where it was noticed.
- **Layers.** Inline a helper or wrapper that has one caller, or that only forwards to another function.
- **Parameters and flags.** A new boolean or optional parameter on an existing function usually means two functions are sharing one name, or the caller should decide. Look for the simpler shape.
- **Repetition.** The same condition or edit at several call sites belongs in the one place those sites share.
- **Ripples.** A changed signature or return type that forces edits in many callers needs a stronger reason than tidiness.
- **Tests you changed.** An edited expectation in an existing test needs evidence that the old expectation was wrong.
- **Placement.** Check that each new piece is in the module that owns that concern, that no file gained a second responsibility or grew much larger, and that a reader would look for this code here.
- **Rewrites.** Revert working code you reimplemented because you preferred another shape, unless the task needed it.
- **Design notes.** Revert edits to a README or design document that describe protection you added or reword a documented decision. Keep only corrections to sentences your change made wrong.
- **Leftovers.** Remove debug output, scratch files, commented-out code, unused functions, compatibility aliases for names you just changed, and version bumps, changelog entries or documentation rewrites nobody asked for.
- **Comments.** Keep the ones that state a constraint, an invariant or a reason. Delete the ones that narrate the code, restate the task, or warn about things that cannot happen.

Compare the size of the diff with the size of the problem. A one-line cause with a 150-line fix deserves a second look. So does a fix that adds far more than it removes.

## 3. Cut, then recheck

Apply the removals. Rerun the tests and the original reproduction. Run the facts command again if you removed a lot.

## 4. Report

Say what changed and why, in terms of cause and effect. Say what you ran and what it showed. Say what you noticed and left alone, including risks you chose not to code against. Report verification once and plainly. The number of checks is not the point.
