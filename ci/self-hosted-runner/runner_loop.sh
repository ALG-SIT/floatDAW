#!/usr/bin/env bash
# Serve heavy CI lanes from a local Docker host, one ephemeral container per job.
# Requires: docker, gh (logged in as a repository admin).
# Usage: ci/self-hosted-runner/runner_loop.sh [--once]
set -euo pipefail

REPO="${FLOAT_RUNNER_REPO:-ALG-SIT/floatAIDAW}"
LABEL="${FLOAT_RUNNER_LABEL:-floataidaw-linux}"
IMAGE="${FLOAT_RUNNER_IMAGE:-floataidaw-ci-runner:latest}"
HOST="$(hostname -s)"
HERE="$(cd "$(dirname "$0")" && pwd)"

docker build -q -t "$IMAGE" "$HERE" >/dev/null

while true; do
  token="$(gh api -X POST "repos/$REPO/actions/runners/registration-token" --jq .token)"
  name="$HOST-$(date +%Y%m%d%H%M%S)"
  # memlock: the plugin sandbox tests raise RLIMIT_MEMLOCK to 256 MiB via
  # `sudo prlimit --pid $$`; changing another uid's limit needs CAP_SYS_RESOURCE.
  docker run --rm --name "floataidaw-runner-$name" \
    --ulimit memlock=268435456:268435456 --cap-add SYS_RESOURCE \
    --shm-size=2g \
    "$IMAGE" bash -c "./config.sh --unattended --ephemeral --replace \
        --url https://github.com/$REPO --token $token \
        --name $name --labels $LABEL --no-default-labels --work _work \
      && ./run.sh" || sleep 30
  [[ "${1:-}" == "--once" ]] && break
done
