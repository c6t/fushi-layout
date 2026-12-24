# Flutter 宿主原型

`FlView` 接收一张已解码的 CPU 位图、`fl-display/2` 元数据、可选高亮层和阅读节点。示例用 [fl_host](../../docs/host-api.md) 的真实静态会话生成元数据，并用同版本的 fl-engine 绘制原图。支持切换横竖排、平移和缩放、首句高亮开关、点按坐标、长按与语义操作。组件不执行网页脚本，不打开链接。符合平移条件的页面可以在滚动时只绘制新露出的区域。正式 FFI 和 Fushi 生产页面尚未接入。

## Windows 实时示例

从仓库根目录运行 `./bindings/flutter/build_windows.ps1`。需要 Windows x64、PowerShell 7、Node、Rust、Flutter 和 C++ 桌面工具链。可传 `-Flutter <flutter.bat 绝对路径>` 指定 SDK，`-Offline` 仅限制 pub 使用已有缓存。构建会核对锁定字体与对应许可的 SHA-256。首次从同一上游提交获取许可，后续从 conformance/fonts/files 复用已核验的副本。脚本生成独立桌面工程，验证实际随包进程，再输出压缩包路径和 SHA-256。解压整个目录后启动 `fl_view_example.exe`，不要单独复制 EXE。

示例允许编辑中日文，注音写作 `｜東京《とうきょう》`。提交后使用实时会话重新排版，调整字号、横竖排或深色模式复用当前解析树，点按高亮整句，搜索在正文中匹配，上一屏与下一屏按实际滚动范围移动。竖排向左使用负的 x 坐标。输入转义后再插入受控的 ruby 标记，资源限预览字体目录。滚轮按阅读方向移动文档，连续输入合并到最新位置。首次加载仍排版完整文档，滚动复用规则见下文。搜索报告匹配总数，未自动跳到屏外命中。

`FlSession` 将命令串行化，经 `FlTransport` 收发版本化消息。桌面开发桥 `PreviewTransport` 只和同目录的 `fl_view_host.exe` 通过标准流通信，不监听网络端口。该传输用于开发与测试，不作为移动端生产接口。界面不再用预生成图片模拟实时操作；原来的固定样本保留作金图与控件回归。

## 词典交互

点击顶部的“词典交互”打开随包的原创 MDX 词条。点 CN 收起和展开中文释义，点 lamp 或 UK audio 查看宿主收到的请求。示例没有实际跳转或音频文件。普通正文编辑器仍按纯文本处理输入。开发包需完整解压，保留 styled-entry.html、字体和进程文件的相对位置。

仅在 `PreviewTransport.start` 指定包回调和 `interactive: true` 才启动可执行脚本的端点。用 `FlSession.loadInteractive` 加载，再用 `activate` 发送当前帧上的真实点击。成功返回新帧和可选动作。宿主验证文档版本和允许的目标后再处理动作。示例只接收两个已知目标，包回调只提供一个样式表和两个字体。完整限制见[脚本沙箱复核](../../docs/script-sandbox.md)。

## 本机字体（H8）

Windows 实时排版窗口默认使用随包字体。点“选择本机字体”，按文件名搜索并选一个字面，编号从 0 开始。若选定的字体无法读取或排版失败，窗口保留上一张成功的帧。点当前字体名称再选“恢复随包字体”即可切回。该选择仅对实时排版窗口的当前会话生效。

Flutter 包中的 [FlDeviceFont](lib/device_fonts.dart) 在独立 isolate 内扫描可读目录，按扩展名和 12 字节文件头列出 TTF、OTF、TTC 和 OTC。默认候选目录覆盖 Windows、Android、macOS 和 Linux 的常见字体目录。扫描不跟随子目录中的链接，不调用平台字体管理器。iOS 目前只能由应用指定已授权的目录或文件。系统字体不会写入发布包或对照基线。

```dart
final catalog = await FlDeviceFont.enumerate();
final fonts = FlDeviceFont.fallback(catalog, selected: chosen, japaneseFirst: true);
final transport = await PreviewTransport.start(read: readPackage, deviceFonts: fonts);
```

其中 `chosen` 为宿主选中的字面，`readPackage` 为原有包资源回调。文件和索引不得取自内容输入。每个进程只在启动时接收一次字体字节，最多 12 项、单项 48 MiB、总计 96 MiB。对照与普通预览不启用该通道。Windows 实时排版和 Android 试读共用选字与回退规则。Android 只允许两个系统字体目录内的直接子文件。

在安装 Meiryo 的 Windows 上，构建 `fl_view_host` 的 release 示例后，进入 `bindings/flutter/example` 执行 `flutter test tool/device_fonts_test.dart`，验证字体选择、失败回退及恢复原始像素。自定义 `FL_TEST_EXE` 和 `FL_TEST_FONTS` 可改测打包后的宿主及其随包字体。

## Android 阅读器调试预览

这是内置原创章节的独立 APK，默认单页，可切对开和连续阅读。Android 后台线程通过 ProcessBuilder 启动安装目录中的 Rust 预览宿主，沿用桌面消息协议。每个会话独立持有一个进程，关闭会话、通信超时或 Flutter 引擎解绑时释放。默认读取 APK 内登记的字体与样式，不打开个人书架。未接入生产 C ABI 或移动端正式发布渠道。

点工具栏的字体图标（“选择排版字体”），搜索文件名或字面编号，例如输入 `SansCJK`。选择后以原文锚点重排，保留书签与注记返回记录。连续阅读继承进入时的字体，之后可独立切换，退出后分页设置不变。用“恢复随包字体”切回。此预览只修改内置试读的字体声明，不改用户书籍的 CSS。

Flutter 向 Android 发送系统目录编号、单个文件名和字面索引。后台线程只接受 `/system/fonts` 或 `/product/fonts` 直属的常规字体文件，校验规范路径、扩展名和长度后，按启动协议流式写入独立宿主。页面请求无法改变这个列表。目录内容由系统镜像决定，无需申请外部存储权限。

在 Windows 上使用 PowerShell 7、JDK 21、Python 3、Node、Flutter 3.50 模板、Android SDK 和 NDK 28.2.13676358。从仓库根目录执行以下命令，确保 ANDROID_HOME 指向 SDK。脚本使用当前 Rust 工具链和下列四个 Android 目标，仅在 target 下创建新工程。

```powershell
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android i686-linux-android
./bindings/flutter/build_android_preview.ps1 -Flutter <flutter.bat绝对路径>
```

可用 -Ndk 指定 NDK 目录。-Offline 只让 pub 和 Gradle 使用本地缓存，首次构建仍需提前准备 Rust 依赖、SDK、锁定字体与许可。产物是调试签名 APK，最低 API 26。APK 包含 ARMv7、ARM64 和 x86_64。Flutter 3.50 模板不打包 32 位 x86，该目标单独构建和验证 Rust 宿主。该构建不改动 Fushi 主仓库。

架构映射见 [abis.json](android_preview/abis.json)。生成工程内的 `size-report.json` 记录各宿主的字节数、SHA-256、加载段最小对齐和 APK 大小。可用 `python bindings/flutter/android_preview/verify.py --apk <APK路径>` 复核。已有 Android 确定性任务运行时会构建四个宿主，在 x86_64 模拟器执行宿主测试，上传 `android-host-checks`。本地可对支持目标 ABI 的测试模拟器执行以下命令，检查字体回调、分页、点击、链接和脚本滚动。转译运行不能替代 ARM 真机验收。

```powershell
python bindings/flutter/android_preview/smoke.py --serial <模拟器序列号> target/x86_64-linux-android/release/examples/fl_view_host
```

## 阅读器语义和焦点

FlReadingLayer 按章节和物理页的阅读顺序输出语义组，组内按 DOM 顺序提供正文、标题级别、链接和图片替代文本。对开和跨章视图可以 Tab 逐段聚焦，按 Enter 或空格激活链接。分页链接经 pageLink 校验页号、排版版本与可见路径，应用自行决定是否跳转。连续阅读通过 FlFlowReader.link 解析当前切片里的链接。非交互的独立位图仍保留原有语义接口。

```powershell
cd bindings/flutter/example
flutter test --no-pub -r expanded tool/reading_nodes_test.dart tool/page_demo_test.dart
```

## 练习卡

在顶部点“练习卡”图标，点按卡面输入框，在 Flutter 输入窗口提交平假名，再点“显示答案”。背面的例句可用滚轮滚动。练习卡使用原创内容，答案只保留在页面状态中，不读写复习记录。

`FlSession.hit` 返回的 field 指示宿主可提供的输入类型。用同一版本、坐标调用 setValue 提交最终文本。交互页面 scrollTo 会把事件交给脚本，随后返回更新帧。示例通过独立的 `--card-demo` 模式启用 showAnswer，翻面成功后换用新的文档代号。不要把脚本请求直接交给系统或把任意字符串当作复习操作。

## 视口复用

静态页面的普通文字和纯色盒可以保留排版。滚动量必须同时对齐 CSS 像素和设备像素；固定或粘性定位、变换、图像、分层与依赖视口交叉观察的内容仍完整渲染。文档代号与排版代号同时匹配时，Flutter 才能使用保留位图。缩放、换字号、换方向、切主题及文档替换时使旧缓存失效。默认最多保留 8 张、合计 16 MiB 的已解码位图，按宽 × 高 × 4 计算，不含当前应用持有的图像及图形驱动开销。构造 FlSession 时传入 retainedBytes 为 0 可禁用复用。

单轴移动时选覆盖面积最大的位图。完全重合就复用已有句柄，部分重合则按设备像素拼接新条带。没有重叠时回传整帧。新图始终由正文和无高亮的旧图拼接，高亮与语义按最新版本单独更新。该方式仍复制文档级几何，长文首次布局与局部 DOM 重排另需验证。

## 输入和所有权

- 宿主持有 `ui.Image`，控件销毁或替换且旧帧不再显示后释放。位图宽高为视口 CSS 尺寸乘 DPR 后四舍五入。
- `document` 与 `revision` 绑定到每次交互及高亮。换页中断旧手势；外部传入的 TransformationController 由调用方管理。坐标先逆变换回 CSS px，再交回宿主。
- 高亮只接受 `Session::overlay_commands` 输出的 push、纯色矩形、pop 子集。绘制顺序由列表决定，同层相交区域不重复叠加透明度。
- 语义按 DOM 阅读顺序暴露正文、标题、链接、图片替代文本。注音与基文分离，aria-hidden 子树不读。激活链接只传元素路径和版本，调用方仍须判权。未实现完整的浏览器可访问树。

## 验证

从本目录执行 `flutter pub get`、`flutter analyze --no-pub lib test example/lib` 和 `flutter test --no-pub`。测试对比两张高亮截图、清空后与原帧逐像素比较、验证坐标变换、过期手势、协议拒绝和分段语义。进入 `example/` 后再运行 `flutter test --no-pub`，验证真实资源包加载、横竖切换和首句高亮。正常测试不要传更新参考图的参数。

联调时在根目录运行 `cargo build --locked --release -p fl_host --example fl_view_host`，再在 `example/` 执行 `flutter test --no-pub tool/live_session_test.dart tool/live_widget_test.dart tool/scroll_pixels_test.dart`。测试默认使用工作区构建与锁定字体。打包脚本另用 FL_TEST_EXE 和 FL_TEST_FONTS 指向随包进程和字体，真实界面不接收这两个测试参数。

## 重建样本

仅在确认引擎变化后重建，检查差异并单独复核参考图。在仓库根用 PowerShell 运行以下命令。默认 FreeType 度量，输入取仓库日文冒烟页。

```powershell
node conformance/fonts/fetch_fonts.mjs
$env:FL_GLYPH_METRICS='freetype'
cargo run --locked -p fl_host --example flutter_fixture
```

另见[离屏性能试验](../../docs/display.md)。截图测试通过仅涵盖仓库里的两个示例，不能替代 Android TalkBack、iOS VoiceOver、Impeller 最终帧和产品交互测试。

## 按需取包内资源

给 `PreviewTransport.start` 传入 `read` 可启用包模式，不能同时指定 `resourceRoot`。回调按用途和规范键查宿主自己的条目表，缺失返回 null。不要用键拼接文件路径。每个包单独创建会话，回调内不能等待同一会话的排队命令。默认预览窗口沿用随包字体目录。

桌面程序的 `--package` 模式在一条命令执行期间可以逐行发出 resource 请求，带 kind、key 和 limit。每次响应先给四字节小端无符号长度，随后紧跟二进制正文，无额外换行。0xffffffff 代表缺失，0 代表空文件。Dart 每条命令最多响应 512 次、合计 128 MiB，等待回复和回调共用 30 秒。协议错误终止预览进程。此协议仅用于桌面联调，正式移动端 ABI 另行评审。

[联调测试](example/tool/live_session_test.dart)用同一份字体、CSS 和带空格的日文文件名分别走 Dart 回调和目录，比较最终 RGBA，并确认缺图后发生像素变化。

## 容错与诊断

预览内打开词条或练习卡，点右上角的信息图标查看当前文档首帧的 [加载诊断](../../docs/host-api.md)。`FlSession.loadResilient` 返回 page 和 diagnostics。默认静态，只有明确授权的交互包才传 `scripts: true`。遇脚本回退时保留可滚动正文，禁用脚本操作。计数按加载阶段统计，不能代表后续事件的状态。

构建 release 版 fl_view_host、准备锁定字体并安装示例依赖后，在 example 下运行 `flutter test --no-pub tool/diagnostics_test.dart`。可用 FL_TEST_EXE 和 FL_TEST_FONTS 指定绝对路径，复核 Windows 开发包。测试只加载仓库原创词典页和随库锁定的 jQuery。

动态插入的外链脚本由调用方通过 `scriptPreloads` 指定候选地址，仍须包回调按 script 用途授权。可在仓库根目录用下面的 PowerShell 命令生成 Chrome 参考图，再进入 example 运行测试。未指定参考目录时跳过对应的 Chrome 对照。传入 frameDocument 可启用[交互子文档](../../docs/host-api.md)，同时指定顶层文档的包键。

```powershell
node conformance/reference/extract.mjs --chrome $env:CHROME --out target/preload-cft conformance/corpus/dict/mdx/script-clock-cap.html conformance/corpus/dict/mdx/script-clock-order.html
$env:FL_TEST_CLOCK_REFERENCE = (Resolve-Path target/preload-cft).Path
node conformance/reference/extract.mjs --chrome $env:CHROME --out target/frames-cft conformance/corpus/dict/mdx/iframe-frames-access.html conformance/corpus/dict/mdx/iframe-sandbox-tokens.html conformance/corpus/dict/mdx/iframe-post-message.html conformance/corpus/dict/mdx/iframe-post-message-removed.html conformance/corpus/dict/mdx/iframe-content-self.html conformance/corpus/dict/mdx/iframe-content-script.html conformance/corpus/dict/mdx/iframe-event-handler-attributes.html
$env:FL_TEST_FRAME_REFERENCE = (Resolve-Path target/frames-cft).Path
Set-Location bindings/flutter/example
flutter test --no-pub tool/diagnostics_test.dart
```

另设 `FL_TEST_MDX_REFERENCE` 后，[整组首帧对照](example/tool/mdx_comparison.dart)读取该目录下 dict/mdx 的 360 × 640、DPR 2 横排浅色参考 JSON 与 PNG。测试还会执行本仓库 release 版 fl-engine。要求所有首帧和 7 页的 8 次点击与命令行逐像素相同。测试包使用锁定的 Noto Serif、Noto Sans SC、Noto Sans JP 和 Noto Sans Hebrew。与 Chrome 的像素差异另计。只运行受版本控制的原创语料，测试用的包键清单不应用于真实词典。

```powershell
# 仓库根目录
cargo build --locked --release -p fl_engine --bin fl-engine
cargo build --locked --release -p fl_host --example fl_view_host
$pages = (Get-ChildItem conformance/corpus/dict/mdx -File -Filter '*.html').FullName
node conformance/reference/extract.mjs --chrome $env:CHROME --out target/mdx-cft @pages
$env:FL_TEST_MDX_REFERENCE = (Resolve-Path target/mdx-cft).Path
Set-Location bindings/flutter/example
flutter test --no-pub -r expanded tool/diagnostics_test.dart
```

## 静态阅读位置

`FlSession.loadChapter` 加载宿主已经净化的静态章节，提供 chapter 稳定键、units 原生总数和可选的包内 entry。点击后的 `FlMark.anchor` 可经 toJson 保存、FlChapterAnchor.fromJson 读取。重新打开同版章节或 reflow 后，把当前帧版本和定位记录交给 restoreAnchor。chapterPoints 返回的 start 和 end 可用于 highlight。旧格式连续阅读书签可用 restoreBookmark，须区分近似与精确落点。旧进度没有可用的目标时返回 FlBookmarkLanding.unresolved，保持原位。见[协议约束](../../docs/host-api.md)和[原创 EPUB 复跑](../../conformance/hosts/reader/README.md)。

退出时调用 `FlSession.readingWindow(page)`。使用 progress 保存章内进度，用 point 的学习单位序号保存重开位置。两者独立，章末进度为 1 时仍可能有精确位置。range 是可空的半开区间。无可见正文点或超时时勿编造精确位置。只需按字形中心是否可见查询时可另用 `firstVisibleUnit(page)`。桌面调试桥 `preview_transport.dart` 在本包与示例间共享，供[跨仓临时库验收](../../conformance/hosts/reader/README.md#旧书签与阅读位置往返)直接使用。调试桥需要本地可执行文件，未接入移动端生产应用。

## 原生单页预览

静态章节加载后，`FlSession.pageAt(version, index)` 返回页号从 0 开始的 FlNativePage。按阅读顺序翻页时增加或减少 index，reverse 只用于决定屏幕上的推进方向。保存 first 或 selected 的 anchor，重排后用新版本调用 pageForAnchor。旧库持久化位置用 pageForBookmark。每个返回的 image 由使用方释放。查询不改变同时打开的连续视图。

Fushi 生成的连续流样式在章末追加了滚动缓冲区。构造独立的原生分页输入时，可在宿主样式末尾追加 `reader.dart` 的 fushiNativePageCss，或对该阅读器已经净化、装配好的连续文档调用 fushiNativePageDocument。普通 HTML、未经净化的书籍和旧多栏页面都不能使用这个适配器。详见[分页回归](../../conformance/hosts/reader/README.md#原生单页回归)。

## 点击、拖选和对开

Windows 示例工具栏的「原生分页」打开包含两章正文和一条注记的原创读物。首章标题链接到注记，可返回原文。通过目录直接跳章，或从章末滑到下一章。点按选句，长按拖过中缝选择文字，左右滑动或按上一屏、下一屏翻页。可切换单双页和横竖排。书签只在该示例会话中有效。

- `FlSpread.open` 按页号和 paired 载入单页或相邻两页。调用方决定对开偏好。阅读顺序仍按页号递增，reverse 改变左右位置及手势方向。奇数末页保留空白侧。由宿主在替换或关闭时调用 dispose。
- `FlSpreadView` 将指针从缩放后的屏幕位置还原为页内 CSS 坐标。中缝和缺页区域不发出命中。使用 `FlSession.pickPage` 取得单击位置，用 `selectPages` 连接同一排版的两个文字端点，用 `projectPagePick` 将同一选区投到另一页。把各页的结果交给 picks 叠加，不需要重绘正文。不同会话和过期版本的结果不能混用。
- 参考 [page_demo.dart](example/lib/page_demo.dart)。页间长按拖动限于同一对开内，手指移到屏外还不会自动翻页。示例没有访问真实书库或系统剪贴板。

## 原生跨章导航

书签可用普通片段 ID、命名锚点或 EPUB CFI。解包时记录包内路径和 spine 在 package 元素中的偶数步号，itemref 自身的 ID 可区分重复资源。链接可以是 `#epubcfi(/4/2/1:3)` 或 `../package.opf#epubcfi(/6/4[chapter-ref]!/4/2/1:3)`。向 `follow` 传原始链接，不预先解码。连续阅读调用 `FlFlowReader.follow(view, section, href)`，section 为链接来源。原生分页的 `fragmentPoint` 标明实际学习位置，`media` 提供时间和百分比位置。恢复和重排保留原目标。目标不存在、不可见、越出资源根或章节加载失败时保留当前画面。

脚本默认关闭。只有宿主已批准包内脚本且为这个条目提供交互连接时，才可显式指定 `FlSpineItem.freezeScripts`。加载后按当前主文档 DOM 冻结成新静态章节。宿主也可直接调用 `FlSession.freezeChapter`，用可选的 units 校验冻结后的学习单位数。后续翻页不再次运行脚本。详见[内容定位与文档交接](../../docs/host-api.md#内容定位与文档交接)。

- `spine.dart` 的 FlSpine 按书脊的出现顺序建表。key 是书籍、内容版本和本次引用的稳定组合。resource 是宿主已经解析的包内路径。重复引用共享资源路径，书签用各自不同的 key。普通翻页跳过 linear 为 false 的条目，但目录与书内链接仍可单独打开它。
- 用 FlSpineReader 统一管理当前屏和一个相邻屏。connect 每次提供独立传输，load 返回章节、学习单位总数和可选包内 entry。默认只加载净化后的静态章节。settings 是单页视口。paired 和 reverse 由调用方按阅读偏好和书脊方向决定。调用 show 打开首章、指定条目或书签，turn 顺读或回翻，follow 只解析登记的包内目标，back 返回上一个链接来源。章节导航与重排要串行调用。
- 在章末或章首调用 prepareBoundary 提前准备下一章首屏或上一章末屏。预取失败由调用者处理，前台切换失败时原章和选区仍可用。普通跨章完成后保留来时的边界屏供立即回翻。不同书籍或内容版本使用独立阅读器。current 及其会话与图像的生命周期由阅读器管理，宿主只读并在退出时 await close。
- [示例](example/lib/page_demo.dart)中的书签和返回历史只保存在内存。这里是章节边界整屏切换，不把两章拼在同一个对开里。未经验证的外部 URL 不交给系统打开。

## 连续跨章试读

Windows 示例的「原生分页」工具栏中打开「连续阅读」。滚轮、拖动或上下屏按钮沿阅读方向移动。点按邻章可切换活动章。长按文字后可以跨章拖选，选区高亮裁在各章显示区域内，拖选不切换活动章。存书签后可以改变方向再返回。本示例使用内置章节和独立会话，不会修改分页画面或个人数据。

- 用 `flow.dart` 的 FlFlowReader 传入 FlSpine、单一视图设置、章节加载和传输工厂。每章使用独立的 FlSession。已有的 Fushi 净化连续文档可调用 fushiJoinedDocument，仅在最后一章保留惯性滚动留白。
- 首次 open 后把 current 传给 FlFlowView。scrollBy 以 CSS px 接收逻辑位移，正数前进，单次最多一屏；宿主按需合并高频输入并继续提交剩余位移。prepareNeighbor 可异步预取，前台滚动与后台预取复用同一次装载。保留可见章与已加载的前后相邻章。默认跨过视口中心 24 CSS px 才换章，抵达书首尾或点按邻章时另行确定活动章。
- reading 返回活动章读数，也可明确查询另一可见章。bookmark 同时保存学习单位与字形相对首边的偏移，换方向或字号后可用新会话 open 重定位。无正文锚点时返回空值。阅读器持有所有切片位图，退出时 await close。请不要把旧视口继续用于点击或读取进度。
- 当前是独立章节视口的拼接，沿用正文盒尺寸，未模拟旧脚本的全部邻章样式重置。各章须采用同一书写轴。拖选限当前可见范围，尚未提供屏外自动滚动、手势惯性模型或用户书架接线。

### 连续阅读的跨章选区

`FlFlowReader.select(view, origin, focus)` 接收组合视口的两个 CSS 坐标。把返回的 FlFlowSelection 交给 FlFlowView.selection。parts 按阅读顺序排列，各段含章节键、章内 UTF-16 区间、章内选区、裁切过的组合视口矩形和高亮层。text 仅供预览，章节之间加一个换行，不能用拼接字符串下标还原章内位置。backward 独立表示反向操作。滚动、换章或重排后丢弃旧结果。

因空白、禁选字素或层次不一致而没有可用端点时抛出 FlInvalidSelection。拖动经过无效端点时示例保留最近一次有效结果。章节索引、文本和书签均不应写入遥测。

## 窗口变化与媒体查询

通过 `FlSession.reflow` 提交新视图。交互主文档的窗口和媒体查询监听器在同一帧内响应。实时页面继续使用回复里的 timeline。重排失败时保留上一张图，脚本出错后需重新加载才可继续交互。

从仓库根目录复跑，FL_CHROME 指向已准备好的 Chrome 可执行文件。媒体查询用例按 Chrome 每步匹配值验证通知次数。分别用桌面配置和 Chrome 触控模拟与宿主逐项对照，不排除指针和悬停查询。

`FlSettings.pointers` 第一项是主设备。触屏为主且接有鼠标的示例可写为 `const FlSettings(pointers: [FlPointer.coarse, FlPointer.fineHover])`。每次重排都传当前设备列表，传空列表恢复无指针设置。词典与练习卡示例监听 Flutter 的鼠标连接状态，收到鼠标事件后更新视图，移除后恢复默认设置。示例不自动枚举触屏或手写笔。

### 多语种排版增强开关（`FlSettings`）

`FlSettings` 另提供五项可选的宿主排版增强参数，均默认关闭且在 `toJson()` 中按需省略（默认值不改动原有协议 1 报文）：

- `defaultLang`（`String?`）：可选 BCP 47 文档级默认语种回退（如 `'ja'`、`'zh-Hans'`），仅作用于未声明 `lang` 属性的节点，不覆盖文档显式 `lang`。
- `kihonHanmen`（`bool`，默认 `false`）：启用东亚基本版面网格与基线行格对齐（`line-grid: create kihon-hanmen; line-snap: baseline`）。
- `hangingPunctuation`（`bool`，默认 `false`）：为正文段落、列表项与引文启用句读悬挂（`hanging-punctuation: first allow-end`）。
- `harmonizeFonts`（`bool`，默认 `false`）：启用跨脚本/跨字体视觉字号协调（`-fl-font-harmonize: auto`）。
- `punctuationStyle`（`String?`）：可选东亚标点宽度制度，支持 `'normal'`、`'kaiming'` 或 `'fullwidth'`（非法取值将被协议 1 拒绝）。

上述开关在 Rust 引擎侧均以零特指度 `:where(...)` 规则注入到最低优先级的宿主矩阵级联层中，始终尊重页面作者显式 CSS 的层叠退回（例如作者在段落上写 `hanging-punctuation: none` 时自动优先遵循作者声明）。详情见[宿主会话接口草案](../../docs/host-api.md#宿主多语种排版增强开关与层叠退回规则)。

```powershell
$env:FL_CHROME = $env:CHROME
cargo test --locked -p fl_host --test viewport -- --include-ignored
cargo build --locked --release -p fl_host --example fl_view_host
Set-Location bindings/flutter/example
flutter test --no-pub -r expanded tool/media_change_test.dart tool/live_session_test.dart
```

## 实时时钟

在主界面选择“实时时钟”查看日出。云层由 CSS 关键帧驱动。600 毫秒后 setTimeout 改变类名，触发太阳、天空和湖面的过渡。可以暂停、继续和重播。画面由 Rust 端渲染，Flutter 负责显示和计时。

FlSession.loadRealtime 和 tick 提供手动时钟，FlRaster.timeline 返回经过时间和下一次唤醒时间。两种入口都可传入 `frameDocument` 和 `scriptPreloads`。前者指定当前包内主文档的规范键，只有显式传入才启用子窗口交互。定时器和动画随同源窗口统一推进，朗读位置带有 `/::document/` 路径段。FlPlayback 独占会话和位图，使用 Flutter Ticker 驱动，最多保留一个在途采样请求。等待中跳过的节拍不补发，空闲后停止。控件销毁时释放 FlPlayback，不另行释放它提供的图像。
