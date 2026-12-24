# 验证与对照标准

> **2026-12-19 规范优先级更新**：本项目的目标是参照各语种 W3C 排版规范（[JLREQ](https://www.w3.org/TR/jlreq/)、CLREQ、KLREQ、ALREQ 等）做出**优于 WebView 的出版级显示效果**（详见 [docs/typography-specs.md](typography-specs.md) 与 [GOVERNANCE.md](../GOVERNANCE.md)）。
> - **文字排版与字形度量**：引擎默认使用精确度量后端 `GlyphMetricsBackend::Exact`（`exact`），优先通过 **V1 规范不变量、V2 排版美学量化超越指标、V3 自绘 Reftest 与 V4 八路跨平台确定性** 验证；旧版为迁就浏览器未实现规范或定点截断而设的文字级 `1/64 px` 浏览器复刻要求已归档。
> - **容器盒模型与历史浏览器对照工具**：下文记载的 L1 / L2 / L3 工具链与归档度量后端（`freetype` / `directwrite`）继续保留，用于通用 CSS 容器盒布局（Flex / Grid / Table / Cascade）兼容性回归诊断及与浏览器并排对比分析。

## 引擎复现

[对照脚本](../crates/fl_engine/README.md) 从 matrix.toml 读取真实组合，并执行引擎 L1、独立 CPU L2 与自绘 WPT L3。CI 将实际 L1 格子与已有 ratchet 比较。差异报告列出每项失败，任何输入或工具错误必须单独报错。CPU L2 用于发现绘制错误，不能代替切换门槛中的最终 Flutter 画面。

## 三层标准

| 层 | 比什么 | 通过条件 | 为什么能严格 |
|---|---|---|---|
| **L1 布局几何** | 每个元素的 border box；每个文本节点里每个扩展字素簇（UAX #29）的矩形 | 四个分量与参考端相差都 ≤ 1/64 CSS px（Chromium `LayoutUnit` 精度） | 两端用同一批锁定字体、同源整形算法（HarfBuzz 系），字形前进宽度本应完全一致 |
| **L2 像素** | Fushi 里 Flutter（Impeller）最终画面 vs 参考端截图 | 非字形边缘像素零差异；只放宽字形边缘的抗锯齿 | Skia 与 Impeller 光栅化不同，逐像素全等做不到也没意义；但颜色、背景、装饰线、遮挡错误都在非边缘区 |
| **L3 规范自测** | W3C WPT reftest（测试页与参考页都由我们自己渲染） | 像素完全相等 | 同一个引擎画两遍，没有光栅化差异 |

不和浏览器做「整张截图逐像素全等」：那条标准永远是红的，也说明不了任何问题。

## 四层交付判据与几何诊断（D3、D4）

生产验收以各语种排版规范为准。V1 规范不变量、V2 量化指标、V3 容器布局与关键自绘回归、V4 跨平台确定性均为合并依据。以下 Q1/Q2 与浏览器像素差异仅供历史诊断，真机交付另按治理规则验收。

`fl-conformance diff <参考.json> <被测.json> --quality` 只输出布尔值 `q1_geometry` 和 `q2`，退出码仍依据严格 L1（0 通过、1 差异、2 工具错误）。默认 diff 的标准输出保留差异数组。batch 新增 `q1_geometry_runs` 和 `q2_passed_runs`，不随自定义容差改变。输入缺失两项均不计通过。

Q1 几何候选要求节点、字素偏移、矩形数量一致且每个分量差不超过 1 CSS px。`fl-tree/2` 未记录实际行号和栏号，候选仍须结合断点证据才可验收。Q2 固定使用 1/64 CSS px。`ratchet.json` 只升不降口径不变。

## L1 转储格式

格式定义在 `crates/fl_tree`（`fl-tree/2`），参考端和被测端都输出它：

- 元素路径 `path`：从 `<html>` 起每层取「在父元素的元素子节点里的下标」，用 `/` 连接，根为空串；
- 元素 `rect` 是 border box 的并集框（`getBoundingClientRect()`）；被分段的元素（跨行的行内盒、跨栏 / 跨页的块）另记 `fragments`：`getClientRects()` 的逐段 border box，按片段顺序（行序、栏序 / 页序）。只有两段及以上才输出，一段或零段（`display: none` / `contents`）省略，此时 `rect` 就是唯一一段；
- 文本按 DOM 文本节点记录（`node_index` 是在父元素全部子节点里的下标），每个字素簇记 UTF-16 偏移和 `getClientRects()` 等价的矩形列表；
- `head` / `script` / `style` / `title` / `template` / `noscript` 内的文本不导出；
- 带脚本的用例：两端都执行脚本，导出的是 `load` 之后的布局（交互步骤见 [dictionaries.md](dictionaries.md#脚本)）。

比对：`cargo run -p fl_conformance -- diff <参考.json> <被测.json>`，输出全部不一致（JSON），退出码 0 = 通过。

逐段比对（`fl-tree/2`）：段数按「省略记一段」计。段数不同单独报 `fragment_count`（断点落在别的行 / 栏，逐段位置已无意义，不再逐段报）；段数相同且不少于两段时，逐段按同一容差比较，第 `index` 段不一致报 `fragment_rect`。并集框照旧报 `box_rect`，两类可以同时出现。

### fl-tree/2 迁移

`fl-tree/2`（Issue #43）只在 `BoxNode` 上加了可选字段 `fragments`，其余字段、路径与文本规则与 `fl-tree/1` 相同。

- **版本门禁不变**：`LayoutDump::from_json` 只接受 `fl-tree/2`。旧的 `fl-tree/1` 转储（本机缓存的参考答案、宿主快照的 `live/*.json`、本地词典回报的中间结果）一律用当前提取器 / 引擎重新生成，不做兼容读取：旧转储缺 `fragments`，按「省略记一段」读进来会把真实分段的元素误判成 `fragment_count`。
- **参考端**：`conformance/reference/common.mjs` 的 `EXTRACT_JS`（`extract.mjs`、`extract_webkit.mjs`、`hosts/fushi`、`hosts/reader` 共用）对每个元素取 `getClientRects()`，两段及以上写入 `fragments`。
- **被测端**：引擎排版时本就按段记录跨行的行内盒与跨栏的块（按段画背景和边框用的同一份数据，`column_layout::Tracks::fragments`），导出模块 `crates/fl_engine/src/export.rs` 原样转成 `fragments`，不另算。
- **比对工具**：`fl_conformance diff` 新增 `fragment_count` / `fragment_rect` 两类差异；`max_rect_delta` 与本地词典回报的脱敏摘要都计入 `fragment_rect` 的偏差。宿主对照的保真比对（`hosts/fushi/classify.mjs`）按同一规则逐段比，并把两类都归到「位置」原因。
- **自己写转储的工具**：`BoxNode` 字面量要补 `fragments: vec![]`；判断段数请用 `BoxNode::fragment_rects()`，不要直接看 `fragments.len()`。

不在 `fl-tree/2` 里的：文档级的栏盒 / 页盒（`fragmentainers`）。浏览器没有任何 DOM API 返回栏盒或页盒的几何，参考端只能按 `column-count` / `column-gap` 等计算值自己推算，那是在提取器里重做一遍排版，而不是测量；栏的位置已经由跨栏元素的逐段矩形和其中字素簇的矩形钉住。等引擎原生分页（CSS Paged Media）有了可测量的参考来源再单独升版本。

## L2 像素比对

实现：`crates/fl_conformance/src/pixel.rs`；命令 `cargo run -p fl_conformance -- pixel-diff <参考.png> <被测.png> --layout <参考.json> [--diff-out <差异.png>] [--mask-out <掩码.png>]`，退出码 0 = 通过。

判据（已于 2026-12-11 由 W1ght 裁定）：

1. **字形边缘掩码**：把 L1 转储里全部字素簇矩形按 `device_pixel_ratio` 换算为物理像素，向外扩展 `L2_AA_RADIUS` 作为候选区；候选区内参考图在该像素 `L2_AA_RADIUS` 邻域里出现两种以上颜色的，记为边缘。候选区外、邻域只有一种颜色的像素（空白、平色背景、粗笔画纯色内部）都不在掩码内。
2. **掩码外**：逐像素零差异。
3. **掩码内**：只放行「抗锯齿能解释」的差异——存在参考图邻域里的两种颜色 `c0`、`c1`，使参考像素与被测像素都落在 `c0 → c1` 混合线段上（逐通道残差 ≤ `L2_BLEND_QUANT_TOLERANCE`），且两者覆盖率之差 ≤ `L2_MAX_COVERAGE_DELTA`。颜色错误、缺字、缺装饰线即使整条落在掩码里也判失败；三色以上交界的像素只能完全相等。
4. 两张截图都必须与转储是同一用例、同一矩阵组合，否则直接报错（防止掩码静默错位）。

容差只有 `pixel.rs` 里的三个常量，是唯一来源，命令行不提供覆盖入口：

| 常量 | 值 | 含义 |
|---|---|---|
| `L2_AA_RADIUS` | `1`（物理像素，切比雪夫距离） | 抗锯齿邻域半径；参考图 3×3 邻域只有一种颜色的像素不可能是过渡带 |
| `L2_MAX_COVERAGE_DELTA` | `0.5` | 同一像素两端覆盖率之差上限；超过意味着墨迹移动或缺失半个像素以上 |
| `L2_BLEND_QUANT_TOLERANCE` | `2.0`（0–255 级，每通道） | 两端各自把混合色舍入到 8 位，每端最多 ±1 级 |

修改任一常量或判据都是容差变更，按 [GOVERNANCE.md](../GOVERNANCE.md) 走。L3 用 `--exact`，要求全部像素完全相等。

## 引擎自测与参考端自测

引擎在每个选定的矩阵组合上绘制 WPT 清单的全部测试页与参考页，直接比较每个像素。参考端的已知失败登记不改变引擎判定。

排查时需分别检查两页与浏览器的 L1，以及浏览器自行绘制的两页是否相同。Windows Chrome 158 本地观察到下列冲突。原始矩阵与隔离复核分别计分，保留全部失败项。

- [available-size-001](../conformance/corpus/wpt/css-writing-modes/available-size-001.html) 的参考页使用固定白色边框。深色与纸色背景下，白色边框和透出的画布颜色不同。
- [font-face-unicode-range-2](../conformance/corpus/wpt/css-fonts/font-face-unicode-range-2.html) 的测试页限制字体范围，参考页用独立 span 切换字体。原改编下两页在 Chrome 158 中本就不等价：矩阵注入数值行高时，参考页 span 作为独立行内盒按自身字体度量与半行距参与行盒，测试页的 & 只是字体回退；即使行高为 normal，参考页 span 的宽度取整到 LayoutUnit，测试页同一文本串内不取整，& 之后的字形有亚像素错位。改编让两页的 div 固定 `line-height: normal`（上游的运行条件），并把测试页的 & 包进不设样式的 span（字体仍只由 unicode-range 选择），CfT 158 下全部 30 个矩阵组合两页像素全等，不登记已知失败。
- [着重号字号裁定（2026-12-12）](wpt-emphasis-decision.md)保留 Chromium 逐页一致的字号处理，记录四项原始失败。另见 [WPT 隔离复核](../conformance/corpus/wpt/isolate_reftests.md)。

## 参考端

`conformance/reference/extract.mjs`：只用 Node 内置模块，经 `--remote-debugging-pipe` 直连 Chrome DevTools Protocol 驱动无头 Chromium（Chrome / Edge），输出 L1 JSON 和 L2 PNG。不用 WebSocket：Node 内置 WebSocket 对压缩消息解压后单条硬限 4 MiB，大页面的 `DOM.getDocument` 与提取结果会断连；管道没有这个上限。用例并发提取，每个用例页面用 `createPageTarget` 单独开窗口：同一窗口里的后台标签页 `visibilityState` 为 hidden，不跑 `requestAnimationFrame`，等两帧的稳定等待会挂到超时。宿主工具复用其导出的 `launch`（返回 `{ proc, transport, profile }`）、`Cdp.connect(transport)` 与 `evaluateString(cdp, sid, expr, { contextId, chunkChars, awaitPromise })`。参考端共用的部分（命令行矩阵参数、用例收集与 case_id、fl-tree 提取脚本、输出写出）在 `common.mjs`，矩阵注入在 `matrix_inject.mjs`，各参考端只实现自己的浏览器驱动。脚本用例可声明交互步骤，参考端逐步执行、每步后导出一次，见 [interaction-steps.md](interaction-steps.md)。页面脚本跑在与引擎同语义的虚拟时钟上（`script_clock.mjs`，新文档创建时注入），load 后与每步后按同一规则结算定时器 / `requestAnimationFrame`，CSS 过渡与动画按 `finish()` 之后的静止状态取样（引擎同语义），取样点与真实时间无关，见 [interaction-steps.md](interaction-steps.md#脚本时间模型)。

**锁定字体加载**：静态页面请求仓库的字体表时，先预热其直接引用的锁定字体文件。这个过程不向 DOM 或 document.fonts 注册新内容，作者样式表仍按原路径加载。包含脚本、iframe 或 object 的文档跳过预热。可用 conformance/reference/extract.stress.mjs 对比串行与并发的几何和截图。

**静态图像的取样时刻**

静态参考提取器和并发复测器共用 `launchReference`，用 Blink 的 [imageAnimationPolicy](https://github.com/chromium/chromium/blob/main/third_party/blink/renderer/core/frame/settings.json5) 指定 [NoAnimation](https://github.com/chromium/chromium/blob/main/third_party/blink/public/mojom/webpreferences/web_preferences.mojom)。这让多帧图片停在首帧，与引擎静态解码的取样时刻一致。普通宿主启动、交互与计时保留原有浏览器设置。CSS、Web Animations 与脚本照常执行各自的时间模型。

`images-webp.html` 有两处动画图像，每帧持续 100ms。原先在 360px、DPR 2 的同一页面连续抓帧，失败像素数在 0 和 1,406 之间切换。等待字体、脚本与布局稳定并不能确定图片的解码时钟。用 `CHROME="$CHROME" node --test conformance/reference/extract.browser.test.mjs` 核验。测试从原有语料取动画图像，用独立的 Canvas 静帧作对照，跨多个播放周期逐次比较截图字节。

用下列命令在 360px 条件下比较 4 路并发与串行的 L1 和 PNG。动画样本只含图片，字体延迟由后面的日文和韩文压力测试覆盖。指定回归目录时必须提供其中的用例，输出仍在独立临时目录内。

```sh
root=crates/fl_engine/tests/corpus
node conformance/reference/extract.stress.mjs --case-root "$root" --rounds 12 --concurrency 4 \
  --viewport 360x640 --dpr 2 --font-size 16 --line-height normal --font-delay-ms 0 "$root/images-webp.html"
```

**并发提取与串行逐字节一致（#41）**：参考答案取设备模拟（`Emulation.setDeviceMetricsOverride`）下 Chrome 的渲染结果。模拟对导航后的新文档是异步补发的；若它晚于用例文档的首次布局落地，设备像素比变化即页面缩放变化，全部元素重算样式，Chromium 在首次布局之后的样式重算里会丢掉纵中横在行内的居中偏移（`smoke/japanese/vertical.html` 在 dpr3 下曾见 3.5px 偏移）。所以 `extractCase` 在 about:blank 上先设好模拟，用 `waitEmulatedMetrics` 逐帧等到设备像素比与视口都等于矩阵取值再导航，不符直接判失败。不用 `--force-device-scale-factor` 固定原生设备像素比：实测 Linux CfT 158 在原生 DSF 2 下的字形前进量与行高和模拟 DSF 2 不同，换用它等于换了参考设置（原生 DSF 的保真度另行立项）。截图前 `repaintWholeView` 让整个视图重新光栅化，L2 只取决于最终 DOM，与此前渲染过哪些中间帧无关。另外每个页面开焦点模拟（`Emulation.setFocusEmulationEnabled`），别的用例开关窗口不再改变本页的激活 / 焦点状态。所以 `extract.mjs` 及其上层（`batch.mjs`、`crates/fl_engine/scripts/conformance.mjs`、CI 的基线提取）可以放心用 `--concurrency N` 并发提取，结果与 `--concurrency 1` 逐字节一致；改动参考端的浏览器驱动后，用 `extract.stress.mjs --rounds 8 --concurrency 4` 复核。网页字体到达引起的重排不会丢掉这个偏移，字体预热不是 #41 的修复，只是让首次布局尽量直接用锁定字体。

**确定性保护**：页面里任何文字用到非 `@font-face` 锁定字体（`CSS.getPlatformFontsForNode` 报 `isCustomFont=false`），或字体加载失败，该用例直接判失败，不产出参考答案。行盒的支柱（strut）与行内盒度量取自元素的**主字体**（`font-family` 的第一个族），与行里实际画了哪些字形无关：没有文字的行（只有行内块、图片）或主族是系统字体、字形却落到锁定后备族的行，行高都取决于平台的系统字体（例如 Windows 的 Times New Roman 16px 正常行高 18px），所以凡是含行内级内容的元素，其主族也必须是已加载的锁定族（`common.mjs` 的 `PRIMARY_FONT_ERRORS_JS`，两个参考端共用）。

**参考答案以 CI 为准**：`reference` 及其前置 job（`reference-tests`、`reference-extract`、`engine-extract`、`engine-build`，各占一台 runner 并行，由必需检查 `reference` 汇总判定）在 `ubuntu-latest` 上用锁定的 Linux x64 Chrome for Testing（`--headless=new`）生成参考答案。[安装动作](../.github/actions/chrome-for-testing/action.yml)记录版本与下载包的 SHA-256，各 job 共用；校验通过后打印实际版本。每台 runner 上的参考提取仍是单浏览器串行（`--concurrency 1`），不与编译或其它提取同时进行；引擎对照的参考帧按核心组合分片提取（`conformance.mjs --extract-only --shard i/n`），在 `reference` 里用 `--skip-extract --glyph-metrics freetype` 对全部组合比对。

Chromium 的字体后端随平台而变（Linux FreeType / Windows DirectWrite / macOS CoreText），同一锁定字体的字形前进宽度在 LayoutUnit（1/64 px）精度上不一致：例如 1000 upem 字体在 Linux 上经 FreeType 16.16 定点缩放，Ahem 20px 的 `1ch` 是 19.984375px、Noto Sans JP 16px 的全角宽在盒尺寸上取整为 16.015625px，而 Windows 上都是整数。所以本地 Windows / macOS 跑出的 L1 / L3 结果只作参考，与 CI 不一致时以 CI 为准；要在本地复现 CI，请在 Linux 上使用工作流锁定的同一 Chrome for Testing 版本。

引擎提供三种跨平台确定性的字形度量后端（`crates/fl_engine/src/glyph_metrics.rs`）：

- **`exact`（默认，`GlyphMetricsBackend::DEFAULT`）**：规范精确度量后端。字形前进宽度、字距及派生字号按字体 `units_per_em` 在 IEEE 754 双精度下精确线性缩放，不经 Blink `1/100 px` 字号缓存截断或平台字体库定点截断，用于所有宿主生产环境与多语种规范排版测试；
- **`freetype`（归档对照后端）**：按 Skia 无微调时的 FreeType 线性度量链计算标称前进——`FT_Set_Char_Size` 的 26.6 字号向零截断、`x_scale = FT_DivFix(字号, upem)`、`linearHoriAdvance = FT_MulDiv(设计前进, x_scale, 64)`，仅供与 Linux / Android Chrome 历史参考转储做盒模型对比；
- **`directwrite`（归档对照后端）**：按单精度线性缩放并截断至 16.16 定点，仅供与 Windows / macOS 历史参考转储做盒模型对比。

后端与引擎的编译平台完全解耦：默认固定为 `exact`，跨八路平台产出逐字节相同的结果。运行历史浏览器参考对照工具时，可通过 `fl-engine --glyph-metrics directwrite|freetype` 或环境变量 `FL_GLYPH_METRICS` 显式切换：对照工具（`crates/fl_engine/scripts/conformance.mjs`、`conformance/hosts/**`、`fl-conformance fuzz run` / `local-dict`）在对比本机 Chrome 提取的参考答案时仍按参考端平台显式传入 `freetype` 或 `directwrite`，`--ref-cmd` 自定义参考端时必须显式设置 `FL_GLYPH_METRICS`。

### 输入设备环境

Chromium 核心与全量矩阵在导航前采集每个组合的指针和悬停能力，重放时用同一组能力求值 CSS 与主框架脚本媒体查询。重用参考时要整目录保存输入记录，详见[重放方法](../crates/fl_engine/README.md#重放指针与悬停能力)。生成跨平台确定性摘要仍使用固定的无输入设备配置，避免随运行器硬件变化。

### 跨平台确定性

同一输入、同一选项，引擎在 Linux / Windows / macOS / Android、x86_64 / i686 / aarch64 构建上必须产出逐字节相同的 L1 转储、`fl-display/2` 帧（`--frame-out`）与可移植 CPU 绘制端（tiny-skia）画出的 PNG（`--png-out`）。帧里的 SVG 图片按矢量原样转交，SVG 滤镜与光栅化只在 CPU 绘制里发生，所以 PNG 也纳入比较。

CI 实测（`.github/workflows/ci.yml`）：

- 实际运行并参与逐字节比较的八路：linux-x86_64、linux-i686（`i686-unknown-linux-gnu`，gcc-multilib）、linux-aarch64（`ubuntu-24.04-arm`）、windows-x86_64、windows-i686（`i686-pc-windows-msvc`）、windows-x86_64-skia（`--features fl_engine/windows-skia` 构建）、macos-arm64（`determinism` job，各自构建 release 引擎），以及 x86_64 Android 14 模拟器（`determinism-android` job，NDK 交叉编译 `x86_64-linux-android`，经 adb 运行；`crates/fl_engine/scripts/android_determinism.sh`、`android_engine.mjs`；词典脚本只认编译期仓库根下的语料，引擎因此在主机上与设备镜像相同的绝对路径 `/data/local/tmp/fl` 下构建）。
- 只交叉编译、不运行：`aarch64-linux-android`、`i686-linux-android`、`armv7-linux-androideabi`（`determinism-android` job 每次编译并链接引擎；GitHub 托管的 arm64 runner 不支持嵌套虚拟化，arm64 指令的运行结果由 linux-aarch64 与 macos-arm64 实测代表，但 bionic 上的 arm64 与 32 位 Android 本身没有运行过）。
- 没有覆盖：macOS x86_64、Windows ARM64、iOS、32 位 ARM Linux、RISC-V 等，CI 不构建也不运行；其中 iOS 与 `riscv64-linux-android` 没有 QuickJS 预生成绑定（`third_party/rquickjs-sys/PATCHES.md` B1）。

**PR 的跨平台检查默认在维护者 fork 上跑**。Actions 的并发名额按仓库所有者计算，主仓库同时只能跑约 20 个 job（macOS 最多 5 个），所有 PR 都在那里排队。因此：

- 主仓库的 `pull_request` 运行只跑 `rust`、`reference`、`windows-painter`；`determinism`（各路）、`determinism-android`、`webkit-host` 跳过，`determinism-compare` 以成功结束并注明原因（不会一直 pending）。主仓库 main 上的 push 始终跑全矩阵。
- 维护者在本机用 `node tools/ci_offload.mjs push <PR 号>` 把 PR 的 head 提交指向 fork（默认 `W1ght/fushi-layout`，可用 `FL_CI_FORK` 改）的 `pr-<PR 号>` 分支，fork 的 `ci.yml` 在 push 时跑全矩阵；`node tools/ci_offload.mjs status <PR 号>` 按 PR 当前 head SHA 找 fork 上的运行，给出 `determinism-compare` 与 `webkit-host` 的结论（退出码 0 通过、1 失败、3 未跑完）。脚本只调 GitHub REST API，令牌取自本机的 `GH_TOKEN`（如 `GH_TOKEN=$(gh auth token)`），主仓库的 CI 不持有 fork 的凭据。PR 有新提交时重新 `push`。
- **合并条件**：主仓库的必需检查通过，且维护者 fork 或主仓库同仓 `codex/full-ci-*` PR 上**同一 SHA** 的 `determinism-compare` 与 `webkit-host` 通过（`status` 退出码 0）。
- **CI 分流与本机门负载均衡（与 Fushi 同架构）**：
  - 本仓库**不注册公开仓库 self-hosted Actions runner**：`.github/workflows/ci.yml` 的全部 job 均固定跑在 GitHub 托管 runner 上，维护者本机离线或停机时 CI 永远照常跑完、不会卡死排队。
  - 托管 CI 与本机门（`tools/local_gate.mjs`）并行竞跑并按 **7 个工作单元**动态分摊（`tools/unit_status.mjs`：`rust`、`script-engine-bench`、`windows-painter`、`reference-tests`、`reference-extract/horizontal-wpt`、`reference-extract/vertical-dark`、`reference`）：
    - 同仓非 fork、非 dependabot 的 PR 上，托管与本机均检出同一个 `HEAD_SHA`（同一棵 `HEAD^{tree}`），每个单元按 `sha256("fl-unit-v1\n<unit>\n<treeSha>\n")` 前 16 位作摘要，写到 `HEAD_SHA` 的 commit status `fl-unit/<unit>`；
    - 两边开跑前先查 `fl-unit/<unit>`：已有匹配摘要的 `success` 即跳过（托管约 5 秒过）；跑绿立刻写 `success`，**永不写 `pending` / `failure` 覆盖另一侧**；
    - 本机门避让托管已在 `in_progress` 的单元，优先抢跑托管还在排队的单元；在 Windows 宿主上，Windows 车道（`windows-painter`）与 WSL 参考发行版车道（`fl-local-ref`：Ubuntu 26.04 / glibc 2.43，复用 ext4 独立 worktree 与持久 `CARGO_TARGET_DIR`、本地 `FL_LOCAL_JOBS=4` 限并发）并行执行；
    - 全部 7 个单元在 `HEAD^{tree}` 上全绿后，先观察到全绿的一侧写入统一门禁 `gate = success`（托管 `gate-status` 绝不检出 PR 代码）。若仓库 ruleset 切为单状态 `gate`（或传 `--cancel-hosted`），本机门写完 `gate = success` 后顺手取消同分支还在排队的托管 run 腾队列；在 ruleset 仍要求 `rust` / `reference` 期间默认不取消，托管读到 `fl-unit/*` 后数秒绿检。
  - **手动跑本机门**：`node tools/local_gate.mjs --pr=<PR 号>`（支持 `--only=...`、`--dry-run`、`--no-status`、`--wsl-distro=fl-local-ref`、`--jobs=4`）。
  - **常驻自动认领进程**：`node tools/auto_gate.mjs --enable`（或在 `<git common dir>/fl-local-gate/auto-gate.json` 写 `{"enabled": true}`），定期轮询同仓非草稿、白名单作者（`tools/gate_policy.mjs`，一律从 base 分支读取）或带 `merge-approved` 的 PR 自动拉起本机门；**fork PR 在解析 / 跳过 / 计划 / 启动四层均强制拒绝，永不自动运行**。`node tools/auto_gate.mjs --status` 查看状态。

每一路先跑 `cargo test -p fl_script --test script_tests math_functions_use_deterministic_libm -- --exact`（并检查确实执行了 1 个测试，避免过滤后 0 个也显示绿），再用默认后端与 `directwrite` 两种后端，对 `conformance/corpus` 与 `crates/fl_engine/tests/corpus` 的全部用例 × 核心矩阵三组组合输出上面四种产物（`crates/fl_engine/scripts/determinism_dump.mjs`，不提取参考端；请求里的路径相对仓库根，同一批请求可以转发到设备上执行）。各路只上传每个文件的 SHA-256 摘要，全量产物暂存在本次运行专用的缓存里；`determinism-compare` job（上游任何一路没成功也会运行并显式判红）先比较八份摘要，不一致时才取回全量产物逐字节比较，列出文件和首处差异、上传不一致的文件后判红。`crates/fl_engine/tests/corpus/determinism-*.html` 与 `conformance/corpus/dict/mdx/script-math-sizes.html`、`script-math-tanh.html` 专门覆盖超越函数会进入输出的路径：角度渐变、波浪线、`oblique` 角度、`hue-rotate`、`rotate` 变换、内联 SVG 的圆 / 椭圆 / 圆角矩形 / `A` 弧线 / `rotate` 与 `skew` 变换 / 曲线描边、SVG 图片里的 `feColorMatrix` / `feComponentTransfer` / 光照滤镜与 `color-dodge` / `color-burn` 混合，CSS `filter` 的模糊 / 投影 / 颜色矩阵、`backdrop-filter`、`mix-blend-mode` 与 `url()` 引用的 SVG 滤镜，以及词典脚本里平台 C 库与 fdlibm 系实现末位可能不同的 `Math` 输入。

消除平台差异的机制：

- 字体后端与编译平台解耦（见上）；
- 引擎自身：影响排版、显示列表或帧的超越函数（三角、双曲、指数、对数、幂、`hypot`、`cbrt`）与 `mul_add` 不调用平台 libm（glibc / MSVC CRT / Apple libm / bionic 末位可能不同；`mul_add` 在没有 FMA 指令的目标上调用平台 `fma`），改用纯 Rust 的 `libm` crate，`powi` 改写为乘法，`clippy.toml` 的 `disallowed-methods` 禁止回退。`sqrt`、`floor`、`round`、四则运算由 IEEE 754 规定为正确舍入，可以直接用；Rust 不会自行把乘加合成 FMA；
- 第三方 crate：kurbo、svgtypes、usvg、resvg、tiny-skia、tiny-skia-path 以 `[patch.crates-io]` 内置到 `third_party/`，超越函数、`powi`、`mul_add` 改走 `libm`（内联 SVG 的弧线与变换进入 L1 包围盒，路径几何、滤镜进入绘制）；tiny-skia 删除 SSE2 / AVX / NEON / wasm 分支、只保留标量实现（`_mm_rcp_ps` 与 `vrecpeq_f32` 的近似倒数、SSE 与 NEON 的 `min` / `max` 对 NaN 的处理不同）；tiny-skia 的抗锯齿路径填充不用上游的 4×4 超采样扫描器，改由工作区 crate `fl_aaa`（Chromium 158 锁定的 Skia 解析式抗锯齿扫描器 `SkScan::AAAFillPath` 的逐位移植，引擎自己的盒、边框、裁剪与字形轮廓也用它）求覆盖率，resvg 绘制的 SVG 图片、SVG 背景、遮罩与裁剪路径因此与参考端同一套覆盖率（`third_party/tiny-skia/PATCHES.md` P3）；纯色 SrcOver 的填充与描边再按 Skia 的选择改走 `fl_aaa` 移植的传统 N32 blitter、`SkStroke` 与 `SkDashPathEffect`（P4）。这些目录与下面 QuickJS 用到的 `rquickjs-sys`、`pxfm` 一样，每个目录的 `PATCHES.md` 写明上游版本、发布提交、原包 SHA-256、补丁清单与原因，差异登记在 `third_party/patches/`、由 `third_party/check_vendor.mjs` 校验（CI 的 `rust` job），同一脚本禁止内置源码出现平台 libm 超越函数与 `core::arch` / `target_feature` 等架构相关代码。同一脚本还按 `Cargo.lock` 审计全部外部 crate：每个包（名字、版本、checksum、是否编进引擎）必须在 `third_party/dependency_audit.json` 登记，编进引擎的包按同一套规则从原包重新扫描，命中汇总要与登记一致并写明为什么不影响结果；新依赖或版本变化不先审计登记就判红；按平台选代码的条件（Rust `cfg(target_*)`、C `#if defined(__APPLE__)` 等）只允许 `third_party/platform_allow.json` 里逐条写明理由的条目。审计查出 ttf-parser 在 `std` 特性下 COLR 变换（PaintRotate / PaintSkew，经 rustybuzz 的字形包围盒进入 mark 回退定位与竖排原点）的 `cos` / `sin` / `tan` 走平台 libm：工作区以 `default-features = false` 依赖 rustybuzz，ttf-parser 因此只开 `no-std-float`、经 `core_maths` 走纯 Rust 的 `libm`，`forbidFeatures` 守卫 `std` 不被重新打开，修复后 fl-engine 的导入表里没有任何平台超越函数。其余编进引擎的依赖（ICU4X、serde_json / zmij、png / miniz_oxide / crc32fast / sha2 / memchr / hashbrown 等）的命中都是整数运算、精确运算或只改变速度的 SIMD，理由逐个记在登记文件里；
- 词典脚本的 QuickJS：`Math` 的超越函数、`**` 运算符与 `Math.hypot` 按参考端 Chrome 的 V8 逐函数对齐——V8 调 LLVM libc 的函数（三角、反三角、指数、对数、`cbrt`、`pow`）用正确舍入的 `pxfm`（内置于 `third_party/pxfm`，架构与 CPU 特性分支折叠为同一条路径、FMA 用 `libm::fma`），V8 自带 fdlibm 移植的 `acosh` / `asinh` / `atanh` / `cosh` / `sinh` 逐行移植，`hypot` 用 V8 `MathHypot` 的算法，`tanh` 在 CI 锁定的 Chrome 158 里调用参考机器（Ubuntu 26.04，glibc 2.43）的 glibc `tanh`，取 fdlibm `s_tanh.c` / `s_expm1.c`（glibc 2.43 版本，Sun 许可），FMA 合成位置对照参考机器二进制确定（用 `libm::fma` 精确实现），CI 的 reference job 在参考机器上与 glibc 逐位比较约 4.9 万个输入，结果因此既跨平台一致、又与参考答案一致（证据与核对方法见 `third_party/rquickjs-sys/PATCHES.md` P10），`JSON.parse` 的数字改用 QuickJS 自带的 `js_atod`（不走受 `LC_NUMERIC` 影响的 `strtod`），C 源码禁止浮点收缩（GCC / Clang `-ffp-contract=off`，MSVC `/fp:precise` 加强制包含的 `#pragma fp_contract(off)`，clang-cl 另加 `/clang:-ffp-contract=off`），32 位 x86 用 SSE2 而不是 x87（见 `third_party/rquickjs-sys/PATCHES.md` P9–P11）；JSValue 在所有指针宽度上都不做 NaN-boxing（32 位上游会规范化 NaN 载荷），`MALLOC_OVERHEAD` 不再按 Apple / 其他平台区分（P12）；递归到第几层抛 `RangeError` 由与平台无关的确定性预算决定，栈指针检查只作兜底（P13）；内存上限与自动 GC 按规范大小计费，GC 时机（经 `WeakRef` / `FinalizationRegistry` 可观察）与触顶点不随指针宽度、ABI 变化（P14）；Android 与 32 位 Windows 有各自的预生成绑定（B1）；`Date` 走虚拟时钟与固定 UTC，`Math.random` 固定种子；
- 残留（词典脚本的 QuickJS）：P12 只统一了常量，真实结构体大小仍随目标变化，GC 时机与内存上限的触发点直到 P14 才一致；P13 / P14 没有覆盖模块与字节码读写（fl_script 不加载模块、不读写字节码，脚本走不到）；P13 的兜底倍数 8 按本机 x86_64 / i686 MSVC 的 release 与 debug 实测（最大比值 3.6）确定，GCC / Clang 的未优化构建没有实测；上游既没有栈检查、P13 也没有发现的原生递归仍只受工作线程栈约束；P14 把每次请求先取到 8 的倍数，一致性依赖分配器的取整粒度整除 8、usable size 只取决于请求大小（fl_script 用 rquickjs 的 `RustAllocator`，粒度为 `align_of::<u64>()`：i386 System V 上是 4，其余是 8）。实测验证了 x86_64 / i686 的 Windows 与 Linux 给出相同数值，其余目标靠编译期的「规范大小 ≥ 真实大小」检查与 CI 的逐字节比较（详见 `third_party/rquickjs-sys/PATCHES.md` P12–P14）；
- 取舍：引擎自身与内置的 kurbo / svgtypes / usvg / resvg / tiny-skia 用的是 musl 系的纯 Rust `libm` crate，而参考端 Chrome 在 Linux 上走 Skia 与 glibc（以及 V8 的 LLVM libc），两边的超越函数末位可能不同。这类差异各平台一致，只影响与参考答案的比较：落到 L1 的几何（弧线、变换的包围盒）经 LayoutUnit 量化后通常吸收；不能吸收时按「按类修」把对应函数换成与参考端相同的实现（QuickJS 的 `Math` 已这样做），而不是放宽容差；
- **参考端光栅流水线的指令集档位（全仓统一，`RASTER_PIPELINE_TIER`）**：移植 Skia 光栅流水线阶段（`SkRasterPipeline_opts.h`）与 skcms 的代码一律按 `crates/fl_blur/src/pipeline.rs` 的 `RASTER_PIPELINE_TIER = Tier::Hsw` 取舍，经同一模块的 `mad` / `nmad` / `lowp_mad` / `to_unorm`，不各自假设（fl_blur 的缩放模糊、resvg 补丁 P4 的 linearRGB 转换都已照此；引擎图片缩放的 A8 highp 路径 `highp_alpha` 并入时同样改用这里的 `mad`，不另行假设档位）。依据（Skia chrome/m158 70d936b6、Chromium branch-heads/8127）：
  - SkOpts：`SkOpts::Init` 在 CPU 满足 `ML3 = AVX2 | BMI1 | BMI2 | F16C | FMA` 时换用 `Init_ml3()`（x86-64-v3，HSW 档）；Chromium `skia/BUILD.gn` 默认 `allow_avx512 = true`，定义 `SK_ENABLE_AVX512_OPTS`，CPU 还满足 `ML4 = AVX512F | DQ | CD | BW | VL` 时再换 `Init_ml4()`（SKX 档）；`SkCpu` 只在 AMD 或带 `AVX512VBMI2` 的 Intel 上报告 AVX-512。skcms：`cpu_type()` 自行 cpuid，SSE4.2 + AVX + F16C + FMA + AVX2 选 HSW，再有 AVX512F/DQ/CD/BW/VL 选 SKX（不看 VBMI2）。
  - 数值差别：highp 的 `mad` 在基线档是先乘后加（Chromium 全局 `-ffp-contract=off`），在 ML3 / ML4 都是一次舍入的融合乘加（`_mm256_fmadd_ps` / `_mm512_fmadd_ps`），两者相同；`rcp_fast` / `rsqrt` 的近似指令 ML3（`rcpps`，Intel 与 AMD 的表不同）与 ML4（`rcp14`）不同，用到它们的阶段无法确定性对齐，移植时须避开或单独登记。lowp 阶段的 `mad` 是 `a + f*m`、其余是 16 位整数运算，x86 各档逐位相同。skcms 源码没有显式 FMA，Linux 的 HSW 档只加 `-mavx2 -mf16c`，又禁止浮点收缩，各档数值相同，按普通四则运算移植即可。
  - 参考机器：CI 的 reference 组（`reference-tests`、`reference-extract`、`engine-extract`、`engine-build`、`reference`）在 GitHub Actions 上固定跑在托管 `ubuntu-latest`（x86_64 Azure 虚拟机），常见 AMD EPYC 7763（无 AVX-512 → SkOpts ML3、skcms HSW），也可能是 Intel Xeon（Ice Lake 8370C → ML4 / SKX；Cascade Lake 8272CL → SkOpts ML3、skcms SKX）。这些组合在已移植的阶段上结果一致，各 job 检出后的 `.github/actions/reference-host` 把型号、`avx2` / `fma` / `avx512*` 标志与 glibc 版本打进日志备查；若将来看到不带 FMA 的参考机器，改 `RASTER_PIPELINE_TIER` 一处并重跑对照。维护者本机门（`tools/local_gate.mjs`）跑 reference 组时在 `fl-local-ref`（本机 WSL2 发行版 Ubuntu 26.04，现为 Intel Core i5-12600KF：有 AVX2 / FMA、无 AVX-512 → SkOpts ML3、skcms HSW，与 EPYC 7763 同档）里执行。它与托管参考机器的等价性约束是：x86_64、glibc 上游版本等于本节登记的 2.43（颜色路径的 `powf` / `sinf` / `cosf` 与 `Math.tanh` 依赖它）、CPU 具备 HSW 档的 `sse4_2 avx f16c fma bmi1 bmi2 avx2`；`local_gate.mjs` 直接读取 `.github/actions/reference-host/action.yml` 中的登记值逐项硬校验，不符即失败并拒绝写状态（托管只记录）。CPU 厂商与是否有 AVX-512 不校验：它们只影响 `rcp_fast` / `rsqrt` 这类本仓已避开的阶段。字体不另设目录哈希：锁定字体由 `fetch_fonts.mjs` 按 `fonts.json` 逐文件校验 sha256，系统字体一旦被用到就按上面的确定性保护判失败。Chrome 与沙箱由 `.github/actions/chrome-for-testing` 按锁定版本与 SHA-256 安装（本机门读同一份锁定配置并校验版本与 root setuid 沙箱），两边相同。改登记的 glibc 版本时，`reference-host` 里的 `EXPECTED_GLIBC` 一并改。
  - 确定性：`mad` 用纯软件的 `libm::fmaf`，与本机有没有 FMA 指令无关，引擎输出不随运行它的 CPU 变化。
- 颜色路径（CSS Color 4 / 5 的颜色空间转换、`color-mix()`、`contrast-color()`）已按这一条换掉：Blink 在这里调 C 库的 `powf` / `cosf` / `sinf` / `atan2f`，参考机器是 glibc 2.43。`powf` / `sinf` / `cosf` 在 glibc 2.43 仍是 Arm optimized-routines 的实现（不是正确舍入），按 Arm optimized-routines 上游（MIT OR Apache-2.0 WITH LLVM-exception，提交与许可见 `crates/fl_blur/LICENSE-ARM-OPTIMIZED-ROUTINES` 与 THIRD_PARTY_NOTICES）逐行移植到 `crates/fl_blur/src/glibc_mathf.rs`（FMA 合成位置按 GCC `-ffp-contract=fast` 的规则用 `libm::fma`）；`atan2f` 自 glibc 2.41 是 CORE-MATH 的正确舍入实现，转给内置的 `pxfm`。改之前的实测（各 100 万 / 30 万个随机输入，与移植版比较）：`libm` crate 的 `powf` 有约 9.5% 的输入末位与 glibc 不同（glibc 版只有约 0.06% 不是正确舍入），`sinf` / `cosf` 约 2.5%，`atan2f` 约 16%；落到 8 位颜色上，`lch()` / `oklch()` / `lab()` / `oklab()` 约 1～2 / 100 万、`color-mix()` 在 lab / oklab / lch / oklch 里约 2～5 / 10 万的颜色差 1。差异没有集中在某个输入区间：只要转换结果离量化边界 (k + 0.5) / 255 足够近（约一个单精度末位）就会发生，所以只能整函数对齐，不能靠特判区间。`contrast-color()` 的判定对全部 2^24 个 8 位颜色逐个核对过，两种 `powf` 结论相同（灰阶分界在 117 / 118 之间，离阈值远）；它仍走移植版，以免以后改参数时重新分析。
- 规则：**复现 Chrome / Skia 在参考端调 C 库单精度超越函数的运算时，用 fl_blur 里的纯 Rust 移植 `fl_blur::glibc_mathf`（`glibc_mathf.rs`，实为 Arm optimized-routines 同源算法，全仓只此一份），其余情况照旧用 `libm` crate**。`glibc_mathf` 与 `fl_blur::pipeline` 放在一起，现有 `powf` / `sinf` / `cosf` / `expf` / `log2f`（Arm optimized-routines 逐行移植）与 `atan2f` / `acosf` / `cbrtf`（CORE-MATH，转给 `pxfm`），每个函数都在参考机器（glibc 2.43，CPU 有 FMA）上对全部 2^32 个单精度输入与 glibc 逐位比较过，0 处不同；同样穷举，`libm` crate 与 glibc 不同的输入数：`expf` 19194594、`log2f` 11575817、`sinf` 28763214、`cosf` 27587076，`powf(x, 2.4)` 在 [0, 1] 内 44905862（例如 `expf(2^-24)`：`libm` 得 1.0，glibc 得 1 + 2^-23）。调用点：Blink 颜色转换（`color_space.rs`，依据见 color2 的 `color-transcendental-boundaries.html`）、Skia 渐变着色器 CPU 侧的 `cbrtf` / `atan2f`（`gradient_ramp.rs`；流水线阶段 `css_hcl_to_lab` 用的是 `SkRasterPipeline_opts.h` 自带的 `sin_` / `cos_` 多项式，按源码移植，不是 C 库函数）、`SkGeometry` 的单精度三次方程求根（`fl_aaa`）、`SkMipmap::ComputeLevel` 的 `log2f`（`bitmap_scale.rs`、`image_sampling.rs`）。双精度调用（如 `SkCubics::RootsReal`、`SkGaussFilter`）不在移植范围，仍用 `libm`。
- 输入换行由 `.gitattributes`（`* text=auto eol=lf`）在各平台统一为 LF，锁定字体按 SHA-256 校验；
- `windows-skia` 只改变 Windows 原生绘制端（`--painter windows-skia`）的像素与帧，不改变 L1 转储、显示列表、默认（tiny-skia）帧与 PNG：CI 的 windows-x86_64-skia 一路以同一批输出参与比较。
- 链接结果守卫（`crates/fl_engine/scripts/check_imports.mjs`）：每一路构建后解析引擎二进制的导入表（ELF / PE / Mach-O），不得从平台 C 库导入超越函数与 `fma`；Android 四个目标同样检查。windows-skia 构建链接的 Skia（skia-bindings 预编译的 C++ 静态库）自身调用 CRT 的数学函数，这些调用只在 `--painter windows-skia`（`RasterMode::Windows`，只由 `pipeline::render_parsed_frame_windows` 设置）下执行：引擎里所有 `skia_safe` 调用都在这一模式的分支或原生绘制端模块里，`determinism_dump.mjs` 不选这个绘制端。因此这一路给守卫加 `--native-lib <Skia 静态库>`：导入表里的禁用函数只有被这些静态库的目标文件作为未定义外部符号引用时才归属原生绘制端、单独列出；归属不到的照样判红。Rust 代码（含 `windows-skia` 特性下的代码）调用这些函数由 windows-painter job 带特性跑的 clippy `disallowed-methods` 挡住；这一路产物与其他七路逐字节相同，是原生路径不影响比较产物的实测依据。

**升级 Chrome**：单独开 PR，在工作流里一起更新版本与对应 Linux x64 ZIP 的 SHA-256。用候选版本重新生成全部参考答案，跑完工作流中的两组 WPT 像素验证，并逐项复核 [wpt.toml](../conformance/corpus/wpt/wpt.toml) 里的 `reference_known_failure`。按下文的登记规则记录确认发生的变化，在 PR 里附旧版、新版和验证结果。

### 参考端已知失败

L3 要求同一引擎把 WPT 测试页和参考页画成像素全等。若 CI 参考端本身做不到（不是改编错误，而是 Chromium 在本仓库参考配置下的行为与规范不符），在 [wpt.toml](../conformance/corpus/wpt/wpt.toml) 该用例上登记 `reference_known_failure`（失败的 variant 列表）与 `reference_known_failure_reason`（机制、证据、wpt.fyi 上游结果）。`verify_reftests.mjs` 对这些 variant 断言「仍失败」：一旦像素全等就报红，提示删掉标记；截图缺失等「没比成」仍按失败处理。登记不得用来掩盖改编错误，也不放宽任何比对；每条登记由 Maintainer 裁定是否保留。

| 用例 | 失败 variant | 机制 | wpt.fyi（Chrome 159.0.8154.59 linux） | 裁定 |
|---|---|---|---|---|
| `css-writing-modes/available-size-001` | `w360-h640-dpr2`、`w800-h600-dpr1` | Ahem 20px 的 `1ch` 在 Linux 上为 19.984375px；参考页 `border-top: 1ch` 按边框宽度向下取整为 19px，测试页 `padding: 1ch` 不取整，绿块错开 1 CSS px | PASS（上游用系统 `monospace`、800x600@1） | 保留，W1ght，2026-12-11 |
| `css-text-decor/text-emphasis-position-property-001` | `w360-h640-dpr2` | Noto Sans JP 16px 全角宽在 Linux 上略大于 16px；参考页每个 ruby 基底盒宽上取整为 16.015625px 并逐字累积，测试页同一文本串内为整 16px，末字及其圈点在 dpr2 下亚像素错位、抗锯齿不同 | PASS（800x600@1，本仓库同 variant 也通过） | 保留，W1ght，2026-12-11 |

两条同属一个机制：Linux 参考端字形前进宽度的定点误差经 LayoutUnit 取整后，在测试页与参考页走了不同的取整路径。wpt.fyi 上游通过不构成「上游本就失败」的依据，失败只在本仓库的参考配置（锁定 1000 upem 字体、`--font-render-hinting=none`、dpr2）下出现，因此登记为参考端已知失败而非删用例或改参考页。

### 第二参考端：WebKit

`conformance/reference/extract_webkit.mjs`：在 macOS 上经系统 WebKit（与 Safari 同一引擎）渲染同一批用例——宿主是 `conformance/reference/wkwebview_host.swift`（`swiftc -O conformance/reference/wkwebview_host.swift -o <宿主>`，再 `--wk-host <宿主>` 或 `FL_WK_HOST`），不用第三方打包的 WebKit 构建（版本与系统 WebKit 不同）。页面脚本跑在与 Chromium 端同一个虚拟时钟上（[脚本时间模型](interaction-steps.md#脚本时间模型)），交互步骤与 Chromium 端相同；DPR 取屏幕的 backingScaleFactor，与 `--dpr` 不符即报错。输出同构的 `fl-tree/2` L1 JSON 与 L2 PNG（默认 `conformance/out/reference-webkit/`）。

宿主保证与 Chromium 端相同的取样条件（都在 macOS 27.2 / WebKit 22625 上实测过）：

- **外网请求逐条拦下**：每个页面用独立的非持久化数据存储，`proxyConfigurations` 指向宿主自己监听在 `127.0.0.1` 的拒绝代理；http / https / `fetch` / WebSocket 请求都经它（https 与隧道化的请求记为 `CONNECT host:port`），一律回 403 并记录，代理起不来宿主即退出。提取器在 load 前、每步交互后与写出前查询记录，有任何一条即判该用例失败（不靠 Resource Timing：被拦的请求不会出现在那里）。
- **主框架导航**：load 完成后页面脚本发起的主框架跨文档导航一律取消并记录，判失败；同文档锚点跳转与子框架导航照常。
- **文件读取范围**：`loadFileURL` 的 `allowingReadAccessTo` 是仓库根目录（用例在仓库外时是用例所在目录），不是整个文件系统。
- **不节流**：窗口放在所有屏幕之外，并关闭 WKWebView 的窗口遮挡检测（SPI），离屏 / 被遮挡 / 锁屏时页面仍是 `visible`、`requestAnimationFrame` 照常出帧；SPI 不存在即退出。
- **时区 UTC**：进程池配置的时区覆盖（SPI）设为 UTC；WebContent 进程不继承宿主的 `TZ` 环境变量。
- 宿主收到非法 JSON 回 `id: 0` 的错误，提取器据此让所有未完成的调用失败。

CI 的 macOS 作业编译宿主并跑 `script_clock.browser.test.mjs` 的 WebKit 部分；runner 的 WebKit 版本与维护者的 Mac 不同，以真机结果为准。命令行参数、矩阵注入、case_id、fl-tree 提取脚本与输出写出和 Chromium 端共用 `common.mjs` / `matrix_inject.mjs`。

WKWebView 拿不到「实际用了哪些平台字体」，字体回退守卫改用 `font_coverage.mjs` 的**静态模型**：锁定字体 = `conformance/fonts/fonts.css` 的 `@font-face`（读字体文件 cmap + `unicode-range`）；页面里每段会渲染的文字（文本节点、`::before` / `::after` 的 `content`、`::marker`、着重号、省略号、自动断字连字符、表单控件的值与占位符）按计算后的 `font-family` 顺序逐个字素簇找第一个覆盖它的族——先遇到非锁定族、没有锁定族覆盖、或覆盖首字符却不覆盖簇内全部字符，都判失败；用到的锁定族还必须在 `document.fonts` 里已加载。与 Chromium 端的差别（都偏严或在文档里明示）：

- 只认 `fonts.css` 里的 `@font-face`；用例自带的 `@font-face` 在 Chromium 端算自定义字体，在这里判失败；
- 按「一簇一个字体」建模；浏览器实际可能给组合附加符单独找字体，这里一律判失败（宁可红）；
- 计数器按样式的全部符号（含后缀、负号与回退样式的字符）近似：十进制、拉丁、罗马、希腊与 CJK 预定义样式（cjk-decimal、假名、地支天干、中日韩正式 / 非正式数字）；`counter()` / `counters()` 读第二 / 三个参数的样式名；`@counter-style` 自定义样式、`symbols()` 与其他未收录的 `list-style-type` 判失败。`quotes: auto` 按语言子集查 CLDR 引号；`::first-letter` / `::first-line` 单独指定的 `font-family`、`<img alt>` 替代文字、表单控件 UA 内部文字（除值与占位符外）不检查；
- cmap 里有映射即视为可渲染；OpenType 整形（合字、`font-feature-settings` 等）引入的字形不单独检查——它们来自同一个字体文件，不会引入系统字体。

这套静态守卫比 Chromium 端偏严（宁可误红、不可误绿），已于 2026-12-11 由 W1ght 裁定接受：WebKit 端因此多判失败的用例按「补锁定字体覆盖 / 改用例」处理，不为放行而放宽守卫。

两端比对：`node conformance/reference/compare_refs.mjs`（默认读 `conformance/out/reference` 与 `conformance/out/reference-webkit`）对两边都有的转储逐个调 `fl-conformance diff`，只有一端有的分别列为缺 WebKit / 缺 Chromium；`fl-conformance diff` 自身出错（退出码 2）单列为工具错误，退出码 2，不会被当成分歧或已裁定。两端不一致的点按 [GOVERNANCE.md](../GOVERNANCE.md) 的仲裁顺序登记进 `conformance/divergences.toml`：裁定表由 `fl-conformance divergences`（Rust `toml` crate，与覆盖守卫同一份校验）解析，只有全部字段齐全、不是 `TODO` 占位、`ruling` 属于 `chromium` / `webkit` / `spec` 的条目才算已裁定并自动沿用；工具为新分歧生成的模板里待填项都是 `TODO`，原样贴进去不算裁定，覆盖守卫也会判红。分歧条目必须人工裁定、工具不代填的这条校验保留（2026-12-11 由 W1ght 裁定）。

## 锁定字体

`conformance/fonts/fonts.json` 固定到 google/fonts 的一个提交，逐文件校验 sha256。`fetch_fonts.mjs` 下载到 `conformance/fonts/files/`（不入库）。用例里用 `var(--fl-font-<文字>)`，不写通用族。

## 矩阵

`conformance/matrix.toml`：视口 × 设备像素比 × 基准字号 × 行高 × 横竖排 × 主题 × UI 缩放。`[[core]]` 组合每个用例必跑，其余维度用两两覆盖（pairwise）生成。参考端提取器支持全部 7 个维度（`--viewport` / `--dpr` / `--font-size` / `--line-height` / `--writing-mode` / `--theme` / `--ui-scale`），注入方式、用例声明契约（`data-fl-flow="neutral"`、`data-fl-theme="fixed"`）与 variant id 格式见 [matrix-injection.md](matrix-injection.md)。UI 缩放的语义是「基准字号 × 缩放」。矩阵注入不是零 DOM 改动：参考端会在 `<head>` 首位插入一个标记 `<style data-fl-matrix-layer-order>` 以固定层序，fl-tree 提取排除它（不导出、不计入元素下标），除此之外不注入任何 DOM 节点（2026-12-11 由 W1ght 裁定）。

## 语料

| 目录 | 内容 |
|---|---|
| `corpus/smoke/<文字>/` | 每个 T0 文字的冒烟用例（覆盖守卫要求至少一个） |
| `corpus/wpt/` | 从 WPT 固定提交引入的 css-writing-modes / css-ruby / css-text / css-text-decor / css-fonts 子集（见 [wpt.toml](../conformance/corpus/wpt/wpt.toml)，含锁定 `Ahem.ttf` 与 L3 像素校验脚本 `verify_reftests.mjs`） |
| `corpus/epub/` | W3C EPUB 3 测试集的锁定子集（[epub-tests.json](../conformance/corpus/epub/epub-tests.json)）：只存上游路径与 sha256，`fetch_epub_tests.mjs` 拉取并打包到 `conformance/out/epub-tests/`。按排版、分页、阅读顺序分组，分页规范见 [pagination.md](pagination.md) |
| `corpus/dict/<格式>/` | 词典条目冒烟用例（MDX / Yomitan / DSL / StarDict，原创内容，含带脚本的 MDX 条目）；真实词典只在本机对照，见 [dictionaries.md](dictionaries.md) |
| `corpus/fuzz/` | 按 CSS 子集随机生成的用例，失败的自动 delta 缩减后收进来：`fl-conformance fuzz run <工作目录> --engine-cmd <模板>` 串起「生成 → 参考端 `extract.mjs` 与被测端成对提取比对 → 失败自动缩减 → 按内容重推 `fl-features` 归档到 `corpus/fuzz/<文字>/`」；退出码约定见 `crates/fl_conformance/src/fuzz_run.rs` 与 `pair_run.rs` |

## 本地词典对照

真实词典受版权保护，不进语料。`fl-conformance local-dict <条目目录> --engine-cmd <模板> --name <词典名> --format <格式> [--sample N]`
在本机抽样 N 个条目，对每个抽中的条目自己调用参考端 `extract.mjs`（`--case-root` 指向条目目录，条目原地渲染）与被测端并比对：

- 条目目录放在仓库外，或放在已被 `.gitignore` 忽略的 `conformance/local-dict/`；工具拒绝 `conformance/corpus/` 下的条目目录。
- 条目按 BOM / `<meta charset>` 解码（GBK、Shift_JIS、UTF-16 等）；解不出来的记为单条失败，继续跑。
- 对外报告（stdout JSON、`--markdown-out`）只含通过数、差异类型计数、结构特征计数、匿名编号、大小分桶与差异的结构摘要，
  按白名单脱敏，不含任何来自条目内容的字符串；抽中了哪些条目只写进本机清单 `*.local.json`（已忽略，勿公开）。
- 参考端给不出可信答案（字体回退等）的条目单独计数，不计入通过率；命令崩溃等工具错误中止运行（退出码 2）。

## Fushi 宿主对照（本机）

`conformance/hosts/fushi/`：用本机 Fushi 已导入的真实词典，按 Fushi 弹窗 WebView 的真实方式（popup.html / popup.css / popup.js、注入顺序、默认设置、桥接替身）渲染查词弹窗与翻阅整条阅读（横排 / 竖排），定格成静态快照，再跑参考端与引擎 L1 对照。

```
node conformance/hosts/fushi/run.mjs all --fushi-repo <Fushi 仓库> --article-repo <带翻阅模式的 Fushi 工作树> \
  --data <Fushi 用户数据根> --fushidicts-lib <同版本 fushidicts_ffi> --chrome <chrome-headless-shell>
```

- **export**：Dart 脚本复用 Fushi 工作区的 `fushi_dictionary`（FushiDicts FFI + `buildPopupJsonFromLookup`，与 app 同一条查词链）。每部词典确定性抽样 `--per-dict` 条（默认 20），另抽 `--queries` 个正常查词（默认 50：常用词、活用形、英文），全部启用词典按 Fushi 顺序混排。查询词的来源词典默认按格式与频度自动选（日文取抽样词头里常用词占比最高的 Yomitan 词典，英文取小写拉丁词头过半的词典），可用 `--query-ja-dict` / `--query-en-dict` 指定；`--only-dicts` 限定逐条抽样的词典。来源格式按条目形态判（Yomitan structured-content / MDX HTML）。
- **snapshot**：chrome-headless-shell 加载与 Fushi 同构的弹窗页，等脚本、字体、图片与动画稳定后，把 DOM 与沙箱 iframe 内部定格成无脚本静态 HTML，同时取原页面 L1。`<style>` 保留原始 CSS 文本（只有被页面脚本经 CSSOM 改过的才退回 CSSOM 序列化，报告里计数）；词典自带的 `dictmedia://` 样式表内联成 `<style>`。iframe 内部不参与 L1 比对（提取只走主文档），报告里统计带 iframe 的用例数。
- **engine**：参考端提取快照 L1，先和原页面 L1 比对（快照保真），保真的用例再跑本仓库的 `crates/fl_engine` 并按差异起因节点的计算样式特征归机制。有快照却静默缺参考答案（variant / case_id 口径不一致）时直接报红。
- **report**：脱敏 Markdown，只含计数、机制名、匿名词典编号（`dNN`）与 CSS 属性名。

导出物、快照、结果与报告草稿只写 `conformance/local-dict/`（已 gitignore）或仓库外，不入库、不进 PR；`--work` / `--report-out` 指向仓库里已跟踪的位置（含 `conformance/corpus/`）时拒绝运行。快照、参考端或 diff 出错时退出码为 1。

## Fushi 阅读器宿主对照（本机）

`conformance/hosts/reader/`：用本机的 EPUB，按 Fushi 阅读器的真实输入（设置、原生 sanitize、注入样式表）还原章节页，跑参考端与引擎 L1 对照。正确性以规范 > Chromium 为准，Fushi 只提供输入。

```
node conformance/hosts/reader/host.mjs prepare --codehibiki <codehibiki 检出> [--fushi-compute-lib <库>] <a.epub | 目录> ...
node conformance/hosts/reader/host.mjs render --chrome <chrome-headless-shell>
node conformance/hosts/reader/host.mjs baseline --engine <fl-engine> --differ <fl-conformance>
node conformance/hosts/reader/host.mjs summary
```

- **prepare**：把 `dart/fushi_reader_host_dump_test.dart` 临时复制进 codehibiki 的 `fushi/test/` 用 `flutter test` 运行，直接调用 Fushi 自己的 EPUB 解析、原生 sanitize、`ReaderContentStyles.css` 与阅读器引擎脚本，不手抄 CSS / JS；再做字体锁定（`fontlock.mjs`）与静态页整理（`static_page.mjs`），记录 codehibiki 提交号。这份 Dart 脚本用的是 `package:fushi/src/...` 内部 API，本仓库 CI 不覆盖：codehibiki 一改名就会编译失败，届时按报错同步脚本。
- **组合**（`profiles.mjs`）：primary 主对照是连续模式静态页（横排 / 竖排 / 深色 × 桌面 / 手机），不跑阅读器脚本、不带 FOUC cloak，统一标准模式；Fushi 运行时脚本的 DOM 改写（分页、大图 `block-img` 等）不进主对照，也不在静态页里手写复刻。paged-reference 分页参考组按阅读器装配顺序注入脚本、跑完后定格成静态页，只作参考、不计入通过率，并统计定格保真。
- **render**：参考端渲染。字体回退到锁定字体之外、加载失败或有外网请求的用例记为「参考端无法判定」，不计入通过率；页面里有引擎加载不了的 `@font-face` 时，另渲染一份去掉它们的诊断变体。
- **baseline**：引擎渲染同一输入，与参考端 L1 比对并按差异起因节点的计算样式特征归机制。引擎整页报错时，只有诊断变体能跑通才归为 `engine-error:font-face`，否则记 `engine-error:other`（退出码 101 记 panic）。
- **summary**：`summary.json` 只含通过数与脱敏后的失败结构（无正文、书名、文件名；书与章节用本次运行内的匿名编号，计数分桶）。

书的内容（解包、章节、L1、diff）只写 `--out`（默认 `conformance/out/reader`，已 gitignore）或仓库外；`--out` 指向仓库里其余位置时拒绝运行。

## L1 差异自动跟踪

CI 的「引擎核心矩阵 L1、CPU L2 与引擎 WPT L3」一步在锁定的 Linux Chrome 下跑完核心矩阵后，
`conformance_report.mjs` 从同一轮的 `engine-checks.json`、`engine-batch-report.json` 和逐项 `.diff`
生成 L1 差异摘要 `engine-l1-issues.json`（只含用例路径、组合与各差异类型的条数），不另跑对照。
范围是 `smoke/`、`features/`、`dict/`（含交互步，记作 `用例#stepN`）与引擎回归页；不含 L2、WPT L3 和本地书籍。
附件 `engine-conformance` 里有摘要和逐项 `.diff`。

- 摘要生成即校验：对照未完整结束、有引擎错误、漏跑页面、通过的组合留有旧 `.diff`、出现 `meta`（环境错配）或未知差异类型、与批量报告计数不符，都令 `reference` job 失败，本轮不建单。
- 只有本仓库推送到 `main` 且 `rust`、`reference` 均成功后，`sync-l1-issues` 才带 `issues: write` 运行；写前确认 `main` 仍指向本次提交，同步串行执行。PR 上由 `l1-issues-dry-run` 用同一份摘要只读演练，在作业摘要里列出将要执行的操作。
- 按 fl-conformance 的差异类型（如 `cluster_rect`、`box_rect`）去重：每类一个 Issue，表格按页面和组合列出条数，计数不变时不重复写入。
- 连续 2 轮完整复测都不再出现该类差异，才关闭该类机器人工单，避免偶发不稳定的用例反复开关；再次出现时重开原单。手工锁定或标记为不计划处理的工单不再改动。删除或改名的页面标为「未复测」，留给维护者确认后从表格删去。
- 单轮写入至多每类一次、每张人工单一次（共 11 次），写请求之间间隔 1 秒。
- 已有工单在 `crates/fl_engine/scripts/conformance_issues.mjs` 的 `existing` 中按用例路径登记。机器人只更新自己的单条评论，不改人工工单正文或状态。首次登记前请核对工单范围。
- 机器人管理的正文区块以 `<!-- /fl-l1 -->` 结束，人工补充请写在其后。运行链接指向最近一次差异计数变化，附件保留 14 天。

本机复现（只读现有工单，不写入）：

```sh
node crates/fl_engine/scripts/conformance.mjs --chrome "$CHROME" --output-dir conformance/out/l1-local
node crates/fl_engine/scripts/conformance_report.mjs conformance/out/l1-local conformance/out/l1-local/engine-l1-issues.json
GITHUB_REPOSITORY=hajisensai/fushi-layout node crates/fl_engine/scripts/conformance_issues.mjs --dry-run --report conformance/out/l1-local/engine-l1-issues.json
```

## 关键 L2 / L3 回归清单（G7）

`conformance/critical_regressions.toml`（受 `.github/CODEOWNERS` 保护，任何增删、缩减组合或降级状态须经 Maintainer 评审）按六类视觉与规范能力登记关键 L2 / L3 用例：**正文（`text`）、图片（`image`）、裁剪（`clip`）、遮挡（`occlusion`）、竖排（`vertical`）、`ruby`**。每条记录标注 `status`（`pass` / `unpassed`）、`owner`、`baseline` 与 `repro` 复现命令：

- **`status = "pass"`** 的自绘 L3 用例在所有登记组合上必须零差异。历史 Chrome L2 图片差异逐项保留，单独报告。两层漏跑、工具失败或输入不完整均阻断。
- **`status = "unpassed"`（未通过单列项）**：与已通过项分开汇报，同样必须被执行（漏跑即阻断），当前未通过不阻断；当其全部登记组合转绿时，守卫输出升级候选提示，经评审后改为 `status = "pass"`。

```sh
cargo run -q -p fl_conformance -- critical validate conformance/critical_regressions.toml --conformance conformance --repo .
cargo run -q -p fl_conformance -- critical check conformance/critical_regressions.toml conformance/out/engine-checks.json \
  --json-out conformance/out/engine-critical.json --markdown-out conformance/out/engine-critical.md
```

## 守卫

- **L1 诊断**：既有格子不能缺失或减少样本。与 Chrome 的通过数变化单独记录，默认不自动建单。
- **关键回归**：`critical check` 产出完整的 L2/L3 严格报告，`tools/verify_typography_run.mjs` 核对报告、覆盖与关键自绘回归。
- **词典格式覆盖**：见 [dictionaries.md](dictionaries.md#守卫)。
- **语言覆盖**：`conformance/ui_locales.txt`（Fushi 界面语言）每个都映射到 T0 文字；每个 T0 文字有冒烟用例；每个 T0 特性有守卫格子。

## 切换门槛

见 [GOVERNANCE.md](../GOVERNANCE.md#切换门槛)：按六类内容分别以 Q0 = 100%、Q1 ≥ 95%、Q3 真机关键场景通过、交互/无障碍/沙箱/同设备性能达标放行，默认启用后保留整类回退开关一个完整发布周期。
