# Managing Code Craft

[Install from GitHub](../README.md#install-from-github) · [Latest release](https://github.com/vprodan/code-craft/releases/latest)

## Update

For Codex, refresh the marketplace.

```sh
codex plugin marketplace \
  upgrade code-craft
```

Open `/hooks` and review Code Craft again after an update. Codex ties approval
to the installed files, including the binary. Start a new session to load
the rules.

For OMP, upgrade the plugin and restart OMP. For a linked checkout,
[rebuild from source](development.md#build-from-source) instead.

```sh
omp plugin upgrade code-craft
```

## Troubleshooting

- **Codex lists the skills but never asks for a review.** Check approval
  in `/hooks`. The reminder only applies to source or test changes, and
  running the review command already satisfies it. See the
  [finish check](reference.md#finish-check) for other reasons it can skip.
- **OMP doesn't load the rules.** Check `omp plugin list` in the same profile
  you use for coding. If disabled, run `omp plugin enable code-craft` and
  restart OMP.
- **The binary is missing or the marketplace already exists.** Run
  `codex plugin marketplace list` or `omp plugin list` to check your install.
  A source checkout needs a [local build](development.md#build-from-source).
  To switch to GitHub, remove the old installation for that client using
  the commands below, then install from `dist`. Keep your checkout and data.
- **Neither client tracks changes.** Check the [environment switches](reference.md#switches)
  and [snapshot limits](reference.md#snapshot-limits). The default error
  log is `~/.cache/code-craft/errors.log`.

## Uninstall

Close active sessions first. Run only the commands for the client you want
to remove Code Craft from.

### Codex CLI

```sh
codex plugin remove \
  code-craft@code-craft
codex plugin marketplace \
  remove code-craft
```

### Oh My Pi

```sh
omp plugin uninstall \
  code-craft
```

### Optional cleanup

Both clients share [local state](reference.md#state). Once neither client
uses it, you can remove the directory containing the `.code-craft-state`
marker. By default this is `~/.cache/code-craft`. With an absolute
`XDG_CACHE_HOME`, remove only its `code-craft` subdirectory. An absolute
`CODE_CRAFT_STATE_DIR` takes precedence over both.

Review markers normally live in `/tmp/code-craft-<uid>` and the system
cleans them up. If you set `CODE_CRAFT_DROP_DIR`, check its contents before
removing any Code Craft files.
