#!/bin/sh
# Run from the repository root on the native target.
set -eu
cargo test --workspace --locked
scripts/build.sh
bin=plugins/code-craft/bin
if [ "$(uname -s)" = Linux ]; then
  file "$bin/code-craft" | grep -E 'statically linked|static-pie linked'
fi

# Exercise the exact launcher and layout shipped to users.
mv "$bin/code-craft" "$bin/code-craft-$1"
cp scripts/launcher.sh "$bin/code-craft"
"$bin/code-craft" --version
printf '{}\n' | "$bin/code-craft" hook session-start | grep -q additionalContext
plugins/code-craft/skills/review-own-diff/scripts/change-facts --no-mark --json > /dev/null
