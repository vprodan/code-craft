#!/bin/sh
# Install from a local checkout, keeping Codex's hook approval interactive.
set -eu
cd -- "$(dirname -- "$0")"
target=${1:-codex}
case "$target" in
  codex|omp|both) ;;
  *) echo 'Usage: ./install.sh [codex|omp|both]' >&2; exit 2 ;;
esac
if [ "$target" != omp ] && ! codex plugin marketplace add --help >/dev/null 2>&1; then
  echo 'Install or update Codex CLI (https://developers.openai.com/codex/cli/).' >&2
  exit 1
fi
if [ "$target" != codex ] && ! omp plugin --help >/dev/null 2>&1; then
  echo 'Install or update Oh My Pi (https://github.com/can1357/oh-my-pi).' >&2
  exit 1
fi

echo 'Building Code Craft…'
./scripts/build.sh
if [ "$target" != omp ]; then
  codex plugin marketplace add "$PWD"
  codex plugin add code-craft@code-craft
  echo 'In Codex, open /hooks, review and approve Code Craft, then start a new session.'
fi
if [ "$target" != codex ]; then
  omp plugin link "$PWD"
  echo 'Start a new OMP session to load Code Craft.'
fi
