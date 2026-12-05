#!/usr/bin/env bash
# 构建移动端解析器、共享渲染资源和 Xcode 项目，避免重编桌面端。
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:$PATH"
export CARGO_TARGET_DIR="$PWD/MarkdownCore/target"
jobs="${BUILD_JOBS:-2}"
manifest=MarkdownCore/Cargo.toml
mkdir -p Generated/Bindings Generated/Headers

nice -n 10 cargo build --locked -j "$jobs" --manifest-path "$manifest" --lib
nice -n 10 cargo run --locked -j "$jobs" --manifest-path "$manifest" --features bindings --bin generate-bindings -- \
    generate --library "$CARGO_TARGET_DIR/debug/libzeroth_ios_markdown.dylib" --language swift --out-dir Generated/Bindings --no-format
cp Generated/Bindings/*.h Generated/Headers/
cp Generated/Bindings/*.modulemap Generated/Headers/module.modulemap

framework="$PWD/Generated/ZerothMarkdown.xcframework"
build_rust() {
    # 与 project.yml 一致，避免 TLS 的本地对象继承当前 SDK 版本。
    IPHONEOS_DEPLOYMENT_TARGET=18.0 nice -n 10 cargo build --locked -j "$jobs" --manifest-path "$manifest" --lib --release --target "$1"
}
build_rust aarch64-apple-ios-sim
simulator="$CARGO_TARGET_DIR/aarch64-apple-ios-sim/release/libzeroth_ios_markdown.a"
if [[ "${NATIVE_SIMULATOR_ONLY:-0}" != 1 ]] || [[ "$(uname -m)" == x86_64 ]]; then
    build_rust x86_64-apple-ios
    intel="$CARGO_TARGET_DIR/x86_64-apple-ios/release/libzeroth_ios_markdown.a"
    if [[ "${NATIVE_SIMULATOR_ONLY:-0}" == 1 ]]; then
        simulator="$intel"
    else
        mkdir -p Generated/Universal
        xcrun lipo -create "$simulator" "$intel" -output "$PWD/Generated/Universal/libzeroth_ios_markdown.a"
        simulator="$PWD/Generated/Universal/libzeroth_ios_markdown.a"
    fi
fi
libraries=(-library "$simulator" -headers "$PWD/Generated/Headers")
if [[ "${SIMULATOR_ONLY:-0}" != 1 ]]; then
    build_rust aarch64-apple-ios
    libraries+=(-library "$CARGO_TARGET_DIR/aarch64-apple-ios/release/libzeroth_ios_markdown.a" -headers "$PWD/Generated/Headers")
fi
if [[ -d "$framework" ]]; then
    mv "$framework" "$framework.previous"
fi
if xcodebuild -create-xcframework "${libraries[@]}" -output "$framework"; then
    if [[ -d "$framework.previous" ]]; then rm -r "$framework.previous"; fi
else
    if [[ -d "$framework.previous" ]]; then mv "$framework.previous" "$framework"; fi
    exit 1
fi

(cd RichRenderer && nice -n 10 npm ci --no-audit --no-fund && nice -n 10 npm run build)
xcodegen generate
