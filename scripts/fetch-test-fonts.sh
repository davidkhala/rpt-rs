#!/usr/bin/env bash
# Download the Liberation Fonts (v2.1.5) and DejaVu Fonts (v2.37) fixture TTF files into
# tests/fixtures/fonts/ for hermetic layout and PDF baseline tests.
#
# Usage:
#   bash scripts/fetch-test-fonts.sh
set -euo pipefail

cd "$(dirname "$0")/.."

OUT_DIR="tests/fixtures/fonts"

LIBERATION_URL="https://github.com/liberationfonts/liberation-fonts/files/7261482/liberation-fonts-ttf-2.1.5.tar.gz"
LIBERATION_SHA256="7191c669bf38899f73a2094ed00f7b800553364f90e2637010a69c0e268f25d0"

DEJAVU_URL="https://github.com/dejavu-fonts/dejavu-fonts/releases/download/version_2_37/dejavu-fonts-ttf-2.37.tar.bz2"
DEJAVU_SHA256="fa9ca4d13871dd122f61258a80d01751d603b4d3ee14095d65453b4e846e17d7"

LIBERATION_FILES=(
  "LiberationSans-Regular.ttf"
  "LiberationSans-Bold.ttf"
  "LiberationSans-Italic.ttf"
  "LiberationSans-BoldItalic.ttf"
  "LiberationSerif-Regular.ttf"
  "LiberationSerif-Bold.ttf"
  "LiberationMono-Regular.ttf"
  "LiberationMono-Bold.ttf"
)
DEJAVU_FILES=(
  "DejaVuSans.ttf"
)

all_present() {
  local f
  for f in "${LIBERATION_FILES[@]}" "${DEJAVU_FILES[@]}"; do
    if [[ ! -f "$OUT_DIR/$f" ]]; then
      return 1
    fi
  done
  return 0
}

if all_present; then
  echo "test fixture fonts already present in $OUT_DIR"
  exit 0
fi

verify_sha256() {
  local file="$1"
  local expected="$2"
  local actual
  if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "$file" | awk '{print $1}')"
  elif command -v shasum >/dev/null 2>&1; then
    actual="$(shasum -a 256 "$file" | awk '{print $1}')"
  else
    echo "error: neither sha256sum nor shasum found" >&2
    exit 1
  fi
  if [[ "$actual" != "$expected" ]]; then
    echo "error: SHA-256 mismatch for $file (expected $expected, got $actual)" >&2
    exit 1
  fi
}

mkdir -p "$OUT_DIR"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "downloading Liberation Fonts 2.1.5..."
curl -fsSL "$LIBERATION_URL" -o "$tmp/liberation.tar.gz"
verify_sha256 "$tmp/liberation.tar.gz" "$LIBERATION_SHA256"
mkdir -p "$tmp/liberation"
tar -xzf "$tmp/liberation.tar.gz" -C "$tmp/liberation"
for f in "${LIBERATION_FILES[@]}"; do
  src="$(find "$tmp/liberation" -type f -name "$f" | head -n 1)"
  if [[ -z "$src" ]]; then
    echo "error: $f not found in Liberation archive" >&2
    exit 1
  fi
  cp "$src" "$OUT_DIR/$f"
done

echo "downloading DejaVu Fonts 2.37..."
curl -fsSL "$DEJAVU_URL" -o "$tmp/dejavu.tar.bz2"
verify_sha256 "$tmp/dejavu.tar.bz2" "$DEJAVU_SHA256"
mkdir -p "$tmp/dejavu"
tar -xjf "$tmp/dejavu.tar.bz2" -C "$tmp/dejavu"
for f in "${DEJAVU_FILES[@]}"; do
  src="$(find "$tmp/dejavu" -type f -name "$f" | head -n 1)"
  if [[ -z "$src" ]]; then
    echo "error: $f not found in DejaVu archive" >&2
    exit 1
  fi
  cp "$src" "$OUT_DIR/$f"
done

if ! all_present; then
  echo "error: some fixture fonts are missing after extraction" >&2
  exit 1
fi

echo "fetched ${#LIBERATION_FILES[@]} Liberation and ${#DEJAVU_FILES[@]} DejaVu font(s) into $OUT_DIR"
