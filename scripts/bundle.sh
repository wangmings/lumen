#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

PROFILE="${1:-debug}"
if [ "$PROFILE" = "release" ]; then
  cargo build --release
else
  cargo build
fi

APP="dist/Lumen.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "target/$PROFILE/lumen" "$APP/Contents/MacOS/lumen"
cp assets/Info.plist "$APP/Contents/Info.plist"
cp assets/Lumen.icns "$APP/Contents/Resources/Lumen.icns"
cp -R shell "$APP/Contents/Resources/shell"
codesign --force --deep --sign - "$APP" >/dev/null 2>&1 || true
echo "built $APP"
