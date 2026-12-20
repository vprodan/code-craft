## Install Code Craft from GitHub

Install Git and your client first. These commands install the latest
prebuilt release for macOS or Linux on ARM64 or x86_64, regardless of
which release page you opened.

### Codex CLI

```sh
codex plugin marketplace add \
  OWNER/REPO@dist
codex plugin add \
  code-craft@code-craft
```

Open Codex, enter `/hooks`, and review and approve the Code Craft hooks.
Start a new session. Review the hooks again after updates.

### Oh My Pi (OMP)

```sh
omp plugin install \
github:OWNER/REPO#dist
```

Run `omp plugin list` to confirm that `code-craft` is enabled, then start a
new OMP session. OMP runs the extension with your user permissions.

[Update, troubleshoot, or uninstall](https://github.com/OWNER/REPO/blob/main/docs/usage.md)
