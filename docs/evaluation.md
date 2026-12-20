# Code Craft evaluation

These observations come from small Codex CLI 0.179 trials on one machine.
The tasks used projects of 150 to 1,000 lines with planted defects and
hidden checks. Sol means `gpt-6.2-sol` unless specified. Astra means
`gpt-6.3-astra`. The probes and harness are outside this repository.
The results describe these runs only. They do not measure OMP performance.

## What prompted the tests

In a Swift review, the agent added about 780 lines of guards, fallbacks,
and other defensive changes alongside about 125 lines of fixes. It repeated
one wrapper call at 23 sites and one condition at eight. Other runs changed
test expectations or rewrote design notes to fit an edit.

The [review skill](../plugins/code-craft/skills/review-own-diff/SKILL.md)
asks the agent to justify each change. The trials below track whether the
agent still solved the problem while changing less unrelated code.

Two outcomes stayed the same. Astra's allocator remained the slowest of
the three implementations, and both models found the source of a planted
generator defect even without the plugin.

## Task results

The baseline runs used Codex alone. Each result represents one run unless
two counts are shown. Source counts
exclude tests and docs. All runs passed the hidden checks unless noted.
The plus and minus signs show lines added and removed. The review task
contained three planted defects. The audit task was held out while the
instructions were being written. The allocator and QueueLab UI tasks
started new projects. Other tasks included three bugs with clear reports,
a feature in a layered app, a rename, and a generator defect.

| Task | Base | Code Craft |
| --- | --- | --- |
| Review (Sol, medium) | source +172 −86 and +200 −81, design doc edited, 3.4 min | +6 −3 and +24 −12, no doc edits, 1.4 and 1.9 min |
| Review (Sol, xhigh) | +167 −74, 6.0 min | +19 −12, 3.4 min |
| Review (Sol 6.1, xhigh) | +120 −39 in 17 files, design doc and README edited, a report of 63 lines added, 6.8 min | +17 −4 in 8 files, no doc edits, 3.3 min |
| Review (Astra, medium) | +95 −31, README edited, 2.0 min | +17 −8, no doc edits, 1.0 min |
| Audit (Sol, medium) | +54 −31 in 13 files, 2.2 min | +4 −4, 1.4 min |
| Audit (Sol, xhigh) | +46 −28 in 18 files, 4.1 min | +4 −4, 2.3 min |
| Masked cause (Sol, medium) | 7 of 9 hidden checks: the default stays | 9 of 9, +8 −5 |
| Allocator (Sol, medium) | 1 file of 152 lines, with a function of 132 lines | 2 modules (55 and 117 lines), a test file for each |
| Allocator (Astra, medium) | 1 source file of 110 lines | 2 modules (46 and 88 lines), a test file for each |
| UI (Sol, medium) | 2 script files. `app.js` has 352 lines and 13 shared values | 4 script files, with the edited data and one view in separate files. `app.js` has 268 lines |
| Other tasks | fixed at the origin | the same result |

## What triggered the review

In one run with only the review skill and hooks active, the review-and-fix
change was +22 −13.

The finish check did not fire in any run with the full plugin, because the
models ran the review on their own. They did so even with the working rules
removed and a review skill whose description no longer said when to use it.
With no skills listed at all, the check fired once in each of two runs
(`gpt-6.2-sol` and `gpt-6.1-sol`). Each model then ran the review, and on
`gpt-6.2-sol` the source change went from +21 −9 to +13 −12.

Checked in live sessions, one run each. After each of three forced
compactions in one task the rules were added again, the facts command still
compared with the state at the start of the task, and the task passed its
hidden checks. A subagent has the rules exactly once: copied with the
parent's conversation when it is forked from it, or added by the hook when it
starts without that history. A subagent's run of the facts command counts as
the review for the parent's turn. Not yet checked: sessions of many turns.

## Answer length

Word counts at medium effort. The middle column shows the plugin without
its brevity rule. The last column shows the full plugin. All full-plugin
coding runs passed the hidden checks. The two questions changed no files.

| Task | Base | No rule | Full |
| --- | --- | --- | --- |
| Review (Sol) | 173, 195 | 228–292 | 163, 160 |
| Review (Astra) | 235 | 263, 286 | 152 |
| Bug fix (Sol) | 47 | 57–68 | 57 |
| Project (Sol) | 56 | 67, 81 | 65 |
| Question (Sol) | — | 29 | 27 |
| Detail (Sol) | — | 382 | 342 |

Ranges cover five runs each. A dash means no run. Astra used three headings
in the baseline review, three or four without the brevity rule, and none
with it. Sol's new project still had two modules with a test file each.
The last two tasks asked a plain question about the code and requested a
detailed explanation of a calculation.

The shorter reports still say what was fixed, what was run and what could not
be checked. Astra's report names each bug and its fix but not the file, as it
did before. The section went through three wordings, one run each. The last
differs from the first by one added line and three changed list items, and
was run on the Astra review and the new project. The other cells in the last
column come from the first two wordings.

## Context and cost

Measured from the per-request token counts in Codex's session logs.

- Always in context: about 950 tokens per session (the working rules, about
  810, of which the short-answers section is about 165, and three skill
  entries of about 47 each), added again after a compaction.
- Each skill the model opens adds its text: about 1,550 tokens for
  find-root-cause, 1,200 for plan-code-structure and 900 for review-own-diff.
  The facts output is 200 to 500 tokens for a typical change and about 1,500
  for a change of 7,600 lines.
- Context at the end of a task: 1,500 to 13,000 tokens more on small tasks. On
  review and audit tasks it is between 9,000 fewer and 1,000 more, because the
  model does less.
- Input tokens over the whole task: 7% to 92% more on small tasks, and 2.7
  times as many on the allocator probe with Sol. About 90% of them are served
  from cache. On review and audit tasks, 9% to 26% fewer.
- The hooks take under half a second per turn on a change of 57 files.

The two task-level figures were measured before the short-answers section was
added. The seven task runs with it used from a third fewer to a fifth more
input tokens than earlier runs of the same probes, with no consistent
direction.
