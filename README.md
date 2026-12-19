## Install Code Craft

Choose your client on macOS or Linux (ARM64 or x86_64).
Both commands track the latest release, even on older release pages.

### Codex CLI

```sh
codex plugin marketplace add vprodan/code-craft@dist && codex plugin add code-craft@code-craft
```

Open Codex, enter `/hooks`, and review and approve the Code Craft hooks.
Start a new session to load the working rules. After an update, review
the hooks again.

### Oh My Pi

```sh
omp plugin install 'github:vprodan/code-craft#dist'
```

Start a new OMP session. OMP runs the extension with your user permissions.
After a new release, run `omp plugin upgrade code-craft` and restart OMP.
