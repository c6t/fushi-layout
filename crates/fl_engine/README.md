# fl_engine

从 HTML、样式、字体和视口生成排版片段。对照端使用 `fl-tree/2`，宿主绘制可以使用 [fl-display/2](../../docs/display.md)。旧版 `render_html`、`render_file` 仍可用；`--display-list-out` 已废弃，请改用 `--frame-out`，见[废弃流程](../../docs/display.md#旧版显示列表的废弃)。

## 复现对照

在仓库根目录准备锁定字体和带断字数据的 Chromium。CI 的 Linux Chrome for Testing 版本与校验值在 [chrome-for-testing 动作](../../.github/actions/chrome-for-testing/action.yml)。不同平台的结果分开报告。

```sh
node conformance/fonts/fetch_fonts.mjs
node crates/fl_engine/scripts/conformance.mjs --chrome <chrome> --jobs 3
cargo run -p fl_conformance -- ratchet check conformance/ratchet.json conformance/out/engine-results.json
node crates/fl_engine/scripts/conformance.mjs --chrome <chrome> --full --jobs 4 --results conformance/out/full/results.json
```

- 默认读取 [matrix.toml](../../conformance/matrix.toml) 的三组核心组合。第二组是竖排深色，第三组是纸色和 1.25 倍缩放。`--full` 展开所有两两覆盖组合。未声明 `data-fl-flow="neutral"` 的页面保留作者指定的方向。
- `--concurrency` 控制参考端，默认串行。`--jobs` 并发运行相互独立的引擎组合，按矩阵原顺序汇总。只在浏览器、字体、样例、注入方式都未变化时用 `--skip-extract` 复用参考结果。`--extract-only` 只提取参考答案、不运行引擎，配合 `--shard i/n` 只提取矩阵第 i 片（从 0 计）组合，供多台机器分别提取后合并到同一 `--reference` 目录，再用 `--skip-extract` 对全部组合比对；分片不改变任一组合的提取参数。
- `--geometry-only` 只检查 L1。完整运行对文字、词典、逐步交互和引擎回归样例逐页执行 L1 和 L2。L3 从 WPT 清单取测试页和参考页，两页都由本引擎绘制，然后逐像素比较。浏览器自身的已知失败不豁免引擎。
- 输出目录由 `--results` 的父目录决定。汇总表在 `engine-summary.md`，逐项结果在 `engine-checks.json`，含各层、组别、用例、组合、像素差和引擎错误。L1 按格子的统计沿用 `fl-conformance batch`，不把交互步和引擎回归重复计入格子。`engine-batch-report.json` 可查明细。
- 退出码 0 表示选定范围通过，1 表示有差异，2 表示工具、输入或引擎出错。只有宿主、全部矩阵和三层检查均满足[切换门槛](../../GOVERNANCE.md)才能替换 WebView。

### 重放指针与悬停能力

`conformance.mjs` 在提取参考时给 Chromium 提取器传入 `--record-pointers`。提取器设置视口与 DPR 后，在导航到用例前读取 `pointer`、`hover`、`any-pointer` 和 `any-hover`。只记录能重现这些媒体查询的能力组合，不保存设备标识。主语料与回归语料各自保存 `input/<组合编号>.pointers`，复用或分片合并参考时要一起保留。组合内不同页面、主语料与回归语料之间的能力必须一致。采集失败、记录矛盾或部分缺失时报错。

`--skip-extract` 复用完全没有记录的旧参考时发出警告，按原来的无设备环境执行。逐组合的记录写入 `engine-checks.json` 的 `scope.pointers`，其中 `null` 表示旧参考缺记录，`none` 表示实测无指针。这些记录不改动 `fl-tree/2` 和矩阵编号。

单页重放可给 `fl-engine` 传 `--pointers fine_hover`（鼠标）、`--pointers coarse,fine_hover`（触摸优先并有可悬停的精细指针）或 `--pointers none`。支持 `fine`、`fine_hover`、`coarse`、`coarse_hover`，以逗号分隔，第一项决定主指针。未指定时默认无设备，每条批处理命令重新设置。页面样式、主框架脚本同步布局和 `matchMedia` 共用本次设置，字体度量后端独立选择。子框架脚本仍没有独立视口的同步布局提供方。

### 分开保存不同平台的对照产物

在同一提交上复用已生成的参考时，给每轮指定独立目录。比如已经准备好两套参考和同版断字词典时，可依次执行

```sh
node crates/fl_engine/scripts/conformance.mjs --skip-extract --glyph-metrics freetype --reference conformance/out/ref-linux --output-dir conformance/out/run-linux --hyphen-data "$FL_HYPHEN_DATA"
node crates/fl_engine/scripts/conformance.mjs --skip-extract --glyph-metrics directwrite --reference conformance/out/ref-win --output-dir conformance/out/run-win --hyphen-data "$FL_HYPHEN_DATA"
```

两轮用的是同一个引擎二进制，字形前进宽度的后端却随参考平台而变（Linux 参考是 FreeType，Windows 参考是 DirectWrite，见 `src/glyph_metrics.rs`）。引擎默认后端固定为 `freetype`，与编译平台无关，同一输入在任何平台的构建上排版相同。复用参考（`--skip-extract`）时脚本无从得知参考来自哪个平台，必须用 `--glyph-metrics` 指明，上例应分别加 `--glyph-metrics freetype` 与 `--glyph-metrics directwrite`；本轮自行提取参考时按本机平台推断（Windows 为 `directwrite`）。单次渲染给 `fl-engine` 传 `--glyph-metrics`，或设环境变量 `FL_GLYPH_METRICS`。选错后端时拉丁等非整数前进的字体会出现亚像素级的假差异。

每个目录各有 `engine/`、`engine-regression/`、`engine-results.json`、`engine-checks.json`、`engine-summary.md` 和 `engine-batch-report.json`。
未指定 `--reference` 时也在该目录的 `reference/` 写入或读取参考。显式 `--results` 只覆盖格子结果路径。
不传 `--output-dir` 时产物放在 `--results` 的父目录。重跑会替换当前用例和变体的旧转储与差异，保留其他变体；被测输出与参考答案指向同一文件时直接报错。
平台标签由调用者按参考来源指定。脚本不会按运行 Node 的平台推断参考来源，也不会自动改动基线。

### Windows 字形与像素对照

默认绘制端是跨平台的 `tiny-skia`。在 Windows 上还可以显式选择 `windows-skia`。它按 `fl-display/2` 提供的字形编号与坐标绘制，使用同一份字体、变体轴、合成粗体和 DPR，不重新排版。两个绘制端都要用同一套 L2 标准。原始矩阵成绩与 [WPT 隔离复核](../../conformance/corpus/wpt/isolate_reftests.md) 分开报告，着重号的处理见[字号裁定](../../docs/wpt-emphasis-decision.md)。

```powershell
cargo build --locked --release -p fl_engine -p fl_conformance --features fl_engine/windows-skia
node crates/fl_engine/scripts/conformance.mjs --chrome "$env:CHROME" --full --painter windows-skia --jobs 3 --results conformance/out/windows/results.json
node crates/fl_engine/scripts/conformance.mjs --chrome "$env:CHROME" --full --painter tiny-skia --skip-extract --glyph-metrics directwrite --jobs 3 --results conformance/out/portable/results.json
```

Windows 上本轮提取的参考来自 Windows Chrome，脚本据此给引擎传 `--glyph-metrics directwrite`；第二条 `--skip-extract` 命令复用的同样是 Windows 参考，需加 `--glyph-metrics directwrite`（或设 `FL_GLYPH_METRICS=directwrite`）。`windows-skia` 额外依赖固定版本的 skia-safe。需要兼容的 Windows Rust 工具链与对应的预编译包，缺包时构建失败，不在本机编译整个 Skia。批量工具会启用所选 feature，单独调用可执行程序时需同时给 `--png-out` 和 `--painter windows-skia`。两个后端的结果分别写入各自的目录，切换时不能混用旧帧。词典宿主工具的 `--painter` 也会启用像素对照。真实词典仅供本机验证。

`windows-skia` 按 Windows Chrome 的字体后端分流（Blink `WebFontTypefaceFactory`）：CBDT/CBLC、COLRv1、sbix、CFF2、avar2 网页字体在 Chrome 里走 Skia 的 Fontations 后端，绘制端同样改走 `src/glyph_mask.rs` 的 skrifa 管线（Windows 参数：SkFont 默认 `kNormal` hinting，`SK_GAMMA_SRGB` 与对比度 1.0），位图字形按 Fontations 的 strike 选取（`src/bitmap_glyph.rs`）；其余字体（含 COLRv0 与可变字体）仍由 Skia 的 DirectWrite 后端绘制。直立竖排的原点修正在两条路径上用同一公式：CSS 字号下 `SkGlyph` 整数顶边替换布局的 `ceil(yMax)` 估计，差值按字形变换映射到视口。

位图字形（CBDT / sbix / EBDT）在两个绘制端都由 `src/bitmap_scale.rs` 缩放进字形图，逐位复现 Chrome 的 `generateBitmapImage`：画布矩阵按 `SkM44` / `SkMatrix` 的单精度运算顺序求值，`SkMipmapAccessor` 选最近 mip 层（mip 由 `SkMipmapHQDownSampler` 的 2 抽头盒式 / 1-2-1 整数滤波生成），PNG 源在缩放平移下走 `SkBitmapProcState` 的 32.32 定点坐标与 4 位双线性权重，90° 旋转走光栅管线 lowp `bilerp_clamp_8888`，A8 源走 highp 通用双线性（融合乘加用 `libm::fmaf`）。不调用 Skia 或 tiny-skia 的缩放，结果与平台和 SIMD 无关。

报告中的整页通过数与失败像素总数分别衡量通过门槛和剩余差异规模。WPT 两页不等时，用[双端采集工具](../../conformance/corpus/wpt/collect_evidence.md)检查两页各自的几何和浏览器自比。

### Windows 对照记录（2026-12-12）

Chrome for Testing 158.0.8127.88，七维两两覆盖矩阵 30 组。每组包括 11 页冒烟、43 页特性、11 页词典、3 个交互状态和 32 页引擎回归。主线新增的 MDX 字体样例也计入。L2 使用仓库既有字形边缘掩码。

| 绘制端 | L1 几何 | L2 整帧 | L3 原始 WPT | 独立复核 |
|---|---:|---:|---:|---:|
| Windows Skia | 3000/3000 | 3000/3000 | 958/990 | 986/990 |
| tiny-skia | 3000/3000 | 41/3000 | 958/990 | 986/990 |

核心矩阵的 L1 基线在 83 个格子中合计 549/549 次通过，同一页可能计入多个格子。原始 L3 仍有 32 组失败，涉及可用尺寸 14 组、字体分段 14 组和着重号 4 组。[隔离复核](../../conformance/corpus/wpt/isolate_reftests.md)固定浅色主题与普通行高，仍有 4 组[着重号差异](../../docs/wpt-emphasis-decision.md)。这两份报告各自保留分母。结果不能外推到 Linux、真实词典或 Flutter，仍须遵守宿主切换门槛。

### 单页重放

```sh
cargo run --release -p fl_engine -- conformance/corpus/dict/mdx/jquery-entry.html --scripts --step 2 --viewport 390x844 --dpr 3 --font-size 20 --line-height 1.5 --writing-mode vertical-rl --theme dark --ui-scale 1 --lang ja --out target/page.json --frame-out target/frame.json --png-out target/page.png
```

`--lang <bcp47>` 可为未写 `<html lang="...">` 的词典词条与卡片片段指定文档级默认语种回退（如 `ja`、`zh-Hans`），激活对应语种的 OpenType `locl`、约物挤压、断行与连字符词典，不覆盖文档显式 `lang` 属性；库 API 对应入口为 `fl_engine::render_html_with_lang`。

本地资源（子框架文档、`<link>` 样式表、`@import`、`@font-face` 字体）统一经 `src/local_resource.rs` 读取：规范化后必须位于资源根之下、是普通文件、不超过字节上限，UNC 与设备路径在访问文件系统之前就拒绝。库 API 的资源根是 `RenderOptions::resource_root`，缺省为顶层文档的基准目录（宿主按内容边界设置，例如 EPUB 书根）；命令行缺省取用例文件所在卷的根，可用 `--resource-root <目录>` 收紧。`@import` 环检测按规范路径（`a.css?1` 与 `a.css` 是同一文件），每个文档最多处理 256 条 `@import`，同一文件只读一次。

默认关闭脚本。`--scripts` 用于仓库离线词典语料，外链脚本仅从锁定资源读取。`--step-count` 读取加载完成后的交互步数，`--step N` 执行前 N 步。宿主的音频和查词动作不在测试工具中触发。脚本运行时见 [fl_script](../fl_script/README.md)。

### 兼容性

正常对照采用 `--matrix-injection layer`，基准层先登记，未分层的作者样式优先于注入样式。旧版 `style-element` 和 `none` 只用于复查原来的单页结果，不能与非默认方向、主题和缩放混用。严格 Rust 测试使用同一份矩阵，需提前提取参考答案并设置 `FL_HYPHEN_DATA`，然后运行 `cargo test --release -p fl_engine -- --ignored`。

### 自动断字（`hyphens: auto`）

Chromium 在 Windows / Linux 上按 `lang` 读取自带组件 `hyphen-data/hyph-<locale>.hyb`（Android minikin 格式，
源自 TeX hyph-utf8 的 Liang 断字模式），算法与 Blink 逐项对应，见 [src/hyphenation.rs](src/hyphenation.rs) 头注释。
引擎内置英、德、法、西、意、荷、葡的词典，逐字节取自 Chromium 158.0.8127.88 的同一批文件，来源、哈希与许可见
[data/hyphenation](data/hyphenation/README.md)；俄语词典是 LGPL-2.1，见 [data/hyphenation-ru](data/hyphenation-ru/README.md)，
只在启用 cargo feature `hyphenation-lgpl` 时编入，否则在运行时用 `--hyphen-data` 提供。
`--hyphen-data <目录>`（脚本默认取 `<chrome 目录>/hyphen-data`）里的词典同名覆盖内置词典。
`hyphenate-character`（含 `-webkit-` 别名）与 `hyphenate-limit-chars` 按 Blink 的 `HyphenString` 与 `Hyphenation::SetLimits` 实现，见
[src/hyphenate_style.rs](src/hyphenate_style.rs)。泰、老挝、缅甸、高棉文按 ICU4C `dictbe.cpp` 的四个词典引擎切分（`src/text/dictbe.rs`），词表与 Chromium 158 所带 ICU 一致：[泰文](data/thai/README.md)、[老挝文（ICU 69-1 精简版）](data/lao/README.md)、[缅文](data/burmese/README.md)、[高棉文（精简版与阈值补丁）](data/khmer/README.md)；每个行首从行首重切所在词典段（Blink `SetStartOffset`）。

参考端是否断字取决于环境：没有 `hyphen-data` 的 Chromium（或 macOS 上走系统断字的 Chrome / Safari）结果不同。
对照时引擎指向参考端那份 Chromium 的 `hyphen-data`（与内置词典逐字节相同，俄语也由该目录提供）。

## 断行与排版探针

- `scripts/line_break_probe.mjs`（断点层）：文本 × lang × `line-break` × `word-break` 矩阵，Chromium 在 `width: 0`
  下逐标量取行位置，与 `fl-engine line-breaks` 比对。`--set dev`（开发集，调规则只看它）、`--set holdout`
  （留出集，只在最终验证时跑）、`--set white-space`（`line-break: anywhere` × `white-space` 子矩阵）；
  `--baseline-engine <main 构建>` 统计相对 main 的断点退步，退步边界再做定宽复测，区分断点层退步与
  `width: 0` 才出现的排版层差异。
- `scripts/layout_probe.mjs`（排版层）：锁定字体的用例走 extract.mjs + L1 比对（泰文、U+3000 悬挂、正交流），
  没有锁定字体的文字（天城文、希伯来文、emoji）只比 `width: 0` 的行结构。

## 主线断行探针的基准版本与运行选项

- `scripts/line_break_probe.mjs`（断点层）：文本 × lang × `line-break` × `word-break` 矩阵，Chromium 在 `width: 0`
  下逐标量取行位置，与 `fl-engine line-breaks` 比对。`--set dev`（开发集，调规则只看它）、`--set holdout`
  （留出集，只在最终验证时跑）、`--set white-space`（`line-break: anywhere` × `white-space` 子矩阵）；
  `--baseline-engine <支持 line-breaks 的旧版引擎>` 统计相对基线的断点退步，退步边界再做定宽复测，区分断点层退步与
  `width: 0` 才出现的排版层差异。
- `scripts/layout_probe.mjs`（排版层）：锁定字体的用例走 extract.mjs + L1 比对（泰文、U+3000 悬挂、正交流），
  另用 `width: 0` 比较泰文及缺锁定字体的文字（天城文、希伯来文、emoji）的行结构。输出中的
  `8+1` 表示 UTF-16 偏移 8 处的字素簇从第二个矩形起换行。

在仓库根目录运行（先下载锁定字体）：

```sh
cargo build --release -p fl_engine -p fl_conformance
node crates/fl_engine/scripts/line_break_probe.mjs --chrome "$CHROME" --set dev --verbose
node crates/fl_engine/scripts/line_break_probe.mjs --chrome "$CHROME" --set white-space
node crates/fl_engine/scripts/layout_probe.mjs --chrome "$CHROME"
```

新增 `--zero-width` 选项可同时报告全段候选与零宽行首复查。若提供浏览器路径，还对全段差异逐个做定宽复查。全段候选按原样保留，零宽换行时需要再次应用行首规则。

断点探针未给基线时只汇报匹配数。有基线时，开发集和留出集分别传入同一份旧版引擎；
如需比对没有 `line-breaks` 命令的旧版，可在旧版的独立副本中仅移植 TSV 读取与输出代码，
调用其三参数 `line_break_opportunities`，忽略语言列；旧版不支持的 `anywhere` 按其默认值 `auto` 处理。
也可用 `--baseline` 读取对应集合的旧版输出。先冻结规则，再运行一次 `--set holdout`。

## 定位与溢出

按 Blink（Chromium 分支 8127）的机制实现，入口在 `src/position_layout.rs`、`src/overflow_layout.rs` 与 `src/overflow_style.rs`。

- 包含块：非 static 定位与 `will-change: position` 为绝对定位后代建立包含块；`transform`、独立变换属性、`perspective`、`transform-style: preserve-3d`、`filter`（根元素除外）、`backdrop-filter`、layout / paint 包含（含 `content-visibility` 非 visible）与 `will-change: transform / contain` 同时为固定定位后代建立包含块（`ComputeIsFixedContainer`）。`container-type` 只带来 style 与尺寸包含，不建立包含块。包含块为内边距盒扣除滚动条与 `scrollbar-gutter`。块、弹性、网格与表格容器都把滚动条占位放在边框与内边距之间（`BorderScrollbarPadding`）；表格按 `StyleAdjuster::AdjustOverflow` 只保留 `overflow: hidden`，其余值计算为 visible，两轴冲突时都取 visible。
- `position: sticky`：按快照的初始滚动位置（0）求偏移（`StickyPositionScrollingConstraints::ComputeOffset`），约束矩形为最近滚动容器的内容盒或视口，粘性容器为包含块内容盒按自身外边距内缩。
- 滚动条：参考端以 `--hide-scrollbars` 启动，真实滚动条不占位；`scrollbar-gutter: stable` 仍按 Linux 经典 Aura 主题预留 15px（`scrollbar-width: thin` 为 10px，`none` 为 0），覆盖式主题不预留。`LayoutConfig::scrollbar_theme` 可切换为经典（`scroll` 恒定占位、`auto` 溢出时重排占位）或覆盖式。
- `overflow-clip-margin` 只在两轴均为 `clip` 或 paint 包含且不是滚动容器时外扩裁剪矩形。
- `text-overflow`：省略号或作者字符串（`TextOverflowString` 为 stable），按 `LineTruncator::TruncateLine` 隐藏越界内容，行首单元至少保留一个字符；只改绘制，不改几何转储。文字以 HarfBuzz 簇为单位截断（`ShapeResult::OffsetToFit` 不拆字形）：连字跨越截断位置时整体舍弃，基字与组合附标同进同退。横排与竖排（`vertical-rl` / `vertical-lr`，行内轴为 y）共用同一机制，竖排省略号按 UAX #50 直立或侧转。
- `-webkit-line-clamp`：仅 `display: -webkit-box` + `-webkit-box-orient: vertical` 时生效并转为 `flow-root`；行数跨非独立格式化上下文的后代块累计，截断行之后仍有内容才放省略号并把截断链上各块的自动块尺寸截到截断位置（竖排为宽度：rl 保持右侧块起点，lr 保持左侧）。`CSSLineClamp` 在 158 稳定版未启用，不带前缀的 `line-clamp` 被忽略。不带截断的 `-webkit-box` 映射为旧式弹性盒（`-webkit-box-orient / direction / pack / align / flex`）。
- `contain` / `content-visibility`：尺寸包含以 `contain-intrinsic-*` 为内在尺寸；`hidden` 与首帧不相关的 `auto` 跳过内容（几何仍按强制布局给出，但不绘制）。`auto` 按 `DisplayLockDocumentState`：先全部锁定排版，交叉观察器把目标矩形按视口尺寸 150% 外扩后与视口求交（相邻也算），每个元素的首次通知同步生效，相交的解锁并重排；新排进来的嵌套元素同样在下一次排版后收到首次通知，直到不再有元素解锁。已通知元素的后续变化属于下一帧，不在快照内。

## 验证限制

- 静态页面在加载锁定字体表前预热页面使用的字体，避免纵中横回退布局漂移（#41）。脚本和嵌入文档不做预热。可用 `conformance/reference/extract.stress.mjs` 在独立目录比较 L1 与图片。
- 矩阵入口 `conformance/reference/batch.mjs` 默认串行提取，CI 采集参考时显式指定单并发；单独调用 `extract.mjs` 的默认并发度不变。
- 字素簇在 ICU4X 切分后按 Unicode 17.0 GB9c 合并连写，高棉 coeng、缅文 virama 等与后一辅音同簇。高棉文在 normal / keep-all / anywhere 下仍有词典切词差异，泰文个别词界与 Chromium（ICU4C 词典）不同，见 `scripts/layout_probe.mjs`。
- 文字与盒布局覆盖部分 CSS；多栏支持固定高度的横排等宽列，顺序填充时依据实际行高、孤行、寡行和避免断开规则分片。浮动是平行流：可拆分的浮动在内部断开续到下一栏；不可拆分的浮动放不下时在排版期就断在它之前、移到下一栏栏顶，原栏里它旁边的行按全宽排版（`src/floats.rs` 的 `place_float_in_flow`、`src/column_layout.rs`）。默认栏平衡、竖向分栏和逐页导出仍有缺口。
- 浮动按 Blink `ExclusionSpace` 实现（`src/floats.rs`）：一个块格式化上下文共享一个排除区，浮动伸出父块后仍影响后续兄弟；行盒逐行求可用区间（含 `shape-outside` 的 circle / ellipse / inset / `rect()` / `xywh()` / polygon / `path()` / 盒关键字 / 图片与线性渐变的 alpha 阈值和 `shape-margin`，见 `src/shapes.rs`），`clear` 计算清除间隙，新格式化上下文逐机会避让。行内内容中间的浮动按 Blink 的 unpositioned float 处理：不拆开行内内容，放得下就放在当前行、否则放在下一行的顶边（`break_lines_around_floats`）。竖排书写模式的浮动用逻辑坐标登记在独立的排除区里，处理块级浮动、行内浮动、`clear` 与逐列可用高度（`src/vertical_floats.rs`）；竖排的 `shape-outside` 与新格式化上下文避让尚未实现。
- 伪元素按 Blink 对齐：`::first-letter` 取字范围同 `FirstLetterPseudoElement::FirstLetterLength`，属性按 css_properties.json5 的 `valid_for_first_letter` 过滤，`float` 首字与 `initial-letter`（initial_letter_utils.cc 的字号、块向偏移与首行下移）登记进所在块格式化上下文的排除区（与浮动共用 `ExclusionSpace`），逐行让开；`::first-line` 只作用于首个格式化行，首行以首行样式断行，行内后代与 `::before`/`::after` 以首行为父重新级联，背景按行盒宽度、首行字体高度绘制；`::marker` 按 `valid_for_marker` 过滤并带 UA `marker.css` 的 `text-transform: none` 与等宽数字；`::placeholder` 带按 Chrome for Testing 158 计算样式实测写成的 UA 规则（灰色、书写方向跟随控件，单行输入框里不折行并裁剪溢出），只在控件有盒且值为空时显示；`::selection` 规则被接受但静态渲染没有选区。尚未覆盖：竖排与固有尺寸计算中的首行样式、`::first-line` 背景只在首行属于容器自身时绘制。
- 动画（`src/animation/`）只在参考端的静止状态上对齐：`@keyframes`、`animation-*`、脚本触发的过渡与 `element.animate()` 按 `finish()` 之后的终态取值（含 `fill-mode`），无限动画取虚拟时钟结算结束那一刻（无脚本时为 0），中间帧不渲染。脚本侧状态经快照里的 `<meta name="fushi-layout-animations-<后缀>">` 带入（后缀为 fl_script 的进程级随机值，静态页写不出），见 [interaction-steps.md](../../docs/interaction-steps.md#脚本时间模型)。插值结果作为声明插回级联：变换列表回落到矩阵插值时输出 `matrix()`，与作者写的 `matrix()` 走同一条解析与绘制路径。格子 `dict-mdx/animations`。
- 字体栅格化、复杂 SVG 以及混合模式、遮罩的实际效果等仍需分别核验。L1 通过不能替代 L2 与 L3。
- 弹性布局（`flex_layout.rs`，按 Blink `FlexLayoutAlgorithm`）覆盖多行与 `wrap-reverse`、`align-content`、`order`、first / last baseline、主 / 交叉轴 `margin: auto`、自动最小尺寸、`flex-basis: auto / content / 百分比`、`column wrap`、`*-reverse`、百分比 `gap`、脱流子盒的静态位置、嵌套容器的内在宽度与竖排书写模式。竖排容器的基线对齐按 Blink `DetermineBaselineWritingMode` 区分平行（row，读项目 central 基线）与非平行（column，按 horizontal-tb 读取或合成）上下文，竖排盒的 central 基线由 `vertical_baseline.rs` 查询；竖排 row 容器的内在尺寸同样采用「确定基准且不能伸缩时取假设主尺寸」。多行容器的内在尺寸不按约束宽度预先分行（Blink 只在 test 状态的 `max-content-sizing: shrink-to-fit` 下这样做）。
- 表格布局（`table_*.rs`，按 Blink LayoutNG `TableLayoutAlgorithm`）：列宽按 `table_layout_utils.cc` 以 LayoutUnit 与 float 百分比复现（自动 / 固定布局、跨列、可合并列）；行高按 `DistributeExcessBlockSizeToRows` 与 `DistributeTableBlockSizeToSections` 分配；`<col>` / `<colgroup>` 导出 Chrome 合成的矩形；竖排表格按 central 基线做 `vertical-align: baseline`。行、行组、列的 `visibility: collapse` 见 `table_collapse.rs`；`width: max-content` 的表格不用列百分比推算宽度。
- 文档模式（`document_mode.rs`）：html5ever 按 HTML DOCTYPE 规则判定 quirks / limited-quirks / no-quirks。完整 quirks 模式下追加 Blink `quirks.css` 的 UA 规则（`quirks_sheet.rs`：表格重置字号等继承属性、孤立 `li` 标记在内、`form` 下外边距等），并启用表格的 quirk：带 `nowrap` 属性的单元格最小宽度不小于指定宽度、单元格指定高度按 border-box、没有行组的空表格忽略指定高度。`visibility: hidden / collapse` 的盒不绘制自身（`visibility_paint.rs`）。
- 字体栅格化、复杂 SVG 和完整层叠上下文等仍需分别核验。L1 通过不能替代 L2 与 L3。
- 表单控件（[src/forms.rs](src/forms.rs)、[src/form_layout.rs](src/form_layout.rs)）按 Chromium Linux 的 html.css / linux.css、`LayoutTheme` 与 `NativeThemeBase` 实现 input（文本类、password、checkbox、radio、range、button / submit / reset、hidden）、单选下拉 select、textarea、progress 与 meter 的默认尺寸、基线和原生外观，`appearance: none` 与作者背景 / 边框退回普通盒绘制。勾选、禁用与取值只读 DOM 属性，脚本交互（[web_shim.js](../fl_script/src/web_shim.js) 的激活行为与控件取值）把状态写回属性。控件的 UA 字族（Arial / monospace）不在锁定字体里，语料须显式指定 `font-family`。
  - 列表框 select（[src/forms_listbox.rs](src/forms_listbox.rs)）：`size × 选项行高` 的块向尺寸（参考端隐藏滚动条，不留滚动条槽）、选项只显示 `DisplayLabel`、optgroup 标签与 20px 缩进、未聚焦选中项与禁用配色。
  - date / time / datetime-local / month / week（[src/forms_temporal.rs](src/forms_temporal.rs)）：`DateTimeEditElement` 的影子字段、按字段最大宽度定宽、日历 / 时钟图标；只内置 en 区域格式。
  - color / file / number（[src/forms_widgets.rs](src/forms_widgets.rs)）：色块、上传按钮与「No file chosen」、number 的装饰宽度与上下调节按钮（仅自动聚焦时可见）；`appearance: none` 的 meter 渐变。文件选择等平台对话框不建模。
  - 块容器里 `display: block` 的控件按 fit-content 取宽（`ShouldBlockContainerChildStretchAutoInlineSize`）；块向滚动容器的行内块基线合成到外边距盒底（`ForceInlineBaselineSynthesis`）；不确定 progress 画虚拟时钟 0 时刻的帧。
  - fieldset / legend（[src/fieldset_layout.rs](src/fieldset_layout.rs)）：按 `FieldsetLayoutAlgorithm` 把渲染的 legend 排进块起始边框（fit-content 宽、比边框矮时居中、auto 外边距或 text-align 对齐），其余内容作为独立格式化上下文从边框与 legend 的较大者之下开始。绘制按 `FieldsetPainter`：背景、阴影与边框画在块起始侧内收（legend 比边框高时边框线穿过 legend 中线）的盒上，边框在 legend 处挖掉（clip-out）；弹性 / 网格与竖排 fieldset 走通用路径。
  - 焦点 / 悬停态与 `accent-color` 尚未建模。

## 实现来源

- [#59](https://github.com/hajisensai/fushi-layout/issues/59) 的断行和正交排版整合自 W1ght 的 [5b0afcb](https://github.com/W1ght/fushi-layout/commit/5b0afcb)，随后补充词典前瞻、混合文字、跨行簇和排版探针。
- [#60](https://github.com/hajisensai/fushi-layout/issues/60) 的层叠、字体容器、弹窗布局整合自 W1ght 的 [ac49fe8](https://github.com/W1ght/fushi-layout/commit/ac49fe8)，矩阵实现共用本仓库配置。
- 词典脚本和阅读器工具分别见 [脚本说明](../fl_script/README.md) 和 [阅读器宿主](../../conformance/hosts/reader/README.md)。脚本引擎以主线正式合入版本为基础。其余早期分支基于主仓库变更许可证前的版本。合并或发布前应单独核对贡献授权，不能直接从主仓库的许可证推断。

## 本机 CSS 与脚本诊断

`fl-engine page.html --out target/tree.json --unsupported-out target/css.local.json` 在主渲染期间统计作者规则。按匹配到的不同属性和值组合去重，未知属性进入 `unknown_properties`，现有支持性探针未接受的值按属性汇总到 `unsupported_values`。未知 at 规则按解析次数记录到 `unknown_at_rules`。仅作缺口线索，未匹配选择器、未执行的分支及变量求值后的合法性无法由此证明。原始键名可能来自私有页面，报告限本机使用。
启用 `--scripts` 时仍只接受仓库内受信的词典语料。加载时归并主页面和子框架的脚本报告。`dom_apis` 是按固定 API 名归类的顶层未捕获调用失败，`dom_calls` 是其总次数，没有拿到脚本报告时为 null。`script_errors` 记录协调器取到的错误条数，含无法分类的错误，受会话错误配额约束。脚本失败依然返回非零，渲染闭包失败时尽量写出 `render_succeeded: false` 的部分诊断。命令参数、路径或文件读取失败可能不产生报告，检查退出状态并避免复用旧文件。覆盖限制与本机脱敏统计见 [DOM 缺口](../../docs/dom-gaps.md)。

与 Windows Chromium 对照时显式传 `--glyph-metrics directwrite`。默认 FreeType 用于 Linux 参考。诊断不改变布局判定和差异容差。
