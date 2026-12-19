#!/usr/bin/env bash
# Starts an image the way it is meant to run (no keys, read-only) and asks it for
# something. Usage: scripts/smoke-test.sh IMAGE
set -euo pipefail
export MSYS_NO_PATHCONV=1 # For Git Bash on Windows.

image=$1
name=sublign-smoke-test-$$
trap 'docker logs "$name"; docker rm --force --volumes "$name" >/dev/null' EXIT

docker run --detach --name "$name" --publish 127.0.0.1::7000 \
    --read-only --tmpfs /tmp --cap-drop ALL --security-opt no-new-privileges \
    "$image" >/dev/null
address=http://$(docker port "$name" 7000/tcp | head -n 1)
curl --silent --show-error --fail --retry 20 --retry-delay 1 --retry-all-errors "$address/health"
echo

expect() {
    local answer
    answer=$(curl --silent --show-error --fail "$address$1")
    echo "$1: $answer"
    [[ $answer == *"$2"* ]] || { echo "expected $2" >&2; exit 1; }
}
expect /manifest.json '"resources":["subtitles"]'
expect /subtitles/movie/tt1375666.json '"subtitles":[]'
expect /subtitles/series/tt0903747:1:2/filename=Show.S01E02.mkv\&videoSize=1.json '"subtitles":[]'

docker exec "$name" /usr/local/bin/sublign healthcheck
echo "healthcheck: ok"
[[ $(docker inspect --format '{{.Config.User}}' "$name") == 65532:65532 ]]
