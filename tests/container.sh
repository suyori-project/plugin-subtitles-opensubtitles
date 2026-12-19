#!/usr/bin/env bash
# Run both sides of the provider exchange on an isolated container network.
set -euo pipefail
cd "$(dirname "$0")/.."
engine="${CONTAINER_ENGINE:-docker}"
work="$(mktemp -d)"
name="os-test-$(basename "$work" | tr '[:upper:]' '[:lower:]')"
plugin=""
fixture=""
network=""
cleanup() {
  if [[ -n "$plugin" ]]; then "$engine" rm -f "$plugin" > /dev/null; fi
  if [[ -n "$fixture" ]]; then "$engine" rm -f "$fixture" > /dev/null; fi
  if [[ -n "$network" ]]; then "$engine" network rm "$network" > /dev/null; fi
  if [[ -z "${TEST_IMAGE:-}" && -n "${built:-}" ]]; then "$engine" image rm "$image" > /dev/null; fi
  rm -f "$work"/{key,username,password}
  rmdir "$work"
}
trap cleanup EXIT
image="${TEST_IMAGE:-localhost/$name}"
if [[ -z "${TEST_IMAGE:-}" ]]; then
  "$engine" build --build-arg CARGO_BUILD_JOBS=5 -t "$image" .
  built=yes
fi
# Synthetic values used only on the isolated fixture network.
printf '%s\n' 'fixture-client' > "$work/key"
printf '%s\n' 'fixture-user' > "$work/username"
printf '%s\n' 'fixture-password' > "$work/password"
chmod 0755 "$work"
chmod 0444 "$work"/*
"$engine" network create --internal "$name" > /dev/null
network="$name"
fixture="$("$engine" run -d --network "$name" --network-alias provider \
  -v "$PWD/tests/fixtures:/fixtures:ro" docker.io/library/node:22-alpine node /fixtures/provider.mjs)"
plugin="$("$engine" run -d --network "$name" --network-alias plugin \
  -v "$work:/run/secrets:ro" \
  -e OPENSUBTITLES_API_BASE=http://provider:4000/api/v1 \
  -e OPENSUBTITLES_API_KEY_FILE=file:///run/secrets/key \
  -e OPENSUBTITLES_USERNAME_FILE=file:///run/secrets/username \
  -e OPENSUBTITLES_PASSWORD_FILE=file:///run/secrets/password \
  -e OPENSUBTITLES_MAX_PAYLOAD_BYTES=128 "$image")"
"$engine" exec "$fixture" node /fixtures/check.mjs start
"$engine" restart "$plugin" > /dev/null
"$engine" exec "$fixture" node /fixtures/check.mjs restart
if "$engine" logs "$plugin" 2>&1 | grep -E 'fixture-(client|user|password|session)|secret-query' > /dev/null; then
  echo 'unexpected credential or signed link in plugin logs' >&2
  exit 1
fi
