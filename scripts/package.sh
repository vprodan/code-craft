#!/bin/sh
# Assemble a fresh marketplace from the tagged source and four native builds.
set -eu
version=$(jq -er .version plugins/code-craft/.codex-plugin/plugin.json)
[ "$1" = "v$version" ] || { echo "Expected tag v$version" >&2; exit 1; }
[ "$(jq -er .version package.json)" = "$version" ] || { echo "OMP version mismatch" >&2; exit 1; }
mkdir dist
git archive --output=dist/source.tar HEAD .agents/plugins plugins/code-craft LICENSE package.json omp.ts
tar xf dist/source.tar -C dist
rm dist/source.tar
bin=dist/plugins/code-craft/bin
mkdir "$bin"
install -m 755 scripts/launcher.sh "$bin/code-craft"
for platform in linux-arm64 linux-x86_64 macos-arm64 macos-x86_64; do
  install -m 755 "builds/code-craft-$platform" "$bin/"
done
[ "$("$bin/code-craft" --version)" = "code-craft $version" ]
sed "s|OWNER/REPO|${GITHUB_REPOSITORY:?}|g" scripts/install.md > dist/README.md
