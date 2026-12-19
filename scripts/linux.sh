#!/bin/sh
# Use a native Dory or Docker engine. Keep Cargo and the tests off host mounts.
set -eu
mkdir -p builds
container=$(docker run -d --rm rust:1.100.1-alpine sleep 3600)
trap 'docker stop "$container" >/dev/null' EXIT
docker exec "$container" sh -ec 'apk add --no-cache git build-base; adduser -D builder; mkdir /src'
COPYFILE_DISABLE=1 tar --exclude=plugins/code-craft/bin -cf - Cargo.toml Cargo.lock crates plugins scripts |
  docker exec -i -w /src "$container" sh -ec 'tar xf -; chown -R builder /src'
docker exec -u builder -e CARGO_HOME=/home/builder/.cargo -w /src "$container" scripts/test-build.sh "$1"
docker cp "$container:/src/plugins/code-craft/bin/code-craft-$1" builds/
