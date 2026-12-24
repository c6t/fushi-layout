#!/bin/bash
# 只组装本机采样宿主，临时目录由 device.mjs 创建并清理。
set -euo pipefail
export PATH=/usr/bin:/bin:/usr/sbin:/sbin
: "${FLUTTER_ROOT:?}" "${CARGO_HOME:?}" "${FL_COMPARE_NODE:?}"
root="$(cd "$(dirname "$0")/../../.." && pwd -P)"
source_dir="$root/conformance/hosts/device"
case "$2" in
    reader|corpus) suite="$root/conformance/hosts/$2/device" ;;
    *) exit 2 ;;
esac
export CI=true FLUTTER_SUPPRESS_ANALYTICS=true
cd "$root"
target="$root/target"
"$CARGO_HOME/bin/cargo" build -p fl_ffi --release --locked --target-dir "$target"
cd "$1"
mkdir lib
cp "$source_dir/bridge.dart" "$suite"/*.dart lib/
# 生成路径依赖时按 JSON 转义本机路径，文件不写回仓库。
"$FL_COMPARE_NODE" - "$root" >pubspec.yaml <<'NODE'
const path = require('node:path');
console.log(JSON.stringify({
  name:'fl_compare', publish_to:'none', environment:{sdk:'>=3.5.0 <4.0.0'},
  dependencies:{flutter:{sdk:'flutter'},fushi_layout:{path:path.join(process.argv[2],'bindings/flutter')}}
}));
NODE
"$FLUTTER_ROOT/bin/flutter" pub get --offline
"$FLUTTER_ROOT/bin/dart" analyze lib
"$FLUTTER_ROOT/bin/flutter" assemble --output=build/engine -dTargetFile=lib/main.dart -dTargetPlatform=darwin \
  -dDarwinArchs=arm64 -dBuildMode=release -dTrackWidgetCreation=false -dTreeShakeIcons=false \
  -dDartObfuscation=false -dSplitDebugInfo= -dSdkRoot="$(xcrun --sdk macosx --show-sdk-path)" \
  release_macos_bundle_flutter_assets
app="$PWD/FlCompare.app"
out="$app/Contents"
fw="$out/Frameworks"
mkdir -p "$out/MacOS" "$fw" "$out/Resources"
cp "$source_dir/Info.plist" "$out/"
for name in FlutterMacOS App; do
  ditto "build/engine/$name.framework" "$fw/$name.framework"
  codesign --force --sign - "$fw/$name.framework"
done
cp "$target/release/libfl_ffi.dylib" "$fw/"
install_name_tool -id '@rpath/libfl_ffi.dylib' "$fw/libfl_ffi.dylib"
codesign --force --sign - "$fw/libfl_ffi.dylib"
swiftc -O -swift-version 5 -target arm64-apple-macos14.0 -F "$fw" -framework FlutterMacOS \
  -L "$fw" -lfl_ffi -import-objc-header "$root/crates/fl_ffi/include/fushi_layout_ffi.h" \
  "$source_dir"/*.swift "$suite"/*.swift -Xlinker -rpath -Xlinker '@executable_path/../Frameworks' \
  -o "$out/MacOS/FlCompare"
codesign --force --sign - "$app"
