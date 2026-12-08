#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
FIXTURES_DIR="$ROOT_DIR/tests/fixtures"

TEST_METADATA_URL="https://github.com/coursier/test-metadata.git"
TEST_METADATA_SHA="25367403acfd431e192d2ae5d963673da2d959e1"

HANDMADE_METADATA_URL="https://github.com/coursier/handmade-metadata.git"
HANDMADE_METADATA_SHA="b009e0e884eae507744ba88c7436907f6a6779ec"

fetch_pinned_commit() {
  local name="$1"
  local url="$2"
  local sha="$3"
  local dest="$FIXTURES_DIR/$name"

  if [[ -d "$dest/.git" ]]; then
    local current_sha
    current_sha="$(git -C "$dest" rev-parse HEAD 2>/dev/null || true)"
    if [[ "$current_sha" == "$sha" ]]; then
      echo "$name already at pinned commit $sha"
      return 0
    fi
  fi

  echo "Fetching $name ($sha) into $dest..."
  mkdir -p "$dest"
  if [[ ! -d "$dest/.git" ]]; then
    git -C "$dest" init -q
  fi
  git -C "$dest" fetch -q --depth 1 "$url" "$sha"
  git -C "$dest" checkout -q --force FETCH_HEAD
}

mkdir -p "$FIXTURES_DIR"
fetch_pinned_commit "metadata" "$TEST_METADATA_URL" "$TEST_METADATA_SHA"
fetch_pinned_commit "handmade-metadata" "$HANDMADE_METADATA_URL" "$HANDMADE_METADATA_SHA"
