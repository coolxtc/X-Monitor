#!/bin/bash
# 构建 X-Monitor.app：把 cargo release 产物与 Info.plist 组装成 .app bundle
# 用 target/ 下临时目录组装后整体替换，避免运行中进程的旧 inode 被原地覆盖
# 用法：./build.sh [--universal] [--dmg]
#   --universal  交叉编译 x86_64 + arm64 并 lipo 成通用二进制（需已安装两个 Rust target）
#   --dmg        额外生成 dist/X-Monitor-<version>.dmg（内含 .app 与 /Applications 快捷方式）
set -euo pipefail
cd "$(dirname "$0")"

APP_NAME="X-Monitor"
BIN_NAME="x-monitor"
APP_DIR="$APP_NAME.app"
STAGE="target/$APP_NAME.app"
OLD="target/$APP_NAME.app.old"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
if [ -z "$VERSION" ]; then
    echo "error: failed to read version from Cargo.toml" >&2
    exit 1
fi
BUILD_UNIVERSAL=0
BUILD_DMG=0
for arg in "$@"; do
    case "$arg" in
        --universal) BUILD_UNIVERSAL=1 ;;
        --dmg) BUILD_DMG=1 ;;
        *) echo "unknown argument: $arg" >&2; exit 2 ;;
    esac
done

if [ "$BUILD_UNIVERSAL" = 1 ]; then
    cargo build --release --target x86_64-apple-darwin
    cargo build --release --target aarch64-apple-darwin
    BIN_PATH="target/$APP_NAME-universal"
    lipo -create \
        "target/x86_64-apple-darwin/release/$BIN_NAME" \
        "target/aarch64-apple-darwin/release/$BIN_NAME" \
        -output "$BIN_PATH"
else
    cargo build --release
    BIN_PATH="target/release/$BIN_NAME"
fi

rm -rf "$STAGE"
mkdir -p "$STAGE/Contents/MacOS" "$STAGE/Contents/Resources"
cp "$BIN_PATH" "$STAGE/Contents/MacOS/$BIN_NAME"
if [ ! -f "assets/AppIcon.icns" ]; then
    echo "error: assets/AppIcon.icns is missing (required by CFBundleIconFile)" >&2
    exit 1
fi
cp "assets/AppIcon.icns" "$STAGE/Contents/Resources/AppIcon.icns"

cat > "$STAGE/Contents/Info.plist" <<PLIST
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
    <string>$VERSION</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <!-- 启动台需要 LSUIElement=false；运行时 setActivationPolicy(1) 保持不占 Dock 图标 -->
    <key>LSUIElement</key>
    <false/>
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

if [ "$BUILD_DMG" = 1 ]; then
    DMG_STAGE="target/dmg-stage"
    DMG_OUT="dist/$APP_NAME-$VERSION.dmg"
    rm -rf "$DMG_STAGE"
    mkdir -p "$DMG_STAGE" dist
    # ditto 保留 bundle 内的签名与扩展属性
    ditto "$APP_DIR" "$DMG_STAGE/$APP_NAME.app"
    ln -s /Applications "$DMG_STAGE/Applications"
    hdiutil create -volname "$APP_NAME $VERSION" -srcfolder "$DMG_STAGE" -ov -format UDZO "$DMG_OUT" >/dev/null
    echo "built $DMG_OUT ($(du -sh "$DMG_OUT" | cut -f1))"
fi
