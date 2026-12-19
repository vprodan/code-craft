---
name: find-root-cause
description: Trace a bug, failing or flaky test, crash, wrong output or slowdown back to the first place the program goes wrong, and fix it there with a small change. Use before editing code for any fix, and for "review and fix" requests.
---

# Find the root cause

A fix is finished when you can say, with evidence, why the problem happened, and your change removes that reason. A change that only stops the symptom is unfinished work, however many tests pass.

Scale the effort to the problem. An obvious one-line cause still gets a reproduction and a one-sentence explanation, and nothing more.

## 1. Reproduce it

Run the failing command or test and read the whole error, not only its last line. If the report has no reproduction, build the smallest one you can (a test or a short script) before you change anything.

If it fails only sometimes, find what the failing cases share: input size, ordering, timing, one specific value. Read logs and compare failing runs with passing ones until you can make it fail on demand. "Sometimes" nearly always means "always, under a condition nobody has named yet".

## 2. Walk back to the first wrong state

Start where the failure surfaced and ask where the bad value or state came from. Follow it upstream through callers, stored data, configuration and earlier steps. Stop at the first place where the program's state differs from what its author intended. The README, docs, tests and comments tell you what was intended. Everything after that point is a symptom.

Useful tools: printing the value at each hop, a debugger, comparing a passing case with a failing one, and `git log -S`, `git blame` or `git bisect` when it used to work.

## 3. State the cause in one sentence

"X happens because A does B when C." The sentence has to account for every observation: the exact error, which inputs fail and which do not, and why it is intermittent if it is. If something is left unexplained, you have not found the cause yet, so keep walking.

Check it cheaply before you fix anything. Name one more thing that must be true if you are right (another input that will fail, or one that will pass) and run it.

## 4. Fix it where it starts

Make the smallest change at the origin that makes the state right. Then look for the same mistake nearby: other entries in the same table, other callers of the same function, code copied from the same place. Check the other consumers of the value you corrected.

Leave the surrounding code alone. A root-cause fix is usually a few lines. If yours is growing new layers, parameters or files, stop and reread step 3.

## 5. Find what let it through

A wrong value that reached the output usually passed a point that should have stopped it: a lookup with a default, a fallback, a catch, or a validation that misses this case. Find that point on the path you just walked.

- If the project's own rules (README, docs, tests) say such a value must be rejected or reported, the missing check is a second defect, and the problem you just traced is the evidence for it. Fix it where the rules say it belongs, with its own test.
- If the rules are silent, leave the code alone and name the gap in your report: what it would let through again, and where.

## 6. Prove it

Run the reproduction again, then the existing tests. When the project has tests, keep the reproduction as a regression test that fails without your fix and passes with it.

## 7. Report it

Lead with the cause in one sentence and its location, then the fix, then what you ran. Say what let the problem through unnoticed and whether you changed that. If the user's own explanation turned out to be wrong, say so directly and show the evidence. List what you noticed and did not change.

## Symptom patches

If you are about to write one of these at or near the place where the problem surfaced, you are patching the symptom. Go back to step 2.

| What you are about to add | What it hides |
| --- | --- |
| A null check, optional chaining or default value | Why the value is missing |
| try/catch or except around the failing call | Why the call fails |
| A retry, backoff, sleep or longer timeout | Why it fails the first time, which is often not timing at all |
| A special case for the one input that fails | The rule that is wrong for a whole class of inputs |
| A conversion or cleanup in the consumer | The producer that hands out the wrong shape |
| A wrapper that checks before calling the original | The caller that passes bad arguments |
| State reset in test setup, or reordered tests | The code that leaks state |
| A changed expected value in a test | Whether the test or the code is right |
| A flag or parameter that switches the old behaviour off | Which behaviour is actually correct |

A guard is the right fix only when the missing or odd value is legitimate by design (the docs, types or tests say it can happen) and the code forgot that case. Handle it once, in the place the design says it belongs.

If the user explicitly asks for a mitigation such as a hotfix or a retry, do it, and say what the unresolved cause is. If they offered it only as a guess ("add retries or whatever it needs") and the evidence shows it would not have prevented the failure, fix the cause, leave the mitigation out, and explain why.

## Review-and-fix requests

An open request such as "review and fix this project" is finished when the defects that normal use runs into are fixed, each with a small change and a regression test, the existing tests pass, and your report lists the defects, the fixes, and the ideas you did not implement. More hardening does not make it more finished, and neither does a longer list of fixes.

- A finding is a defect a user of the project would hit in normal use. Through the project's own entry points (its commands, public API or UI), with the kind of input it is meant for, it gives a result the README, docs or tests say is wrong. Show it by running it.
- A failure you have to construct is not a finding. Examples are a file you corrupted by hand, a value outside any realistic range, a mocked error, a file swapped for a symlink, and an internal function called in a way no caller uses. Fix one only when the docs promise that this exact case is handled. Otherwise it is a hardening idea: describe it in the report with its trigger, and write no code and no test for it.
- Spend the review on what the code does with the input it is meant for. Read what the docs promise, and check that the code does it.
- Fix each finding at its origin, with a small change and a regression test. Most real defects need only a few lines, so a review that finds three defects usually changes a few dozen lines, tests included.
- Do not harden or rewrite working code along the way. That means no added guards, stricter validation, error propagation, rollback or recovery logic, wrappers, or tidier reimplementations without a demonstrated failure. List such ideas as suggestions, each with what it would cost and what it would buy.
- Keep the project's decisions and idioms. Code that is deliberately lenient, best-effort or unvalidated, and says so, is a design choice. If you disagree, say so in your report and leave the code as it is.
- Leave the design notes alone. Do not edit a README or design document to describe protection you added or to reword a decision. If your fix makes a sentence in the docs wrong, correct that sentence only.
- Ideas for better approaches belong in the report, ranked by value. Implement one only when the user asked for it.

Write the report in three parts: the defects, each with how to trigger it and how you fixed it; what you ran; and the suggestions you did not implement.
