# 路线图：面向多语种出版级规范的需求重定与实施计划

状态：**生效（2026-12-19 重定；阶段 0–4 多语种出版级核心排版能力已落地实现，当前推进阶段 5 宿主集成、对比台与真机切换）**。各语种排版细则见 [docs/typography-specs.md](typography-specs.md)，仲裁与切换规则见 [GOVERNANCE.md](../GOVERNANCE.md)。

## 1. 核心目标

把 Fushi 里渲染受控内容的 WebView 全部替换为 `fushi-layout`，核心目的是**参照各语言 W3C 排版规范（[JLREQ](https://www.w3.org/TR/jlreq/)、CLREQ、KLREQ、ALREQ、SEALREQ、ILREQ、TLREQ、MLREQ）做出显著超越通用浏览器的出版级显示效果**，同时兼具轻量启动、跨平台确定性与原生宿主交互控制。

1. **规范优先**：文字排版、断行、约物挤压、悬挂载、注音、对齐及字形度量一律优先参照各语言规范实现；旧版为迁就 WebView / Blink `1/64 px` 对照而复刻的浏览器未实现特性与定点舍入怪癖直接归档。
2. **默认开启增强**：第一方界面（阅读器、查词正文、歌词、漫画气泡）与导入的第三方内容（MDX 词典、Yomitan、Anki 卡面模板）**默认开启**多语种规范排版增强，仅在作者 CSS 显式声明关闭（如 `text-spacing: none`、`text-autospace: no-autospace`、`text-spacing-trim: space-all`、`ruby-overhang: none`）时退回。
3. **容器级 Web 兼容**：CSS 容器盒模型（Flex、Grid、Table、块流、定位、层叠）与受控脚本沙箱（`fl_script`）保持标准兼容，确保带样式/脚本的 MDX 词典与 Anki 模板完整渲染。

### 替换范围（Fushi 现有 WebView 使用点）

| 内容 | Fushi 侧入口（相对 `fushi/lib/`） | 宿主盘点文档 |
|---|---|---|
| 查词弹窗、全局查词（含 Yomitan / MDX / 混排） | `src/pages/implementations/dictionary_popup_webview.dart`、`src/lookup/global_lookup_*` | [host-inventory/popup.md](host-inventory/popup.md) |
| 歌词 / 有声书 | `src/pages/implementations/reader_fushi/lyrics.part.dart`、`src/media/audiobook/lyrics_mode_html.dart` | [host-inventory/manga-lyrics.md](host-inventory/manga-lyrics.md) |
| EPUB / 小说阅读器（连续流 + 原生分页） | `src/pages/implementations/reader_fushi/webview.part.dart`、`src/reader/*` | [host-inventory/reader.md](host-inventory/reader.md) |
| Anki / SRS 卡面 | `src/pages/implementations/srs/srs_card_face.dart` | [host-inventory/srs.md](host-inventory/srs.md) |
| 漫画阅读器 OCR 叠加层与小工具页 | `src/media/manga/reader/manga_fushi_page.dart`、样式/字段预览与剪辑导出 | [host-inventory/manga-lyrics.md](host-inventory/manga-lyrics.md) |

范围外：加载任意外部网站的内置浏览器、Web 视频、登录过验证页、无头网页抓取及富文本编辑器继续使用系统 WebView。

---

## 2. 语种推进三梯队

| 梯队 | 覆盖语种与规范 | 核心突破点 |
|---|---|---|
| **第一梯队** | 日文（[JLREQ](https://www.w3.org/TR/jlreq/)）、简繁港台中文（[CLREQ](https://www.w3.org/TR/clreq/)）、中日英混排 | 基本版面（`kihon-hanmen`）与行网格锁定、`cl-01`..`cl-30` 约物间距矩阵、句读悬挂载（`hanging-punctuation`）、含 `<ruby>` 段落级 Knuth-Plass 最优断行、JLREQ §3.8 先追込后追出行调整、熟语 Ruby 与 §3.3.7 禁探汉字铁律、台湾直排注音（声调副栏+轻声顶置）与 `<rtc>` 双侧注音、直排专名号/书名号、纵中横 `hwid`/`twid`/`qwid` 优先、脚本字体协调与 `locl` 字形保真 |
| **第二梯队** | 拉丁 / 西里尔 / 希腊（西文微排版）、韩文（[KLREQ](https://www.w3.org/TR/klreq/)）、阿拉伯 / 波斯 / 乌尔都 / 希伯来（[ALREQ](https://www.w3.org/TR/alreq/) / HLREQ） | 西文 Knuth-Plass 全局断行、`hyphenate-limit-*`、光学边缘对齐、精确轮廓 `skip-ink`；韩文语节断行与助词黏附；阿拉伯 Kashida 基线延展对齐、全音标 Harakat/Niqqud 与 Nastaliq 动态行高保护、**不断连写的字素级墨迹高亮** |
| **第三梯队** | 东南亚无空格文字（SEALREQ：泰 / 老挝 / 高棉 / 缅甸）、南亚婆罗米系（ILREQ）、藏文（TLREQ）、传统蒙古文（MLREQ） | 婆罗米系 **Akshara 音节簇**一等原子化（断行、字距、首字下沉、着重号、选区）；东南亚音节簇防拆断与多层叠音符防裁切；藏文 `tsek`/`shad` 行末规则；传统蒙古文 `vertical-lr` 中脊线与 `NNBS`/`MVS` 变形 |

---

## 3. 分阶段实施计划

### 阶段 0：治理重定、高精度量底座与旧版像素包袱归档（已落地实现）
- **G0-1 文档与规范基准重定（已落地实现）**：重写 `GOVERNANCE.md`、`CLAUDE.md`、`CONTRIBUTING.md`、`README.md`、`docs/conformance.md`、`docs/scripts.md`，新建 [docs/typography-specs.md](typography-specs.md)，确立语言规范第一权威与第三方内容默认开启规则。
- **G0-2 精确字形度量后端（`GlyphMetricsBackend::Exact`，已落地实现）**：引擎默认度量已切换为 IEEE 754 双精度精确线性度量；解除 `text-emphasis`（精确 `0.5em`）与 `ruby-overhang` 的整像素半字号截断，归档旧版 Blink 文字怪癖断言。
- **G0-3 冻结凑浏览器像素方向（已落地实现）**：冻结 `fl_aaa`、`fl_blur`、`glibc_mathf` 等仅用于复刻 Chrome Skia 光栅末位误差的扩展，既有代码只按画面正确性与性能维护。

### 阶段 1：高精屏幕渲染与多语混排字体协调底座（核心能力已落地实现）
- **R1-1 脚本感知字体分派与度量协调（已落地实现）**：已落地按 Unicode Script 路由与跨字体 `x-height` 视觉谐调（`fonts.rs` `x_height_ratio` 协调缩放）及多基线对齐。
- **R1-2 语言标签透传与可变字体 `opsz`（已落地实现）**：已落地 `DomTree::set_default_lang` / `effective_lang`、引擎无破坏加法入口 `fl_engine::render_html_with_lang`、命令行 `--lang <bcp47>`、宿主 `View.default_lang` / JSON `Settings.default_lang` 透传（不覆盖显式 `lang`）以及可变字体光学字号轴 `opsz` 自动绑定（`font_match.rs`）。
- **R1-3 线性光空间文本抗锯齿与笔画浓度补偿（已落地实现）**：已在 `glyph_mask.rs` 与 `painter.rs` 落地 `Platform::Publication`（`Exact` 后端默认启用），采用 sRGB 2.4 线性光纯灰阶抗锯齿渲染、无微调线性轮廓与明暗主题笔画浓度补偿，消除横向 RGB 彩边。
- **R1-4 整形库升级评估** 已完成[锁定语料的并行对照](shaping-evaluation.md)。5 个竖排样本存在位置差异，保留当前实现。

### 阶段 2：第一梯队 —— JLREQ & CLREQ 出版级排版攻坚（已落地实现）
- **T2-1 基本版面（`kihon-hanmen`）与行网格（`line_grid.rs`，已落地实现）**：落地 `compute_kihon_hanmen` 与 CSS `line-grid` / `line-snap` 行网格锁定，标准 `<ruby>` 与混排西文落入预设行间不撑裂行距。
- **T2-2 JLREQ / CLREQ 完整约物引擎（已落地实现）**：落地 JLREQ 17 类约物与正文分类（`cl-01`..`cl-27`）、连续约物挤压与折行行首括弧字取、开放并默认接入 `hanging-punctuation` 与 `text-spacing`，精细化 `text-autospace` 弹性空隙与约物消重。
- **T2-3 含 `<ruby>` 段落级 Knuth-Plass 最优断行与 §3.8 优先级行调整（已落地实现）**：解除「遇 `<ruby>` 禁用打分断行」与行数上限，落地全段 Knuth-Plass 动态规划断行器及 JLREQ §3.8 分级两端对齐（保护 `cl-08` 不可分割对）。
- **T2-4 专业级 Ruby、台式直排注音与纵中横（已落地实现）**：落地 JLREQ §3.3.7 字符类别感知探出（**严禁探入相邻汉字**）、熟语注音（Jukugo Ruby）跨汉字协同调整、`<rtc>` 双侧注音、CLREQ 台湾直排注音符号（Bopomofo 专列 + 声调副列 + 轻声顶置）、着重号与 `<ruby>` 同侧自动分层避让，以及纵中横 `text-combine-upright: all` 与 `digits 2..4` 自动连续数字纵中横（`hwid`/`twid`/`qwid` 专用窄字形优先）。

### 阶段 3：第二梯队 —— 西文微排版、韩文（KLREQ）与阿拉伯文（ALREQ）（已落地实现）
- **T3-1 西文微排版（已落地实现）**：落地 Knuth-Plass 全局最优断行、`hyphenate-limit-chars` / `hyphenate-limit-lines` / `hyphenate-limit-last`、西文行首尾引号与连字符光学边缘悬挂、轮廓级 `skip-ink` 以及语言敏感大小写映射（含土耳其语 `i/İ`、希腊语词尾 `ς`/大写去重音、荷兰语 `IJ` 与立陶宛语 `lt`）。
- **T3-2 韩文 KLREQ（已落地实现）**：落地语节断行、助词与闭括弧黏附及横竖排标点适配。
- **T3-3 阿拉伯 / RTL 书法排版（已落地实现）**：落地 ALREQ 阿拉伯语 Kashida 书法拉伸对齐（`akshara.rs` 选点 + 行内无缝基线延展，规避 Lam-Alef 合字）、密集附标/叠音符动态行高防裁切及 `fl_host` 覆盖层（`overlay.rs`）**不断连写的字素/合字子簇无损高亮**。

### 阶段 4：第三梯队 —— 东南亚（SEALREQ）、婆罗米系（ILREQ）与藏蒙（TLREQ / MLREQ）（已落地实现）
- **T4-1 婆罗米系 Akshara 原子化（已落地实现）**：在 `akshara.rs` 与 `grapheme.rs` 统一以正字法音节簇保护断行、字距（`letter-spacing`）、`::first-letter` / `initial-letter`、着重号与宿主光标选区，绝不拆裂复合音节。
- **T4-2 东南亚无空格文字加固（已落地实现）**：落地泰/老挝/高棉/缅甸正字法音节簇防拆断守卫、字距保护、SEALREQ 两端对齐短语空格保护（避免短语分隔空格过度拉伸破坏断句）与多层上下叠音符防裁切。
- **T4-3 藏文与传统蒙古文（已落地实现）**：落地 TLREQ 藏文 `tsek` 音节断行、`tsheg bstar` 与行末 `shad` 保护；落地 MLREQ 传统蒙古文 `vertical-lr` 中脊线与 `U+202F (NNBS)` / `U+180E (MVS)` / `FVS` 断行与字距保护。

### 阶段 5：宿主能力补齐、视觉对比台与 Fushi 逐类切换（与阶段 3–4 并行）
- **H 泳道（宿主会话与 Flutter 绑定；宿主排版配置与交互同步排版/C ABI 闭环已落地）**：完成 `fl_host`（[host-api.md](host-api.md)）、`fl_ffi` C ABI（#145 评审边界）、`bindings/flutter` 上屏、宿主资源回调、全平台设备字体回退、实时动画时钟与无障碍语义树；已向宿主落地暴露并全链路闭环 `default_lang` 与四项出版级排版配置——基本版面网格（`kihon_hanmen`）、行首尾悬挂标点（`hanging_punctuation`）、混排字体视觉尺度协调（`harmonize_fonts`）与标点制度（`punctuation_style`），同步覆盖连续视图、原生分页、交互脚本同步排版（`EngineLayout` 注入与 `getComputedStyle` 序列化，消除 JS 几何/样式漂移）、`fl_ffi` C ABI 透传与 `InvalidView` 校验，以及 Flutter `FlSettings` 值语义（`copyWith`/`==`/`hashCode`）与 `FlSpineReader` 值相等会话复用。
- **X / S 泳道（真实语料 CSS、XHTML 与脚本 DOM 长尾，EPUB 3 与四格式词典实测补齐已落地）**：已基于 W3C EPUB 3 官方测试集、真实多语种 EPUB 书库及 MDX / Yomitan / DSL / StarDict 四格式词典语料完成实测对齐——落地 XHTML `xml:lang` 语种继承与非空元素自闭合标签（`<a id="..."/>` 等）无损规范化、沙箱内联 `<svg><image>` 封面/插图位图光栅化、EPUB 3 `-epub-*` / `-webkit-*` 排版前缀属性族（`writing-mode`、`text-orientation`、`line-break`、`word-break`、`hyphens`、`text-align-last`、`text-underline-position`、`text-combine-horizontal` / `text-combine`、`text-emphasis*`、`ruby-position`）、`text-transform: full-width | -epub-fullwidth | full-size-kana`、`text-justify: inter-ideograph`、`column-span` / `-webkit-column-span`、四边百分比 `margin` / `padding` 盒模型与 `@supports` 多值 `border-color` / `table-layout: auto`，以及静态包 `Endpoint` `load` / `load_resilient` 子目录 `entry` 资源解析与宿主多格式集成回归套件 [`crates/fl_host/tests/epub_and_dict_integration.rs`](../crates/fl_host/tests/epub_and_dict_integration.rs)。
- **C 泳道（并排对比与生产切换；V2 基准与对比工作台已落地）**：已落地多语种排版美学量化 V2 基准套件 [`crates/fl_engine/tests/typography_v2_benchmark.rs`](../crates/fl_engine/tests/typography_v2_benchmark.rs) 与零依赖单文件并排视觉诊断对比工作台 [`tools/typography_workbench.mjs`](../tools/typography_workbench.mjs)（配套单测 [`tools/typography_workbench.test.mjs`](../tools/typography_workbench.test.mjs)，同屏对比归档基线 vs `fushi-layout` 出版级模式，内置行网格基线辅助线、字距拉伸热力图与 Ruby 探出/悬挂标点边界框 SVG 叠加层开关）；后续按 **查词弹窗 → 歌词/有声书 → 阅读器（连续流 → 原生分页）→ Anki 卡面 → 漫画叠加层/小工具** 依次完成 V1–V4 与真机验收切换。

---

## 4. 验收体系（V1–V4 + 宿主真机门禁）

| 维度 | 内容 | 门禁要求 |
|---|---|---|
| **V1 · 规范不变量** | 编码 `*LREQ` 规范条款的自动化几何与结构断言（`crates/fl_engine/tests/typography_specs.rs`：正文零遗漏、禁则零违规、Ruby 零汉字探入、约物间距精确、行格对齐、Akshara 零劈裂、连写高亮零断连） | 目标语种 100% 通过 |
| **V2 · 排版美学量化超越** | 真实书籍、词典与多语压力语料上的行距方差、行尾余白平方和、字距拉伸峰值、连续断字阶梯数、词间空白膨胀比与 Akshara 拆裂率（基准套件 `crates/fl_engine/tests/typography_v2_benchmark.rs` + 并排对比工作台 `tools/typography_workbench.mjs`） | 量化指标全面优于归档 WebView 基线 |
| **V3 · 容器兼容与自绘 Reftest** | CSS 容器盒模型几何回归 + 规范等价参考页引擎自绘比对 | 关键回归清单零回退 |
| **V4 · 跨平台逐字节确定性** | 八路构建（Linux / Windows / macOS / Android 各架构）同输入输出摘要 | 100% 逐字节一致 |
| **宿主真机验收** | Flutter 真机最终画面走查、核心交互与旧书签存档兼容、脚本沙箱安全、P50/P95 性能与内存预算 | 无严重缺陷，性能不劣于 WebView |
