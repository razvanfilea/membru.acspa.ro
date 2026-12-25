#!/usr/bin/env bash
set -euo pipefail

image=$1
data=$(mktemp -d)

container=$(docker run -d --user "$(id -u):$(id -g)" -v "$data:/data" \
    -e DATABASE_URL="sqlite:/data/test.db?mode=rwc" -e SERVER_PORT=8080 \
    -p 127.0.0.1::8080 "$image")
trap 'docker rm -f "$container" >/dev/null; rm -rf "$data"' EXIT

fail() {
    echo "$1" >&2
    docker logs "$container" >&2
    exit 1
}

address=$(docker port "$container" 8080/tcp) || fail "The container did not start"

curl -fsS --retry 15 --retry-delay 1 --retry-all-errors -o /dev/null "http://$address/login" ||
    fail "The login page does not work"

for asset in css/main.css js/htmx-4.0.2.min.js js/hx-ws-4.0.2.min.js; do
    curl -fsS -o /dev/null "http://$address/assets/$asset" || fail "Missing asset: $asset"
done

echo "The image works"
