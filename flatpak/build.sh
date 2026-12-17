#!/usr/bin/env bash
# Build target/bundle/ferrite-linux-x86_64.flatpak from the release binary.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [[ "${SKIP_BUILD:-0}" != "1" ]]; then
    cargo build --release --locked
fi

BUILD_DIR="$ROOT/target/flatpak-build"
REPO_DIR="$ROOT/target/flatpak-repo"
BUNDLE_DIR="$ROOT/target/bundle"
BUNDLE="$BUNDLE_DIR/ferrite-linux-x86_64.flatpak"
MANIFEST="$ROOT/flatpak/dev.ferrite.Ferrite.yml"
APP_ID="dev.ferrite.Ferrite"
BRANCH="stable"

rm -rf "$BUILD_DIR" "$REPO_DIR"
mkdir -p "$BUNDLE_DIR"

if command -v flatpak-builder >/dev/null 2>&1; then
    flatpak-builder \
        --user \
        --force-clean \
        --disable-rofiles-fuse \
        --state-dir="$ROOT/target/flatpak-builder-state" \
        --default-branch="$BRANCH" \
        --repo="$REPO_DIR" \
        "$BUILD_DIR" "$MANIFEST"
elif flatpak info --user org.flatpak.Builder >/dev/null 2>&1; then
    flatpak run \
        --filesystem="$ROOT" \
        --command=flatpak-builder \
        org.flatpak.Builder \
        --user \
        --force-clean \
        --disable-rofiles-fuse \
        --state-dir="$ROOT/target/flatpak-builder-state" \
        --default-branch="$BRANCH" \
        --repo="$REPO_DIR" \
        "$BUILD_DIR" "$MANIFEST"
else
    cat >&2 <<'EOF'
flatpak-builder was not found.

Install it with your distribution, or install the Builder app:
  flatpak install --user flathub org.flatpak.Builder
EOF
    exit 1
fi

flatpak build-bundle \
    --runtime-repo=https://flathub.org/repo/flathub.flatpakrepo \
    "$REPO_DIR" "$BUNDLE" "$APP_ID" "$BRANCH"

echo "Built $BUNDLE"
echo "Install with: flatpak install --user $BUNDLE"
