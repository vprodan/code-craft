# Code Craft

Code Craft helps Codex CLI and Oh My Pi (OMP) trace bugs to their cause,
plan how to split code across modules, and review their own changes before
finishing a task.

## Install from GitHub

You need Git and either [Codex CLI](https://developers.openai.com/codex/cli/)
or [Oh My Pi](https://github.com/can1357/oh-my-pi). Run the commands for
your client in a terminal. The `dist` branch includes prebuilt binaries
for macOS and Linux on ARM64 and x86_64.

### Codex CLI

```sh
codex plugin marketplace add \
  vprodan/code-craft@dist
codex plugin add \
  code-craft@code-craft
```

In Codex, open `/hooks` to review and approve Code Craft, then start a new
session. Only the skills work until you approve the hooks. Repeat this step
after updates.

### Oh My Pi (OMP)

```sh
omp plugin install \
github:vprodan/code-craft#dist
```

Run `omp plugin list` to confirm that `code-craft` is enabled, then start a
new OMP session. OMP runs the [extension](omp.ts) with your user permissions.

## What happens during a task

Ask your agent to fix a bug or build a feature as usual. Code Craft records
the workspace at the start of the request so the review can distinguish
new edits from changes you already had.

The agent uses three skills to guide its work.

- [Find the root cause](plugins/code-craft/skills/find-root-cause/SKILL.md)
  follows a failure back to the first incorrect value or decision.
- [Plan the code structure](plugins/code-craft/skills/plan-code-structure/SKILL.md)
  groups related work and sets boundaries between modules.
- [Review the diff](plugins/code-craft/skills/review-own-diff/SKILL.md)
  flags changes worth checking, such as a rewritten function, repeated
  guards, or removed test lines.

If the agent changes source or tests and skips the review command, Code
Craft asks it to review once before finishing. Tree-sitter analysis covers
JavaScript, TypeScript, Python, Rust, Swift, and Go.

## More information

- [Update, troubleshoot, or uninstall](docs/usage.md)
- [How hooks, snapshots, and local data work](docs/reference.md)
- [Evaluation results and token costs](docs/evaluation.md)
- [Build, test, and publish](docs/development.md)
- [MIT license](LICENSE)
