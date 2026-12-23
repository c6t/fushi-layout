# EPUB 阅读器对照

基于 [PR #47](https://github.com/hajisensai/fushi-layout/pull/47) 的 `12c4848`，适配 Fushi 的 `ReaderEngineBundle`、`ReaderViewMode`、原生净化接口和事件桥。Fushi 提供输入，验收顺序见 [GOVERNANCE](../../../GOVERNANCE.md)。

本机 Flutter 与 WKWebView 使用同一份原创注音章节。运行要求、设备与计时口径见[阅读器同机对照](../../../docs/reader-device.md)。该诊断独立于下方的 Fushi 接入测试，两者的结果不能相互替代。

## 运行

依赖 Node 24、Python 3.10+、Chromium 和本仓库两支 release 程序。Fushi 检出应已按自身流程完成依赖、补丁、i18n 和原生库构建。用与该检出匹配的 Flutter 和 Dart SDK 运行。检测到 `fushi/tool/heavy.dart` 时通过它的 `--here` 模式执行定向 Flutter 测试。每次 prepare 使用独立批次号，防止命中另一批输入的测试缓存。较早的检出仍可直接执行 `flutter test --no-pub`。Flutter 可写自身编译缓存，无需把测试文件复制进 Fushi 仓库。

下例在本仓库根目录使用 PowerShell。环境变量 `FUSHI_REPO` 指向含 `fushi/` 的 Fushi 检出，默认由 Fushi 调度器检查和准备原生库，需要覆盖时才将 `FUSHI_COMPUTE_LIB` 指向已自行验证的同版动态库，`CHROME` 指向 Chrome for Testing 可执行文件。

```powershell
cargo build --release -p fl_engine -p fl_conformance
node conformance/fonts/fetch_fonts.mjs
$reader = 'conformance/hosts/reader'
$out = 'conformance/out/reader-w3c-host'
python "$reader/w3c.py"
node "$reader/host.mjs" prepare --out $out --codehibiki $env:FUSHI_REPO --samples 99 conformance/out/reader-w3c/books
python "$reader/w3c.py" --offline --check-host $out
node "$reader/host.mjs" render --out $out --chrome $env:CHROME
node "$reader/host.mjs" baseline --out $out --engine target/release/fl-engine.exe --differ target/release/fl-conformance.exe --hyphen-data (Join-Path (Split-Path $env:CHROME) 'hyphen-data')
node "$reader/host.mjs" verify --out $out
```

* 最小回归可运行 `python conformance/hosts/reader/smoke.py` 生成两章原创 EPUB（普通段落、来源自带 ruby）。将上例输入换为 `conformance/out/reader-source/smoke.epub`，指定独立输出目录，跳过两条 W3C 命令。
* 首次运行 `w3c.py` 时，它按 [corpus/epub](../../corpus/epub/README.md) 的锁定清单 `epub-tests.json`，从 [W3C EPUB 测试仓库](https://github.com/w3c/epub-tests/tree/41a08f90ec71ae3d57bce69f1c69949f884bdca5)的固定提交拉取文件，逐个校验 SHA-256，再把清单里带 `spine` 检查的七个用例打包成 EPUB。许可见 [corpus/epub/LICENSE](../../corpus/epub/LICENSE) 与本地缓存 `cache/LICENSE.md`。本仓库只存路径和摘要，正文只放在被忽略的输出目录。之后再运行可以加 `--offline`。
* `--check-host` 独立解析 OPF，与本机 Fushi 导出的每一章比较顺序、线性标记和翻页方向元数据，按 `fl-epub-rs/1` 格式输出（见 [docs/pagination.md](../../../docs/pagination.md#对照方式)）。七组用例覆盖：默认排版、乱序清单、重复引用、非线性引用，以及缺省、从左到右、从右到左三种翻页方向。它只核对书脊元数据。实际翻页顺序与链接激活另跑下方的原生导航用例。
* `prepare` 也接受本机受信任的 EPUB 路径或目录。每次生成独立的 `run-*`，不清空先前批次。尽量选择新输出目录。仅在自己的机器保留解包文件、日志、转储、差异和清单。只有 `summary.json` 是脱敏报告，分享前仍应复核。
* `prepare --profiles desktop-horizontal,desktop-vertical` 可只跑部分组合。部分组合用 `summary` 看统计，不能通过 `verify`。单章排查可对 `render` 加 `--only b01/ch0000`；修改引擎后复用同一参考运行 `baseline` 即可。
* `verify` 和 `summary` 都写脱敏报告。只有六组连续模式全部得到可信参考、全部严格通过，`verify` 才返回 0。缺组合、未判定或引擎差异返回非零。用例必须对应同一批次和同一次渲染。脚本报错、未完成恢复、字体回退、字体加载失败、外网请求在参考端单独记为不可判定。诊断副本只用于归类。
* 桌面和手机为 Chromium 的两套模拟视口。连续模式按横排、竖排、跟随原书的深色分组，保留 Fushi 样式与净化，采用标准模式和锁定字体。分页参考组保留阅读器引擎与多栏布局，检查静态定格前后 L1 保真。它独立汇总，不参与主对照通过率。这些结果不含移动真机、L2、L3，也不足以批准 WebView 切换。

## 多语种插图书

要求 Fushi 的章节净化和样式入口支持 `contentLanguage`（在 `cdde696a517` 实测）。书籍语种交给 Fushi 解析。读取净化后的根元素及正文 `lang`，保留章节覆盖和段内语言，按公共字体表补足回退。静态页复现阅读器按逻辑视口取整的边距，分页页仍由真实脚本计算。跨目录合页从原插图章解析地址，按接收正文的路径重新编码。

```powershell
$reader = 'conformance/hosts/reader'
$out = 'conformance/out/reader-illustrated'
python "$reader/smoke.py" --illustrated
node "$reader/host.mjs" prepare --codehibiki $env:FUSHI_REPO --out $out --samples 3 --study-samples 16 conformance/out/reader-source/illustrated.epub
node "$reader/host.mjs" render --out $out --chrome $env:CHROME --concurrency 2
node "$reader/host.mjs" baseline --out $out --engine target/release/fl-engine.exe --differ target/release/fl-conformance.exe --hyphen-data (Join-Path (Split-Path $env:CHROME) 'hyphen-data')
node "$reader/host.mjs" verify --out $out
node "$reader/host.mjs" anchors --out $out --chrome $env:CHROME
python "$reader/smoke.py" --check-illustrated $out
```

- 严格和诊断对照都用 `--local-images --resource-root <本书解包目录>`，按宿主的图片限额和解码规则排版静态快照。命令行默认不开启本地图片。该选项要求显式指定资源根，限定可移植绘制端的静态文档，不能与脚本执行共用。引擎逐请求验证主文档和图片的文件边界。
- 纯插图章节必须由 Fushi 标记，学习单位为零。它单列 `imageCases`、`imagePassed` 和 `image-map.json`，检查脚本恢复、图片解码、实际图片盒与严格几何。零样本不计入文字命中，每组仍须包含正文。最终检查另行读取 HTML 和两端转储，核对 3 章 × 8 组的语言、图片地址、48 × 32 固有尺寸、合页居中和分页定格。
- [CSS 2.2 §10.3.4](https://www.w3.org/TR/CSS22/visudet.html#block-replaced-width) 要求替换元素先求使用宽度再分配外边距。按[书写模式的轴映射](https://www.w3.org/TR/css-writing-modes-3/#dimension-mapping)，竖排行内轴沿物理高度。见 `aspect_ratio_vertical.rs` 中的自动外边距和正交包含块回归。

## 阅读位置回归（C0-6）

`prepare --study-samples N` 按每章原生学习单位数等距抽取至多 N 项（1–64，超过一项时包含首尾）。不指定时跳过这项导出。沿用 Fushi 的 chapterPlainText、chapterCharacterCount 和 studyCharClassOf。首码点可还原内容，含此信息的 manifest.json 和原始转储只留在本机。

在仓库根目录准备上述环境，运行两本原创书的定位回归。

```powershell
$reader = 'conformance/hosts/reader'
$out = 'conformance/out/reader-study'
python "$reader/smoke.py"
python "$reader/smoke.py" --extended
node "$reader/host.mjs" prepare --codehibiki $env:FUSHI_REPO --out $out --samples 2 --study-samples 64 conformance/out/reader-source/smoke.epub conformance/out/reader-source/extended.epub
node "$reader/host.mjs" render --out $out --chrome $env:CHROME --concurrency 2
node "$reader/host.mjs" baseline --out $out --engine target/release/fl-engine.exe --differ target/release/fl-conformance.exe --hyphen-data (Join-Path (Split-Path $env:CHROME) 'hyphen-data')
node "$reader/host.mjs" verify --out $out
node "$reader/host.mjs" anchors --out $out --chrome $env:CHROME
```

`anchors` 在单独页面中运行导出的真实 ReaderEngineBundle 和启动配置，不改变 render 的静态主对照。它检查当前批次、浏览器版本和用例标识。每个位置经阅读器 textNodeAtCharOffset、unitStartOffset 和节点基址核对，再按元素路径、文本节点序号、UTF-16 字素偏移与首码点在引擎转储中查找有面积的矩形。注音等非正文子树不能提供命中。每章依次恢复抽样首项、中项、末项和首项，等待两帧后检查定位结果仍在视口内。

只有八个组合完整、每章都有可测单位、每个抽样位置和四次跳转都成功且没有页面错误时，anchors 才返回 0。anchors.json 只记录批次与各组计数。该命令独立于 verify，不比较像素、翻页几何或原生宿主的持久化。分页参考组可能通过锚点核验而存在布局差异。真实文件的日志和原始数据不能提交。

### 扩展书的严格对照

原始两本书共 32 组。Fushi `cdde696a517` 下学习单位、位置回跳和旧书签可独立核验。扩展书的 16 个页面仍有严格文字差异，`verify` 应报告差异。仅在另存的诊断副本中对 `body` 设 `text-autospace:no-autospace`，可分离[混排自动空隙](../../../docs/typography-specs.md)与字形度量的影响。该样本中，除手机分页第一章外，残余字素坐标和尺寸差均不超过 1/32 CSS 像素。

手机分页第一章第七段共有三行，栏尾能放两行，继承 `orphans:2; widows:2`。Chromium 将它拆为两行加一行。段前存在可用断点，整段移至新栏即可容纳，因此按 [CSS Fragmentation 3 §4.4 规则 3](https://www.w3.org/TR/css-break-3/#unforced-breaks) 保持三行一起换栏。对应 `multicol.rs` 的三行用例也验证降至 `widows:1` 时允许拆分。此判定未改动主对照的输入、阈值或结果。

### 连续阅读宿主实测

anchors 会在每个用例目录额外写入 anchor-map.json，包含本次渲染标识、核验状态、抽样位置的 DOM 坐标及旧进度的目标节点和滚动坐标。仍作为本机材料处理。复跑下列测试前，先用上面的两本原创书执行完整导出与 anchors。测试只接受这两本书的固定目录和章节文件名，资源回调只提供仓库锁定字体。

```powershell
cargo build --locked --release -p fl_host --example fl_view_host
$env:FL_READER_CASES = (Resolve-Path conformance/out/reader-study).Path
Set-Location bindings/flutter/example
flutter test --no-pub -r expanded tool/chapter_test.dart
```

检查 render、baseline、anchor-map 的版本一致后，逐项比较原生首码点、Fushi 阅读器 DOM 坐标和 fl_host 返回的字素。首个视图保存的定位记录跨视图复用。每次恢复后再用字素中心点点击，确认仍映射到同一学习单位。另以 2500、5000、7500、9899 为归一化旧进度，在 Chrome 的同一阅读器会话中调用 findNodeAtProgress 和 restoreProgress。按顺序重放到 Flutter，比较目标节点的首个学习单位、路径和节点序号。Chrome 窗口滚动取整，连续阅读实测要求两端滚动向量差的长度不超过 0.5 CSS px。没有目标时两端都须保持原位。分页定格组不计入连续阅读。

### 旧书签与阅读位置往返

从仓库根目录开始。先完成上面两本原创 EPUB 的 prepare、render、baseline 和 anchors。Fushi 检出须有可用的 Flutter 工作区和 heavy.dart 调度器，环境变量与 prepare 相同。

```powershell
cargo build --locked --release -p fl_host --example fl_view_host
node conformance/hosts/reader/host.mjs roundtrip --codehibiki $env:FUSHI_REPO --out conformance/out/reader-study --chrome $env:CHROME
```

1. 本机经 Fushi 的调度器运行 [Flutter 测试](dart/reader_roundtrip_test.dart)。每种组合建立独立临时 SQLite 库，按 Fushi 的 v127 迁移测试构造旧书签列和用户版本。只用第二本原创书的两个长章，不传入任何个人数据库。
2. 用原应用的书签逻辑读出 50% 的旧进度，沿阅读方向继续滚动。手机尺寸横竖排前进 160 CSS px，桌面尺寸横排移到章末，桌面尺寸竖排前进 17 CSS px。在 Fushi 的 600 ms 预算内取宿主阅读区间，分别用已读数除以总数和精确学习单位序号作为分数和重开位置，交给原应用的保存参数函数和进度会话写入，同时新增一条精确书签，保留旧记录。
3. 关闭进程和库。重新读取进度及两条书签，在另一种尺寸和相反书写方向下恢复，核对首码点、学习单位、DOM 坐标和点击。每次启动 Chrome 新页面时只替换原配置的 initialCharOffset，等待原阅读器恢复完成，在任何二次定位之前核对可见性和 DOM 坐标。
4. 输出目录内的 `reopen-<批次号>.log`、`reopen-<批次号>.json` 和 `reopen-<批次号>-check.json` 仅供本地使用。最后一份必须是本次运行结果且 complete 为 true、passed 为 8。仅重放已成功的数据库阶段可给 anchors 加 `--reopen <批次号>`。渲染版本或原始导出批次不一致会拒绝重放。

该测试调用真实进度仓和阅读器脚本，使用独立 Flutter 测试进程与 Chrome。应用导航、系统 WebView、进程被强制终止、跨设备同步和原生分页还需单独验收。

### 连续视口采样

使用含 [Fushi #5308](https://github.com/hajisensai/Fushi/pull/5308) 修复的检出重新 prepare。旧版本曾沿分页轴计数跨屏长段末边。独立保存旧导出，避免跨版本混用。anchors 的连续组调用 `window.fushiProgressDetails()`，按初始位置、四个旧进度、从 50% 落点沿块轴前进 17、60、160、317 CSS px 的顺序记录窗口及四段数据。位移会被浏览器夹到实际可滚范围，因此九个采样步骤可能落在同一个位置。Flutter 回放滚动坐标后严格比较章节总数、已读数、精确偏移和可见终点。滚动取整误差仍按 0.5 CSS px 验证。

## 原生单页回归

先完成上面的原创 EPUB 导出与 anchors。下列命令从仓库根目录执行。使用独立分页输入，保留原始连续流和多栏参考。两本原创书没有刻意留空的页面，要求每一页都包含正文。另用 Rust 测试显式空白块、强制分页和隐藏文字。

```powershell
cargo test --locked -p fl_host --test chapter native_
cargo build --locked --release -p fl_host --example fl_view_host
$env:FL_READER_CASES = (Resolve-Path conformance/out/reader-study).Path
Set-Location bindings/flutter/example
flutter test --no-pub -r expanded tool/native_page_test.dart tool/page_demo_test.dart
```

逐页要求学习单位区间连续、顺序单调、无未归页单位。对照连续文档的 DOM 坐标并检查页首尾字形矩形内有不同颜色的像素。此检查可发现整页被裁掉的情形，不能判定字形外观是否与浏览器逐像素相同。用同一条记录跨窗口和方向恢复，另对每个组合查验五种旧书签。上述 roundtrip 命令还会把重开的真实临时库位置交给原生分页选页，断言命中原位置。

每个页首尾字形的可见中心还要经 page_pick 返回同一正文节点、学习单位和 UTF-16 位置。跨每一对相邻页正向、反向拖选，比较文字、半开区间、方向和目标页矩形。page_demo_test 以随包宿主验证界面缩放、中缝、奇数末页和横竖排的翻页方向。长按拖过一对可见页与逐页调用协议分别验收。

## 跨章和书脊交互

在原生单页回归的同一目录与 FL_READER_CASES 环境下，运行 `flutter test --no-pub -r expanded tool/spine_test.dart tool/spine_epub_test.dart`。合成章节覆盖损坏章、返回位置、误触、在途关闭、重复路径、非线性条目和链接解码。两本原创书按手机单页、桌面对开，横排、竖排与深色分别验证双向换章。用加载次数及会话、画面对象身份检查立即回翻的复用。

另从仓库根目录运行锁定的 W3C 子集。只取 desktop-horizontal 配置，强制顺读时使用书脊指定的页面推进方向。先独立核验导出与 OPF 的顺序、linear 和方向，再实际加载每一章、翻到末尾并点击非线性目标的书内链接。

```powershell
$reader = 'conformance/hosts/reader'
$out = 'conformance/out/reader-w3c-spine'
python "$reader/w3c.py"
node "$reader/host.mjs" prepare --codehibiki $env:FUSHI_REPO --out $out --samples 99 --study-samples 64 --profiles desktop-horizontal conformance/out/reader-w3c/books
python "$reader/w3c.py" --offline --check-host $out
cargo build --locked --release -p fl_host --example fl_view_host
$env:FL_W3C_SPINE = (Resolve-Path $out).Path
Set-Location bindings/flutter/example
flutter test --no-pub -r expanded tool/spine_w3c_test.dart
```

用例只核验书脊导航。默认版式的视觉要求、完整阅读系统规范、移动真机与书库接入仍需独立测试。锁定上游许可和版本见 [epub-tests.json](../../corpus/epub/epub-tests.json)。

## 连续跨章交互

使用与上文相同的两本原创书和 FL_READER_CASES，从 bindings/flutter/example 运行 `flutter test --no-pub -r expanded tool/flow_test.dart tool/flow_epub_test.dart tool/flow_widget_test.dart`。连续拼接在独立输入中调整宿主的短章最小高度和非末章留白，保留原始参考。两边分别核对学习单位、视口裁切、章界点击、活动章序号和恢复后的偏移。以两侧可见字素为端点正反向拖选，逐章比较 UTF-16 区间、文字、裁切矩形和端点覆盖，检查活动章不变。界面用例验证跨章时两个表面都有高亮，重新点击后只保留目标章。另以固定字体覆盖三个书写方向、短章同屏、非线性引用、迟到预取、过期输入和损坏邻章。

Fushi 参考行为可用其检出中的 `tool/reader_pitch_headless/continuous_seamless_chapters_probe.mjs` 和指定的 puppeteer-core 执行。CHROME_PATH 指向本机 Chromium，FUSHI_ENGINE_JS 指向原始导出批次 host 目录的 engine-windows-continuous.js。该探针有独立用书与交互序列，单独报告，不能作为新宿主同一事件轨迹的逐帧对照结果。

## 朗读节点回归

从 bindings/flutter/example 运行 `flutter test --no-pub -r expanded tool/reading_nodes_test.dart tool/page_demo_test.dart`。对照 Flutter 模拟无障碍遍历顺序、Tab 逐段焦点、标题、图片替代文本、链接操作和已滚过链接的拒绝。另在 native_page_test 中按页拼回整章朗读文本，逐字与同一输入的完整阅读节点比较。flow_epub_test 检查每个可见章的朗读矩形都在切片内。此类自动测试不评价语音合成质量。

## 原生分页验收草案

本节梳理 [#44](https://github.com/hajisensai/fushi-layout/issues/44) 的行为约束。下表的输出是测试要求，尚未更改公共转储契约。断点规则、引擎实现与对照方式的完整规范见 [docs/pagination.md](../../../docs/pagination.md)。

| 层次 | 核验方式 |
|---|---|
| 阅读顺序 | 依 [EPUB Reading Systems 3.3](https://www.w3.org/TR/epub-rs-33/) 保存 spine 的每次引用和顺序。允许顺读时跳过非线性条目，但点链接必须呈现目标或规定的后备。重复引用各自可定位，链接跳到线性顺序中的第一次。翻页方向独立于资源顺序。 |
| 页盒 | 依 [CSS Paged Media 3](https://www.w3.org/TR/css-page-3/) 解析页尺寸、页边距和左右页。横排从行内方向、竖排从块流方向确定 CSS 页面推进方向。页尺寸变化时按当前页可用空间重新布局，记录空白页及原因。 |
| 强制断页 | 依 [CSS Fragmentation 3 §4.3](https://www.w3.org/TR/css-break-3/#forced-breaks) 传播相邻盒的断点请求。强制断点优先于避免断开，方向要求冲突时取流中较后的要求。分别测试左右页和正反页。 |
| 自动断页 | 依 [§4.4](https://www.w3.org/TR/css-break-3/#unforced-breaks) 区分块间、行间与内容边缘断点。优先同时满足避免断开和孤行约束，空间不足先放宽孤行限制，再放宽避免断开。超高的不可分对象也要保证向前推进。允许多个合法断点时验证约束，避免把浏览器某个选择定为唯一正确值。 |
| 跨页片段 | 区分 `box-decoration-break: slice` 与 `clone`，核对每段背景、边框、内边距和文字范围。空段、图片、嵌套块与竖排同测，逐页验证无丢字、重字和死循环。 |

当前 fl-tree/2 已包含跨片段的矩形列表（[#43](https://github.com/hajisensai/fushi-layout/issues/43)）。页盒和页内学习单位信息通过实验宿主接口输出，没有修改公共转储格式。Chromium 打印和 Fushi 多栏只提供调查线索。原生分页仍需独立的逐段几何、像素和规范用例。
