#!/usr/bin/env bash
# Uploads CI builds to the draft release $TAG. Usage: upload-release-assets.sh <file>...
#
# Assets that were signed for in-app updates must never be replaced: a rebuilt package has
# the same name but no longer matches its signature. `latest.json` marks a signed release.
set -euo pipefail

gh release view "$TAG" >/dev/null 2>&1 \
  || gh release create "$TAG" --draft --title "$TAG" --notes "Automated build from $GITHUB_SHA."
for file in "$@"; do
  signed=$(gh release view "$TAG" --json isDraft,assets \
    --jq '(.isDraft | not) or any(.assets[]; .name == "latest.json")')
  if [ "$signed" != false ]; then
    echo "::notice::$TAG is published or signed; its assets were left unchanged."
    exit 0
  fi
  gh release upload "$TAG" --clobber "$file"
done
