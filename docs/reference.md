# How Code Craft works

[Installation](../README.md#install-from-github) · [Managing the plugin](usage.md)

## Client integration

Both clients use the same [working rules](../plugins/code-craft/context/session-rules.md),
skills, and Rust binary. The rules ask the agent to keep replies brief by
default. Ask for details whenever you want a fuller explanation.

### Codex CLI

The [hook commands](../plugins/code-craft/hooks/hooks.json) pass JSON on
standard input to `bin/code-craft hook`.

- `SessionStart` runs `session-start` on startup, clear, and compaction.
  A resumed session keeps its existing context.
- `SubagentStart` runs `session-start` for the child. To avoid repeating
  inherited rules, it checks the first 256 MiB of the child's transcript
  for a developer message starting with the rules heading. It adds the
  rules if it can't read that file. It keeps no copy of the transcript.
- `UserPromptSubmit` runs `turn-start` to snapshot the workspace.
- `Stop` runs `finish-check` to decide whether to request a review.

### Oh My Pi

The [OMP extension](../omp.ts) adds the rules to the system prompt during
`before_agent_start` and resolves skill names to local files. It takes
snapshots for the main agent. A `session_stop` review reminder continues
the same task, so the review sees the changes from the original prompt.
OMP runs the extension with the user's permissions.

## Finish check

When a turn changes source or test files, the plugin checks whether the
agent ran `change-facts` after edits began. If it didn't, the plugin sends a
[single reminder](../plugins/code-craft/context/finish-check.md) with the
findings and asks the agent to review and update its answer.

A marker records that the command ran. It can't prove the agent read the
report or reviewed later edits. A review in a parent or nested workspace
can also count for the same session. The agent can write markers itself.

The plugin lets a turn finish without a reminder if the snapshot is missing,
too large, or incompatible with the current workspace. Changes limited to
docs, configuration, data, generated files, or nested repositories also
skip the reminder.

## Reading the change report

From the root of a built checkout, run the following command. Change
`.` to a project path to inspect another directory.

```sh
plugin=plugins/code-craft
"$plugin/bin/code-craft" \
  facts . --no-mark
```

Use `--json` for structured output. Omit `--no-mark` to record the review.
The binary checks `CODEX_THREAD_ID` and `CODEX_SESSION_ID`. In OMP, the
[skill script](../plugins/code-craft/skills/review-own-diff/scripts/change-facts)
passes along `PI_SESSION_ID` as the thread ID. If it can't find the named
record it tries the most recent record in the workspace.

Without a usable record, including one older than 12 hours, the report
compares uncommitted changes against HEAD in Git. Outside Git it needs
a starting record. If the review marker can't be written, the command still
prints its report and warns on standard error.

### What gets flagged

The report lists changed files, line counts, renames, additions, deletions,
and the largest edits. It separates source, tests, and docs.

- **Existing code** — new guards or error handling around old code, rewritten
  or growing functions, changed signatures, and repeated edits.
- **New code** — long or nested functions, shared state, and helpers that
  only forward a call. A text scan also flags short helpers added to existing
  files when it finds one possible call site. Verify references before inlining.
- **Imports** — potential cycles and dependencies from core logic to outer
  layers, based on supported local import patterns and directory names.
- **Tests and docs** — new tests, removed or changed test lines, and edits
  to existing documentation.

Tree-sitter parses JavaScript, TypeScript, Python, Rust, Swift, and Go.
Parsing covers up to 150 eligible source files, each at most 1 MiB. Time
limits can shorten the scan. The report lists work skipped because of limits.

## Snapshot limits

In Git, the starting tree includes uncommitted edits. The plugin checks
the reflog when HEAD moves. Commits, amends, cherry-picks, reverts, and
resets stay in the comparison. It accounts for incoming changes from
checkouts, pulls, merges, and rebases. A merge finished with `git commit`
can count as the agent's work. If the reflog can't explain the move, the
report falls back to HEAD and the finish check skips the reminder.

- Git snapshots store up to 32 MiB of uncommitted content, smallest files
  first. Larger files beyond this budget, files over 1 MiB, and files with
  Git filters use size and modification time. Unreadable files get a marker.
- Submodules and nested repositories use metadata for up to 5,000 files.
  Outside Git the plugin uses size and modification time and can count
  lines only for new files.
- Tracking stops above 2,000 uncommitted Git paths or 5,000 files outside
  Git. A nonregular root `.gitignore`, `.gitattributes`, or `.git/info/exclude`
  can also prevent tracking. The plugin skips the home directory outside
  Git and workspaces that overlap its state directory.
- Two sessions sharing a working directory can see each other's edits.

Git runs with optional locks off. Snapshot objects go into a separate
store. The plugin disables configured Git filter commands for its calls.
A filter added during a hook may escape that check. With a split index,
Git can refresh the timestamp of `.git/sharedindex.*` when reading it.

## State

**Snapshots can include uncommitted file contents.** Both clients use
the same local directories. The hooks write private state, while the
review command writes markers to a separate directory. Keep private
state outside the agent's writable roots when using a sandbox. Without
sandboxing the agent can also write to private state.

- **Private state** defaults to `~/.cache/code-craft` or
  `$XDG_CACHE_HOME/code-craft`. The plugin creates the directory with
  mode 0700 and a `.code-craft-state` marker. It uses an existing directory
  only if the user owns it and it is empty or has that marker.
  Each workspace has a directory keyed by its path, with session records,
  snapshot objects, and maintenance timestamps.
- **Review markers** default to `/tmp/code-craft-<uid>`. The hooks read
  user-owned regular files up to 4 KiB and treat them as untrusted data.
- **Temporary objects** used by the report go in the private workspace
  directory if writable, otherwise under `/tmp`. The command removes them
  on completion. Maintenance removes abandoned temporary stores in private
  state after an hour. The system handles cleanup in `/tmp`.

During turn startup the plugin checks for stale records at most once a
day. It prunes inactive records and workspace directories after 14 days.
It checks each workspace's snapshot store at most every 10 minutes and
clears it above 256 MiB. Other sessions using that store may then lose
their starting snapshot.

## Switches

Set these in the environment that starts Codex or OMP.

- `CODE_CRAFT=off` disables the hooks and clears the current session's
  turn record at the next prompt.
- `CODE_CRAFT_FINISH_CHECK=off` disables only the review reminder.
- `CODE_CRAFT_STATE_DIR` overrides the private state directory.
- `CODE_CRAFT_DROP_DIR` overrides the review marker directory. The agent
  needs write access here to record a review.

Use absolute paths for both directory overrides.

## Errors and timeouts

Hook errors allow the session to continue. The binary logs handled errors
in `errors.log` in private state, with the time, hook, stage, and error kind.
A watchdog can end a hook without logging. The deadlines are 5 seconds for
session start, 12 seconds for turn start, and 25 seconds for the finish check.

A single Git command has an 8-second limit. If a snapshot times out in Git,
the plugin skips new snapshots for that workspace for 10 minutes.
