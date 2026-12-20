# Developing Code Craft

For a prebuilt installation, use the [GitHub instructions](../README.md#install-from-github).

## Build from source

Install Git, [Rust](https://rustup.rs), a C compiler, and your preferred
client. Run **one** of these commands from the repository root.

```sh
./install.sh codex
./install.sh omp
./install.sh both
```

The installer builds the Rust binary once. Codex copies the plugin from
the local marketplace. Open `/hooks` and approve it before starting a new
session. OMP links directly to the checkout and loads changes on restart.
Without arguments the installer uses Codex.

Keep the checkout in place and rerun the installer after pulling updates.
To build without installing, run `scripts/build.sh`.

## Tests

```sh
cargo test --workspace --locked
```

The Rust tests use temporary directories and Git repositories with
isolated state and review markers.

To exercise the OMP extension with Bun and OMP installed, run

```sh
scripts/build.sh
bun scripts/test-omp.ts
```

The test links the checkout into a temporary OMP home. A local model
fixture asks OMP to edit a file, triggers a review, and checks the report.

### Linux with Dory

Start Dory and run `scripts/linux.sh linux-arm64` on Apple silicon or
`scripts/linux.sh linux-x86_64` on Intel. The script runs the suite as an
unprivileged user in Alpine, verifies static linking, exercises the launcher,
session hook and facts command, and copies the binary to `builds/`.

## Publishing

1. Keep the versions in `crates/code-craft/Cargo.toml`, `Cargo.lock`,
   `package.json`, and `plugins/code-craft/.codex-plugin/plugin.json` in sync.
2. Push the source branch and check all four [CI builds](../.github/workflows/ci.yml).
   GitHub Actions needs permission to write contents and attestations and
   replace the dedicated `dist` branch. Reserve release tags for maintainers.
3. Tag the tested commit with a new `vX.Y.Z` tag matching the version and
   push that tag to GitHub. The workflow rebuilds, checks the tag against
   the plugin and binary versions, and attests the four binaries.
4. Verify the published install commands in fresh profiles for both clients.
   Check the executable permissions and Codex hook approval.

The workflow replaces `dist` with a single parentless commit for a newer
version. It skips an existing version and rejects older versions.
The [installation template](../scripts/install.md) supplies the GitHub
release notes and the README on `dist`. Keep its commands in sync with
the [main README](../README.md).
