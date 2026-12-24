# Flutter 原生会话

`FlNativeTransport` 是 `FlTransport` 的进程内实现。使用 Flutter 的 `dart:ffi` 和仓库已有的 [C ABI 1.0](../../../crates/fl_ffi/include/fushi_layout_ffi.h)。不依赖本机预览进程、Dart FFI 插件、浏览器或外网。仅在原生平台导入。

## 建立、使用与关闭

```dart
import 'package:fushi_layout/native_transport.dart';
import 'package:fushi_layout/session.dart';

Future<int> inspect(String html, List<FlNativeAsset> package) async {
  final host = FlSession(await FlNativeTransport.start(assets: package));
  try {
    final frame = await host.load(html, const FlSettings(), entry: 'book/ch.xhtml');
    try {
      final match = await host.search(frame.version, '车站');
      return match.matches;
    } finally {
      frame.image.dispose();
    }
  } finally {
    await host.close();
  }
}
```

- 宿主在建立会话前挑选资源，把用途、包根下的规范路径和字节组成一个 `FlNativeAsset`。同一路径用于不同用途时分别授权。空路径段、点路径段、盘符、反斜线、查询串、片段与相同用途的重名键会被拒绝。每个会话只接收本包需要的内容，切换包要另开会话。不要将整个用户目录、书库或未经筛选的压缩包拷入内存。
- 资源在 `start` 第一次等待前取快照。原生专属线程在不可变表中按用途与 UTF-8 字节查找，并检查每次读取的上限。回调不解析网络 URL、不访问磁盘、不调用 Dart。打开失败由 Dart 归还整批分配，成功后由 C 的 `drop_package` 接管。静态模块表在进程中保留，避免在两个相邻会话之间重置文档号。
- 工作 isolate 串行持有会话与结果，每个 FFI 结果读完即释放，PNG 用可转移的字节交付。会话并发上限仍是 32。直接发送时每条请求最多 1 MiB，默认最多 8 条待答，超限返回 `queue_full`。收到过期版本、空文档或非法视图等业务错误后可继续使用会话。
- 先释放应用持有的位图，再等待 `FlSession.close()`。关闭会等待先前的命令、释放所有权并同步销毁原生会话。持有者 isolate 退出也会向已有的工作线程发送关闭消息。窗口重建、页面切换仍须显式关闭旧会话。
- 默认没有脚本权限。只有已获准的内容可由宿主启用 `interactive: true`。动作是待判权的数据，不能直接打开链接或执行命令。库路径只允许可信宿主设置，不能从文档指定。资源和脚本边界见 [H5](../../../docs/host-api.md)。

## 构建与测试

在仓库根目录用锁定的 Rust 版本、Node 24、对应平台编译器及已安装的 Rust 目标执行。脚本使用 `cargo rustc --locked` 构建选定的库类型。末行打印打包路径。设置 `CARGO_TARGET_DIR` 时下文的 `target` 随之替换。库和 Flutter 进程须具有相同架构。

构建脚本使用[共用工具解析](../../../conformance/reference/proc.mjs)，先核验编译器和辅助工具的绝对路径。可用 `CARGO_HOME` 指定安装根，或用 `CARGO`、`RUSTC`、`FL_CC`、`FL_CL`、`FL_XCRUN` 指定相应可执行文件的绝对路径。只在可信的工具链环境中构建，搜索目录排除空项、相对路径、仓库及其别名、POSIX 下任何用户都能写入的目录。Android 的 `ANDROID_NDK_HOME` 也需为绝对路径。

```sh
node bindings/flutter/native/build.mjs
# macOS Apple Silicon 本地测试，其他平台按实际输出替换绝对路径
export FL_DART_LIBRARY="$PWD/target/fl-dart/aarch64-apple-darwin/libfl_dart.dylib"
cd bindings/flutter
flutter pub get
dart analyze lib test tool
flutter test test/native_transport_test.dart
flutter test tool/native_transport_test.dart
```

`test/` 覆盖启动、参数和错误。第二个测试文件不提供替身，缺少实际库时直接失败。覆盖资源权限和快照、PNG 读取、版本失效、连续流、原生分页、脚本点击、队列、隔离和容量回收。

### Android

```sh
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/28.2.13676358"
node bindings/flutter/native/build.mjs aarch64-linux-android
node bindings/flutter/native/build.mjs armv7-linux-androideabi
node bindings/flutter/native/build.mjs x86_64-linux-android
```

映射沿用 [abis.json](../android_preview/abis.json)。每个目标的 `libfl_dart.so` 复制到 Flutter 工程的 `android/app/src/main/jniLibs/<abi>/`，只打包应用选择的架构。最低 API 24，链接时要求 16 KiB LOAD 段对齐。也可独立构建 `i686-linux-android`，该目标没有对应的 Flutter 运行时。只导出 `fl_dart_api_v1`。

### iOS

```sh
node bindings/flutter/native/build.mjs aarch64-apple-ios
node bindings/flutter/native/build.mjs aarch64-apple-ios-sim
node bindings/flutter/native/build.mjs x86_64-apple-ios
```

静态库用 `libtool -D` 固定归档成员的时间、所有者和权限。验证时可在相同工具链、路径和输入下连续构建两次，用 `cmp` 比较两份归档。

将所需目标的 `<目标>/libfl_dart.a` 按目录原样复制到工程的 `ios/FlDart/`，再把以下设置纳入每个应用构建配置。保留工程已有的链接选项。真机和模拟器的 arm64 由不同的 SDK 构建，不可混用。默认最低版本为 iOS 13，可在构建静态库前设置 `IPHONEOS_DEPLOYMENT_TARGET`。

```xcconfig
FL_DART_TARGET[sdk=iphonesimulator*][arch=arm64] = aarch64-apple-ios-sim
FL_DART_TARGET[sdk=iphonesimulator*][arch=x86_64] = x86_64-apple-ios
FL_DART_TARGET[sdk=iphoneos*] = aarch64-apple-ios
OTHER_LDFLAGS = $(inherited) -Wl,-u,_fl_dart_api_v1 -Wl,-export_dynamic -liconv "$(SRCROOT)/FlDart/$(FL_DART_TARGET)/libfl_dart.a"
```

Dart 通过 `DynamicLibrary.process()` 查找静态入口，链接器需保留该符号。应用启用了显式导出列表时也要纳入此符号。

### 桌面端

- macOS 将 `libfl_dart.dylib` 放入签名应用的 `Contents/Frameworks/`，签名前一并嵌入并签署。默认最低版本为 macOS 14，可设置 `MACOSX_DEPLOYMENT_TARGET`。
- Linux 原生构建将 `libfl_dart.so` 放在可执行文件同目录的 `lib/`。
- Windows 在匹配 Rust 目标的 MSVC 开发人员环境执行脚本，将 `fl_dart.dll` 和同目标的 `target/<目标>/release/fl_ffi.dll` 一起放在应用程序旁。

## 阅读器示例

在空白 Flutter 工程中添加本仓库 `bindings/flutter` 的路径依赖 `fushi_layout`。把 [native.dart](../example/lib/native.dart)、[page_demo.dart](../example/lib/page_demo.dart) 和 [font_picker.dart](../example/lib/font_picker.dart) 复制到 `lib/`，把 [fonts.css](../../../conformance/fonts/fonts.css) 和[已核验](../../../conformance/fonts/README.md)的 `files/NotoSansSC.ttf` 平放在工程的 `assets/`，在 pubspec 的 `flutter.assets` 下声明 `assets/`。按目标打包上面的库，执行 `flutter run -t lib/native.dart`。示例使用同一书脊与进度实现，支持单页、对开、连续模式、横竖切换和旧书签恢复。字体只用于本地验证，分发时按其许可证附带声明。

### 在移动端核验最终画面

把 [native_smoke.dart](../example/tool/native_smoke.dart) 与 [native_gestures.dart](../example/tool/native_gestures.dart) 复制到同一工程的 `tool/` 下。手势巡检还需要保留 Flutter 模板的 `flutter_test` 开发依赖。先只验证排版通道时使用第一个入口。第二个入口包含前者，还会在实际页面上发送指针事件。

```sh
flutter run -t tool/native_smoke.dart
flutter run -t tool/native_gestures.dart
```

- `FL_READER_READY` 记录页数与阅读节点数。检查中文搜索、位图读回、分页、滚动、深色竖排重排，再单独启动获脚本权限的纸色会话，核对脚本改字、链接目标与版本。成功打印 `FL_NATIVE_OK` 并打开阅读器。
- `FL_GESTURES_OK` 记录横排保存的书签和竖排对开的左右页号。巡检会点击标题、返回原文、存取书签、切换方向、点按左页、向两个方向拖动并返回。通过时画面停在竖排对开，方便检查正文、页序与系统无障碍树。
- 任一 `FL_*_FAIL`、缺少对应成功记录或应用异常退出均视为失败。校验在发布构建中也有效。测试入口只供本地核验，请勿作为产品入口。

本入口用于检验库与 Flutter 画面的连接。生产应用的手势、授权、设备读屏、内存峰值和发布切换须用实际内容另行验收。
