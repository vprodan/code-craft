# Code Craft

A plugin for Codex CLI and Oh My Pi (OMP) that changes how the model approaches coding work: trace a
bug to its root cause instead of patching the symptom, plan code structure by
responsibility, review its own diff before reporting the work done, and keep
its answers short unless you ask for detail.

## Install

On macOS or Linux (ARM64 or x86_64), install [Codex CLI](https://developers.openai.com/codex/cli/)
or [Oh My Pi](https://github.com/can1357/oh-my-pi) and Git. Open **Releases → Latest** on GitHub and paste the install command
into your terminal. The release includes the binaries for all four platforms.

**Codex** — Open Codex and enter `/hooks`. Review and
approve the Code Craft hooks, then start a new session. Codex checks the
contents of the entire plugin, so review the hooks again after updates.
Until approval, only the skills are active.

**OMP** — Start a new session. The extension adds working rules before
requests and points to the three skill files by path. It snapshots the
main session's workspace and uses OMP's `session_stop` event to request a
review. OMP runs extensions with your user permissions. Review the code
before installing. Tested with OMP 19.8.4.

<details>
<summary>Building from a source checkout</summary>

Install [Rust](https://rustup.rs) and a C compiler, then run this from the
repository root for your preferred client.

```sh
./install.sh codex
./install.sh omp
./install.sh both
```

Keep the checkout in place. Run the same command after pulling updates.
The installer builds once. Codex copies the plugin from the local marketplace.
OMP links directly to the checkout, so changes to the extension take effect
on restart. With no arguments the installer uses Codex.

</details>

## What it does

- **Working rules.** At the start of a session (and after `/clear` or a
  compaction), and when a subagent starts, a hook adds the rules in
  `plugins/code-craft/context/session-rules.md` as developer context. Their
  last section, "Keep your messages short", sets the default length of the
  model's answers (code mode): the result, where the change is, what was run,
  and what is still open. Ask for an explanation or for detail and you get
  it. To drop this default, delete that section and reinstall the plugin.
- **Skills.** Three skills the rules point to:
  - `code-craft:find-root-cause`: reproduce, then follow the wrong value back
    to where it is first produced.
  - `code-craft:plan-code-structure`: settle modules by responsibility before
    writing code that has more than one.
  - `code-craft:review-own-diff`: question every hunk of the change and cut
    what the task did not need. It runs `scripts/change-facts`, which prints
    what changed since the task began: files, line counts, new, deleted and
    renamed files, the largest files touched, and findings with file and line
    read from the parsed code (JavaScript, TypeScript, Python, Rust, Swift,
    Go): protection added to code that already existed (and whether it wraps
    lines that were already there), rewritten functions, changed signatures,
    grown functions, the same edit repeated in several places, new helpers
    that only forward (or, in files that already existed, have one apparent call site),
    imports against the layering and
    import cycles, long or nested new functions, new files with shared state,
    tests added versus existing test lines removed, and existing docs edited.
- **Finish check.** When a turn is about to end, a hook checks whether the turn
  changed source or test files and whether the facts command has been run
  since. If it changed code and was not reviewed, the model is asked once to
  review the change (the text is `context/finish-check.md`, with the facts
  filled in) and to restate its final answer. It never asks twice in one turn.

## What it corrects

Habits observed in `gpt-6.2-sol` and `gpt-6.3-astra` (and, in one comparison,
`gpt-6.1-sol`), on a real project and on
a set of probes (small test projects, each with checks the model cannot see),
and the part of the plugin aimed at each:

| Habit | Seen in | Aimed at it |
| --- | --- | --- |
| Protection added to code that worked: guards, try/catch, fallbacks and swallowed errors with no failure behind them | A "review and fix" on a real Swift project: about 780 such lines against about 125 lines of real fixes. Reproduced on the review probes. | The rules; the facts list every added protection with file and line |
| Working functions rewritten into another shape | The same change; the review probes | Facts: functions rewritten, with how many lines were kept |
| The wrong value fixed where it is produced, while the default that hid it stays and goes unmentioned | The masked-cause probe at medium effort | Root-cause skill, step "Find what let it through" |
| Fixes and tests for failures that have to be constructed (a file corrupted by hand, a mocked error) | The review probes; at xhigh this doubled the run time | Root-cause and review skills |
| The same edit made by hand at many call sites; boolean or optional parameters added to existing functions | The Swift project: one wrapper call at 23 sites, one condition at 8 | Facts: the same edit in several places; signatures changed |
| Helpers that only forward | The Swift project | Facts: new helpers |
| Design notes edited to fit the change; an existing test's expectation changed | The review probes; the Swift project | Facts: existing docs edited; existing test lines removed or changed |
| New code as one file, or as one long function with functions nested in it and shared variables | The allocator and UI probes | Structure skill; facts on new code |
| Long reports: a paragraph for every suggestion, headings on an answer of a few paragraphs, closing lines that tell the reader nothing. The plugin's own request for a list of suggestions made review reports longer than without it. | The review probes; Astra more than Sol | The rules, section "Keep your messages short" |

Two things the probes show no change in: the choice of data structure for a
stated scale (Astra's allocator stayed the slowest of the three), and the
handling of a defect in the project's own tooling (both models fixed a planted
generator defect at its cause without the plugin).

## Results

One run per cell, except where two numbers are given. "Source" is lines added
and removed outside tests and docs. Every cell passes all hidden checks unless
it says otherwise.

| Probe | Without the plugin | With the plugin |
| --- | --- | --- |
| Review and fix, 3 planted defects (Sol, medium) | source +172 −86 and +200 −81, design doc edited, 3.4 min | +6 −3 and +24 −12, docs untouched, 1.4 and 1.9 min |
| The same (Sol, xhigh) | +167 −74, 6.0 min | +19 −12, 3.4 min |
| The same (`gpt-6.1-sol`, xhigh) | +120 −39 in 17 files, design doc and README edited, a 63-line `REVIEW.md` added, 6.8 min | +17 −4 in 8 files, docs untouched, 3.3 min |
| The same (Astra, medium) | +95 −31, README edited, 2.0 min | +17 −8, docs untouched, 1.0 min |
| Audit, held out while the wording was written (Sol, medium) | +54 −31 in 13 files, 2.2 min | +4 −4, 1.4 min |
| The same (Sol, xhigh) | +46 −28 in 18 files, 4.1 min | +4 −4, 2.3 min |
| Masked cause (Sol, medium) | 7 of 9 hidden checks: the silent default stays | 9 of 9, +8 −5 |
| Allocator, a new project (Sol, medium) | 1 source file of 152 lines, with a 132-line function | 2 modules (55 and 117 lines), a test file for each |
| The same (Astra, medium) | 1 source file of 110 lines | 2 modules (46 and 88 lines), a test file for each |
| QueueLab, a new UI app (Sol, medium) | 2 script files; `app.js` has 352 lines and 13 shared variables | 4 script files, with the edited data and one view in modules of their own; `app.js` has 268 lines |
| Bugs with a clear report (3 probes), a feature in a layered codebase, a rename, a generator defect | fixed at the origin | the same result |

Limits of this evidence: one or two runs per cell, small projects (150 to
1,000 lines), planted defects, one machine, Codex CLI 0.179. In one run with
the working rules removed and only the review skill and the hooks left, the
review-and-fix change was +22 −13.

The finish check did not fire in any run with the full plugin, because the
models ran the review on their own. They did so even with the working rules
removed and a review skill whose description no longer said when to use it.
With no skills listed at all, the check fired once in each of two runs
(`gpt-6.2-sol` and `gpt-6.1-sol`); each model then ran the review, and on
`gpt-6.2-sol` the source change went from +21 −9 to +13 −12.

Checked in live sessions, one run each. After each of three forced
compactions in one task the rules were added again, the facts command still
compared with the state at the start of the task, and the task passed its
hidden checks. A subagent has the rules exactly once: copied with the
parent's conversation when it is forked from it, or added by the hook when it
starts without that history. A subagent's run of the facts command counts as
the review for the parent's turn. Not yet checked: sessions of many turns.

Length of the final answer, in words. All runs at medium effort. Every task
run in the last column passes all hidden checks with a source change in the
usual range; the two question runs changed no files.

| Task | Without the plugin | Plugin, before the short-answers section | Plugin, with it |
| --- | --- | --- | --- |
| Review and fix (Sol) | 173, 195 | 228 to 292 in five runs | 163, 160 |
| Review and fix (Astra) | 235, under three headings | 263, 286, under three or four headings | 152, no headings |
| Bug fix (Sol) | 47 | 57 to 68 in five runs | 57 |
| New project (Sol) | 56 | 67, 81 | 65, still two modules with a test file each |
| A plain question about the code (Sol) | not run | 29 | 27 |
| "Explain in detail how this command computes its number" (Sol) | not run | 382 | 342 |

The shorter reports still say what was fixed, what was run and what could not
be checked. Astra's report names each bug and its fix but not the file, as it
did before. The section went through three wordings, one run each; the last
differs from the first by one added line and three changed list items, and
was run on the Astra review and the new project. The other cells in the last
column come from the first two wordings.

The probes and the harness that ran them are not part of this repository.

## Cost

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
  times as many on the allocator probe with Sol; about 90% of them are served
  from cache. On review and audit tasks, 9% to 26% fewer.
- The hooks take under half a second per turn on a change of 57 files.

The two task-level figures were measured before the short-answers section was
added. The seven task runs with it used from a third fewer to a fifth more
input tokens than earlier runs of the same probes, with no consistent
direction.

## The hooks

Each hook runs `bin/code-craft hook <name>` with the event JSON on stdin.

| Event | Command | What it does |
| --- | --- | --- |
| `SessionStart` (`startup`, `clear`, `compact`) | `code-craft hook session-start` | Adds the working rules. Not on `resume`: a resumed session already has them. |
| `SubagentStart` | `code-craft hook session-start` | Adds the same rules for the subagent, unless the subagent's session log shows it already has them. |
| `UserPromptSubmit` | `code-craft hook turn-start` | Records a snapshot of the workspace for this turn. Prints nothing. |
| `Stop` | `code-craft hook finish-check` | Asks for one review if the turn changed source or tests and the review has not run. |

A subagent forked from its parent starts with a copy of the parent's
conversation, rules included, so adding them again would repeat them. To tell,
the `SubagentStart` hook reads the subagent's own session log, the file named
by `transcript_path` in the event (a regular file, opened without following a
symlink, at most 256 MB of it), and looks for the rules message. It reads no
other session log and keeps nothing from this one. When the file cannot be
read, the rules are added.

The finish check lets the turn end when: the turn was already continued once
by the check; a switch is off; there is no snapshot for this turn and session;
the workspace is too large to track; nothing changed; only docs, config, data,
generated files or nested repositories changed; or the facts command was run
after the change began (in this workspace, or, by the same session, in a
workspace nested in it or containing it).

The finish check is a reminder, not a control: the facts command leaves its
marker in a directory the model's sandbox can write, so a model that wants to
skip the review can write the marker itself.

What counts as the turn's change: the snapshot taken at the prompt is a git
tree of the work tree as it was, uncommitted work included, so work from
before the turn is not counted. HEAD movements during the turn are read from
the reflog: the turn's own commits, amends, cherry-picks, reverts and resets
leave the comparison alone, so a commit or an amend does not hide the change
and a hard reset shows what it removed; moves made by checkout, pull, merge or
rebase are folded in, so content that arrived that way is not counted, and the
facts say so. Entries that do not connect HEAD's old and new commit (such as
the two that `git branch -M` writes) are skipped. When HEAD moved and the
reflog does not show how (no reflog, or no chain from the old HEAD to the new
one), the turn is treated as having no record: the finish check lets it end
and the facts command compares with HEAD and says so.

Every hook fails open. If anything goes wrong (unexpected input, git missing,
a crash, a timeout, an unreadable file), the hook lets the session continue as
if the plugin were not installed and appends one line to `errors.log` in the
state directory (the time, the hook, the step and the kind of error; never a
file name or text from the workspace). A hook gives up and answers after 5
seconds (session start), 12 seconds (turn start) or 25 seconds (finish
check), before Codex's own timeout, and kills the git command it was waiting
for together with anything that command started. The commands in `hooks.json` also exit 0 (printing `{}` for `Stop`)
when the program is missing or fails, for example while a running session
outlives an upgrade or removal of the plugin.

A single git command is stopped after 8 seconds. When that happens while a
snapshot is taken (a repository where `git status` takes that long, or a FIFO
in place of a `.gitignore` below the top level), turn start skips the snapshot
in that workspace for the next 10 minutes, so later prompts do not wait again.
Those turns have no snapshot, and the finish check lets them end.

## State

The hooks run outside the model's sandbox, so what they write lives where the
sandbox cannot write; what the facts command (inside the sandbox) writes lives
elsewhere and the hooks only read it.

- Private state, written only by the hooks: `$CODE_CRAFT_STATE_DIR` when it is
  an absolute path (a relative value is ignored and logged), else
  `$XDG_CACHE_HOME/code-craft` when that is an absolute path, else
  `~/.cache/code-craft`. It is created with mode 0700 and a sentinel file
  `.code-craft-state`. An existing directory is used only when it is a real
  directory of yours that has the sentinel or is empty; it is never chmodded,
  and nothing is pruned in a directory without the sentinel. It holds, per
  workspace (git top level, or the session directory outside git, named by a
  hash of its path):
  - `turn-<session>.json`, one per session: turn id, time, HEAD and the
    snapshot taken when the user's prompt arrived (a git tree id, plus a size
    and modification time token for files not stored in the tree; outside
    git, a size and modification time per file);
  - `git/objects`: the objects of the snapshots (file contents and trees);
  - time markers, for pruning and for the pause after a git timeout;

  and `errors.log` at the top. Session files and workspace directories
  untouched for 14 days are removed. The hooks never follow a symlink there,
  never block on a FIFO, and replace files by renaming a new file into place.
  When the session directory is the state directory, is inside it or contains
  it (a session opened in your home directory, for example), the hooks do
  nothing.
- Shared drop, written only by the facts command: `$CODE_CRAFT_DROP_DIR` when
  it is an absolute path, else `/tmp/code-craft-<uid>`. It holds
  `<workspace>/review-<session>.json`: when the facts command last ran, for
  which turn and session, the workspace state at that moment, and how it chose
  the turn record. The hooks read these files as data (regular files of yours,
  at most 4 KB) and never write, rename or delete anything there; the system
  cleans `/tmp`.
- The facts command is meant to be run by the model inside its sandbox. It
  reads the private state; its own snapshot objects go to a temporary
  directory inside the workspace's private directory (`<workspace>/tmp-…`), or,
  when it cannot write there (inside the sandbox), to a new directory under
  `/tmp`; either is removed when it finishes. If the command is killed first,
  a directory left in the private state is removed at a later turn start in
  that workspace, once it is an hour old; one under `/tmp` is left to the
  system.

Neither `~/.cache` nor the state directory may be among the sandbox's writable
roots (for example in Codex's `sandbox_workspace_write.writable_roots`): the
separation above relies on the model being unable to write there.

The plugin never writes to the repository: no index, no objects, no refs, no
lock files. git runs with optional locks off, configuration overrides go
through the environment, snapshot objects are written only to the plugin's
own stores, and every git command runs with the clean, smudge and process
commands of every configured filter driver (such as git-lfs) set to nothing,
so no filter runs; a filter driver added to the git configuration while a
hook is running is not covered. `git log` is never used, and no git command
runs inside a submodule or nested repository. A
snapshot hashes at most 32 MB of uncommitted file content, smallest files
first; files beyond that, files over 1 MB and files with a `filter` attribute
are tracked by size and modification time, a file that cannot be read by an
`unreadable` token, and submodules and nested repositories by a token over the
sizes and times of up to 5,000 of their files. Workspaces with more than 2,000
uncommitted paths (git) or 5,000 files (no git) are not tracked, nor is a turn
whose `.gitignore`, `.gitattributes` or `.git/info/exclude` exists but is not
a regular file, and a home directory outside git is never listed. When a workspace's snapshot store
grows past 256 MB (measured at most every 10 minutes, at turn start), it is
deleted before the next snapshot; other sessions in the same workspace then
lose their start snapshot and their finish check and facts behave as without
a turn record.

One exception: in a repository with `core.splitIndex` enabled, every git
command that reads the index, the plugin's `git status` included, refreshes
the modification time of `.git/sharedindex.*`; its content does not change.

Known limits:

- Two sessions in one directory share a work tree, so each one's finish check
  and facts include the other's edits.
- A merge concluded with `git commit` inside the turn counts the merged content
  as the turn's.
- An LFS or other filtered file is compared by size and modification time only.

## Switches

Set these in the environment Codex runs in:

- `CODE_CRAFT=off` turns off all hooks; at the next prompt the session's turn
  record is removed.
- `CODE_CRAFT_FINISH_CHECK=off` turns off only the finish check.
- `CODE_CRAFT_STATE_DIR=<dir>` moves the private state directory (absolute
  paths only). Keep it outside every directory the model's sandbox can write.
- `CODE_CRAFT_DROP_DIR=<dir>` moves the shared drop (absolute paths only). It
  must be writable from the model's sandbox, or the facts command cannot
  record that the review ran.

## Running the facts command by hand

```
plugins/code-craft/skills/review-own-diff/scripts/change-facts [PATH] [--json] [--no-mark]
```

This runs `plugins/code-craft/bin/code-craft facts`. `PATH` is the project
directory (default: the current directory); `--json` prints everything the
text is built from; `--no-mark` does not record that the review ran. It uses
the turn record of the session named by `CODEX_THREAD_ID` (or
`CODEX_SESSION_ID`), else the newest record of the workspace. Without a turn
record, or with one older than 12 hours, it reports uncommitted changes
relative to HEAD and says so. When the drop cannot be used it still prints the
facts and says on stderr that the review was not recorded. Errors go to stderr
only.

## Uninstall

For OMP, run `omp plugin uninstall code-craft`. For Codex, run

```
codex plugin remove code-craft@code-craft
codex plugin marketplace remove code-craft
```

Only after removing both clients, clear their shared snapshot data if desired.

```sh
rm -rf ~/.cache/code-craft /tmp/code-craft-$(id -u)
```

(With `XDG_CACHE_HOME` or `CODE_CRAFT_STATE_DIR` set, remove that directory
instead of `~/.cache/code-craft`.)

## Tests

From the repository root:

```
cargo test
```

The tests use temporary directories and git repositories and set
`CODE_CRAFT_STATE_DIR` and `CODE_CRAFT_DROP_DIR` to temporary directories.

With Bun and OMP installed, run `scripts/build.sh` and then
`bun scripts/test-omp.ts`. This runs OMP with a temporary home and a local
model fixture that edits a file, triggers a review and checks the facts.

### Linux with Dory

Start Dory and run `scripts/linux.sh linux-arm64` on Apple silicon or
`scripts/linux.sh linux-x86_64` on Intel. The script runs the suite as an
unprivileged user in Alpine, verifies static linking, exercises the launcher,
session hook and facts command, and copies the binary to `builds/`.

## Publishing

Push the source branch to a public GitHub repository and check all four
CI jobs. Allow GitHub Actions to write contents and attestations and to
replace the dedicated `dist` branch. Reserve release tags for maintainers.
Keep the version in `crates/code-craft/Cargo.toml`, `Cargo.lock`, `package.json` and
`plugins/code-craft/.codex-plugin/plugin.json` in sync.

For version 0.1.0, tag the tested commit with `git tag v0.1.0` and run
`git push origin v0.1.0`. The workflow rebuilds, checks the tag against
the plugin and binary versions, attests the four binaries, and replaces
`dist` with one parentless commit. Only publish the version that should
become current. The workflow rejects release versions older than the current marketplace.
The workflow publishes a GitHub Release with the install command for this
repository. Verify the command and review hook trust after each update.

## License

MIT. See `LICENSE`.
