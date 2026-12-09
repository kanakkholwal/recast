#!/usr/bin/env bash
# Fetch the pinned FFmpeg + FFprobe for macOS and place them as Tauri sidecars.
#
# The binaries are re-hosted on this repo's `ffmpeg-macos-<version>` prerelease: evermeet.cx
# removed the download API we used. They are the x86_64 evermeet build shipped since v0.4.6
# (Apple Silicon runs it under Rosetta), copied under both triples so the bundler finds one.
#
# Inputs:
#   $1 — Rust target triple (e.g. aarch64-apple-darwin)
#   $2 — destination directory for sidecars (e.g. apps/desktop/src-tauri/binaries)

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
cd "$REPO_ROOT"

triple="${1:?Rust target triple required as arg 1}"
dest="${2:?Destination directory required as arg 2}"

VERSION="9.0.1"
BASE_URL="https://github.com/kanakkholwal/recast/releases/download/ffmpeg-macos-$VERSION"
# Bump together with the release assets: a changed binary must fail here, not ship.
FFMPEG_SHA256="e27de05e3a9f9c758f9766d15d1a069fddeed5f725e35d9ab28683be4740dad7"
FFPROBE_SHA256="a1508faa028bfb8e20c9d182c3d41fcff29ee7584ae21b2d6c357472a3ecbc24"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

fetch() {
	local name="$1" sha="$2"
	curl -fsSL --retry 3 "$BASE_URL/$name-$VERSION-macos-x86_64" -o "$work/$name"
	echo "$sha  $work/$name" | shasum -a 256 -c -
}
fetch ffmpeg "$FFMPEG_SHA256"
fetch ffprobe "$FFPROBE_SHA256"

mkdir -p "$dest"
for t in "$triple" aarch64-apple-darwin x86_64-apple-darwin; do
	cp "$work/ffmpeg" "$dest/ffmpeg-$t"
	cp "$work/ffprobe" "$dest/ffprobe-$t"
done
chmod +x "$dest"/ffmpeg-* "$dest"/ffprobe-*
xattr -rc "$dest"/ffmpeg-* "$dest"/ffprobe-* || true
