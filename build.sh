#!/bin/bash
# 构建 X-Monitor.app：把 cargo release 产物与 Info.plist 组装成 .app bundle
# 用 target/ 下临时目录组装后整体替换，避免运行中进程的旧 inode 被原地覆盖
set -euo pipefail
cd "$(dirname "$0")"

APP_NAME="X-Monitor"
BIN_NAME="x-monitor"
APP_DIR="$APP_NAME.app"
STAGE="target/$APP_NAME.app"
OLD="target/$APP_NAME.app.old"

cargo build --release

rm -rf "$STAGE"
mkdir -p "$STAGE/Contents/MacOS"
cp "target/release/$BIN_NAME" "$STAGE/Contents/MacOS/$BIN_NAME"

cat > "$STAGE/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key>
    <string>x-monitor</string>
    <key>CFBundleIdentifier</key>
    <string>com.echo.x-monitor</string>
    <key>CFBundleName</key>
    <string>X-Monitor</string>
    <key>CFBundleDisplayName</key>
    <string>X-Monitor</string>
    <key>CFBundleVersion</key>
    <string>0.1.0</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>LSUIElement</key>
    <true/>
</dict>
</plist>
PLIST

rm -rf "$OLD"
if [ -d "$APP_DIR" ]; then
    mv "$APP_DIR" "$OLD"
fi
# ad-hoc 签名：SMAppService（开机自启）要求 bundle 有有效签名；分发时替换为 Developer ID 签名
if ! codesign --force --sign - "$STAGE" >/dev/null 2>&1; then
    echo "warning: ad-hoc codesign failed; Launch at Login will be unavailable" >&2
fi
mv "$STAGE" "$APP_DIR"
rm -rf "$OLD"
echo "built $APP_DIR ($(du -sh "$APP_DIR" | cut -f1))"
