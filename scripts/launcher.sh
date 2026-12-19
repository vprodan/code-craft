#!/bin/sh
set -eu
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64)  platform=macos-arm64 ;;
  Darwin-x86_64) platform=macos-x86_64 ;;
  Linux-aarch64) platform=linux-arm64 ;;
  Linux-x86_64)  platform=linux-x86_64 ;;
  *) echo "Code Craft does not support $(uname -sm)" >&2; exit 1 ;;
esac
exec "$(dirname "$0")/code-craft-$platform" "$@"
