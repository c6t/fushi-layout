# fushi-layout

**A native HTML/CSS typesetting & layout engine in Rust, built for publication-grade display quality across scripts according to W3C international layout specifications ([JLREQ](https://www.w3.org/TR/jlreq/), CLREQ, KLREQ, ALREQ, and more).**

It takes controlled HTML and CSS (reader pages, dictionary entries, lyrics, SRS cards) and typesets them with precision metrics, multi-script typography rules, line breaking, shaping, bidi, vertical writing, and ruby—delivering better display quality than a general-purpose WebView while staying deterministic across platforms.

## 项目进度 Progress

**需求重定（2026-12-19）**：替换 WebView 的核心目标升级为**参照各语言 W3C 排版规范做出超越通用浏览器的显示效果**（详见[多语种排版规范设计](docs/typography-specs.md)、[路线图](docs/roadmap.md)与[治理规则](GOVERNANCE.md)）。文字排版与度量优先遵循语言规范（默认启用 `Exact` 双精度精确字形度量与规范排版增强，导入的 MDX 词典与 Anki 模板同样默认开启）；旧版为迁就 Blink `1/64 px` 对照而复刻的浏览器文字怪癖已归档。下方保留历史浏览器对照快照与语料诊断表备查。

**总体交付进度　0/6 类内容通过切换验收**　·　2026-12-19 快照

2026-12-19 已批准[路线图](docs/roadmap.md)与[D1–D7 治理裁定](docs/roadmap-governance.md)，[切换门槛](GOVERNANCE.md#切换门槛)按六类内容分别以 **Q0 = 100%、Q1 ≥ 95%、Q2 保留逐格只升不降、Q3 真机 Flutter 最终帧无阻断缺陷** 及交互/无障碍/沙箱/同设备性能验收。下表由 [`tools/scoreboard.mjs`](tools/scoreboard.mjs) 维护（破折号表示未验证），另见[旧宿主测试记录](docs/host-inventory/baseline.md)、[Windows 核心矩阵对比](docs/roadmap-validation.md)和[性能与设备验收缺口](docs/performance.md)。

<!-- fl-corpus:start -->
| 内容 | 文档 | 可见文本一致 | Q1 几何候选 | Q1 含断点 | Q2 | 证据缺口 |
|---|---:|---:|---:|---:|---:|---|
| 查词与混排弹窗 | 3 | 3/3 | 3/3 | — | 3/3 | 运行时、Q3、交互、性能待测，3 份 Q1 未验证 |
| 歌词与有声书 | — | — | — | — | — | 未验证 |
| 阅读器 | — | — | — | — | — | 未验证 |
| Anki / SRS | — | — | — | — | — | 未验证 |
| 漫画叠加层 | — | — | — | — | — | 未验证 |
| 小工具 | — | — | — | — | — | 未验证 |
<!-- fl-corpus:end -->

### 工程对照与历史矩阵快照

**Q2（严格 L1 1/64 px）逐格基线已全部达标**：截至主线 [`b4cf7a7`](https://github.com/hajisensai/fushi-layout/tree/b4cf7a7dbca6cc71c6bc7c8756aef42729d2d705)（2026-12-17，PR #222/#223 合入后），[`conformance/ratchet.json`](conformance/ratchet.json) 全部 **170/170 格（1407/1407 项 L1 检查）** 已 100% 通过，Linux 核心矩阵四个 L1 跟踪工单已清零。

| 主线 L1（Q2）基线（`b4cf7a7`） | L1 全过格子 | 进度 | 距目标还差 |
|---|---:|---|---|
| [T0 · 8 种界面文字](docs/scripts.md) | 83/83 | `██████████` 100% | 0 格 |
| ↳ 其中东亚排版（日、中、韩） | 49/49 | `██████████` 100% | 0 格 |
| [T1 · 18 种扩展文字](https://github.com/hajisensai/fushi-layout/issues/99) | 40/40 | `██████████` 100% | 0 格 |
| [词典 · 4 种格式](docs/dictionaries.md) | 47/47 | `██████████` 100% | 0 格 |
| **合计** | **170/170** | `██████████` **100%** | **0 格（1407/1407 项通过）** |

下表保留既有全量 L1 / L2 / L3 历史快照（2026-12-15 `abb9f71` / 2026-12-12 30 组 Windows 矩阵），供诊断对照；L2 CPU 绘制不能代替 Q3 真机 Flutter 最终画面验收。

| 验证层级（历史快照） | 主线 [`abb9f71`](https://github.com/hajisensai/fushi-layout/tree/abb9f71815f6d3f20e5aa44eb95b16fc7d4a097f) · 核心 3 组 | Windows Skia · 30 组 | tiny-skia · 30 组 |
|---|---|---:|---:|
| L1 · 布局几何 | 1619/1713（94.5%） | 3000/3000（100%） | 3000/3000（100%） |
| L2 · 整帧像素 | 749/1713（43.7%），Flutter 最终画面待验收 | 3000/3000（100%） | 41/3000（1.4%） |
| L3 · 原始 WPT | 92/99（92.9%） | 958/990（96.8%） | 958/990（96.8%） |
| **三层检查合计** | **2460/3525（69.8%）** | **6958/6990（99.5%）** | **3999/6990（57.2%）** |

主线列取自 [`c83a6c9`](https://github.com/hajisensai/fushi-layout/commit/c83a6c9688f6eab07db4c834cff7c7738f32ed41)（2026-12-15）：Chrome for Testing 158、Linux、tiny-skia、核心矩阵 3 组；右两列取自 [#85](https://github.com/hajisensai/fushi-layout/pull/85) 在 Windows 上跑的 [30 组矩阵](crates/fl_engine/README.md)（2026-12-12）。

### 认领与历史工作记录

**23 个格子有认领记录，均已有相关 PR 合入**。[参与认领 →](CONTRIBUTING.md)

<details>
<summary>展开查看历史认领人、已合并的工作（2026-12-15 归档记录）</summary>

按下列 issue 中明确认领的格子去重，同一格的多次修复只计一次。认领记录包含已交付的子任务，接手前请查看对应讨论。

| 讨论 | 认领人及相关工作（链接指向已合并 PR） | L1 全过 | 仍有差异的特性 |
|---|---|---:|---|
| [拉丁 #9](https://github.com/hajisensai/fushi-layout/issues/9) | Hanwill-3139 [大小写](https://github.com/hajisensai/fushi-layout/pull/73)<br>jiongzzzz214-spec [文本装饰](https://github.com/hajisensai/fushi-layout/pull/83)、[断行](https://github.com/hajisensai/fushi-layout/pull/88) | 16/20 | `line-break`、`hyphens`、`text-wrap-balance`、`font-matching` |
| [西里尔 #10](https://github.com/hajisensai/fushi-layout/issues/10) | Hanwill-3139 [组合符](https://github.com/hajisensai/fushi-layout/pull/77)<br>jiongzzzz214-spec [文本装饰](https://github.com/hajisensai/fushi-layout/pull/82) | 3/4 | `hyphens` |
| [阿拉伯 #11](https://github.com/hajisensai/fushi-layout/issues/11) | Hanwill-3139 [附标](https://github.com/hajisensai/fushi-layout/pull/93)、[双向排版](https://github.com/hajisensai/fushi-layout/pull/95)<br>jiongzzzz214-spec [两端对齐](https://github.com/hajisensai/fushi-layout/pull/90) | 7/7 | — |
| [泰文 #12](https://github.com/hajisensai/fushi-layout/issues/12) | Hanwill-3139 [词典断行](https://github.com/hajisensai/fushi-layout/pull/86) | 3/3 | — |
| [日文 #13](https://github.com/hajisensai/fushi-layout/issues/13) | Hanwill-3139 [横排](https://github.com/hajisensai/fushi-layout/pull/68)、[纵中横](https://github.com/hajisensai/fushi-layout/pull/74)、[注音](https://github.com/hajisensai/fushi-layout/pull/72)<br>jiongzzzz214-spec [着重号](https://github.com/hajisensai/fushi-layout/pull/89)、[竖排注音](https://github.com/hajisensai/fushi-layout/pull/92)、[标点挤压](https://github.com/hajisensai/fushi-layout/pull/98) | 13/23 | `horizontal`、`vertical`、`vertical-ruby`、`punctuation-trim`、`text-wrap-balance`、`orthogonal-max-inline-size`、`line-edge-trim`、`text-autospace`、`text-align-justify`、`opentype-features` |
| [简中 #14](https://github.com/hajisensai/fushi-layout/issues/14) | zitons [禁则](https://github.com/hajisensai/fushi-layout/pull/40)<br>Hanwill-3139 [字体回退](https://github.com/hajisensai/fushi-layout/pull/75)<br>jiongzzzz214-spec [竖排](https://github.com/hajisensai/fushi-layout/pull/84)、[注音](https://github.com/hajisensai/fushi-layout/pull/94) | 7/10 | `line-edge-trim`、`text-autospace`、`text-align-justify` |
| [繁中 #15](https://github.com/hajisensai/fushi-layout/issues/15) | jiongzzzz214-spec [注音](https://github.com/hajisensai/fushi-layout/pull/97) | 7/10 | `line-edge-trim`、`text-autospace`、`text-align-justify` |
| [韩文 #16](https://github.com/hajisensai/fushi-layout/issues/16) | Hanwill-3139 [字体回退](https://github.com/hajisensai/fushi-layout/pull/76) | 6/6 | — |
| [T1 #99](https://github.com/hajisensai/fushi-layout/issues/99) | samutw [希腊文大小写](https://github.com/hajisensai/fushi-layout/pull/102) | 31/40 | 高棉文、老挝文、缅文、藏文各 1 格，蒙古文 2 格，Emoji 3 格 |
| [词典 #6](https://github.com/hajisensai/fushi-layout/issues/6) | jiongzzzz214-spec [MDX 网页字体语料](https://github.com/hajisensai/fushi-layout/pull/80) | 46/47 | MDX `dom-api` |

</details>

## Why

A WebView is a general-purpose browser burdened by legacy web-compatibility compromises. Replacing WebView for controlled content (books, dictionary entries, lyrics, flashcard templates) serves two goals—**dramatically better typographic display quality** and **lean, predictable host integration**:

- **Publication-grade typography browsers omit:** full W3C [JLREQ](https://www.w3.org/TR/jlreq/) / [CLREQ](https://www.w3.org/TR/clreq/) punctuation spacing matrices, `hanging-punctuation`, `kihon-hanmen` line-grid locking, paragraph-optimal Knuth-Plass line breaking that works *with* `<ruby>`, ruby overhang that never intrudes onto adjacent Kanji, Bopomofo tone columns, Arabic Kashida & non-destructive cluster highlights, and Indic Akshara integrity;
- **Exact, deterministic metrics & crisp glyph blending:** IEEE 754 exact glyph scaling (`GlyphMetricsBackend::Exact`) without FreeType/Blink fixed-point truncation drift, identical layout across Linux / Windows / macOS / Android / iOS, and gamma-correct text blending across light, dark, and sepia themes;
- **No browser-process boundary pain:** fast first paint, lower memory, direct hit-testing/selection/overlays from the host UI, and inspectable layout trees.

This engine is for content you control (including imported dictionaries and card templates, where typographic enhancements are enabled by default unless explicitly turned off by author CSS). Arbitrary websites still belong in a full browser engine.

## Goals

- **Specification-first multilingual typesetting.** Tier A focuses on Japanese ([JLREQ](https://www.w3.org/TR/jlreq/)), Simplified/Traditional/HK/TW Chinese ([CLREQ](https://www.w3.org/TR/clreq/)), and CJK-Western mixed composition; Tier B covers Western micro-typography (Latin/Cyrillic/Greek), Korean ([KLREQ](https://www.w3.org/TR/klreq/)), and Arabic/Persian/Urdu/Hebrew ([ALREQ](https://www.w3.org/TR/alreq/)); Tier C covers Southeast Asian (SEALREQ), Indic Akshara scripts (ILREQ), Tibetan (TLREQ), and traditional Mongolian (MLREQ). See [docs/typography-specs.md](docs/typography-specs.md).
- **East Asian book typography done right.** `kihon-hanmen` grid alignment, `writing-mode: vertical-rl`, mono/group/jukugo ruby, Bopomofo vertical tone placement, kinsoku, `cl-01`..`cl-30` yakumono compression, hanging punctuation, priority-ordered line adjustment, and OpenType-first tate-chū-yoko.
- **Real-world dictionary & card content.** Entries from MDX/MDD, Yomitan, DSL, StarDict, and Anki templates render with full CSS container compatibility and default-on typographic enhancements, plus a sandboxed QuickJS DOM subset for trusted/controlled scripts.

## How quality & correctness are measured

Verification is automated across four complementary layers rather than blindly copying browser quirks:

| Layer | What is verified | Pass condition |
|---|---|---|
| V1 spec invariants | encoded `*LREQ` & CSS typography rules (zero kinsoku violations, zero ruby-on-Kanji overhang, exact yakumono fractions, line-grid lock, Akshara integrity) | 100% invariant pass |
| V2 typographic quality | quantitative paragraph metrics on real books & dictionaries (line-gap variance, stretch peaks, hyphen ladders, widows/orphans) | outperforms WebView baseline |
| V3 container & reftests | CSS box/flex/grid/table geometry guards + self-rendered specification reftests | zero regressions |
| V4 determinism | 8-way cross-platform layout, display frame, and raster digests | byte-for-byte identical |

Fonts are pinned and hash-checked for reproducible tests. Historical browser comparison tools (`fl-conformance diff` / `pixel-diff`) remain available for CSS container diagnostics. Details: [docs/typography-specs.md](docs/typography-specs.md), [GOVERNANCE.md](GOVERNANCE.md#切换门槛), and [docs/conformance.md](docs/conformance.md).

## Status

HTML parsing, style, shaping, layout and CPU painting run end to end. The [versioned display frame](docs/display.md) and the `fl-tree/2` conformance export share a layout pass. The offline dictionary harness can run scripts in [fl_script](crates/fl_script/README.md). See [engine verification](crates/fl_engine/README.md) for the full matrix, optional Windows renderer and remaining limitations. [WPT diagnostic runs](conformance/corpus/wpt/isolate_reftests.md) are reported separately. See [project progress](#项目进度-progress) for the current L1 baseline and separate L2 and L3 results.

## Quick start

Requires Rust 1.85+, Node 22+, and Chrome or Edge.

```sh
cargo test                                         # engine and harness tests, coverage guards
node conformance/fonts/fetch_fonts.mjs             # download pinned fonts (sha256-checked)
node conformance/reference/extract.mjs             # build reference dumps with local Chrome/Edge
cargo run -p fl_engine -- page.html --out actual.json
cargo run -p fl_conformance -- diff reference.json actual.json
```

`fl-conformance batch` runs the whole corpus across the matrix; run `fl-conformance --help` for every subcommand.

## Documentation

- [docs/typography-specs.md](docs/typography-specs.md): multilingual publication typography specifications (JLREQ, CLREQ, KLREQ, ALREQ, etc.)
- [docs/roadmap.md](docs/roadmap.md): phased implementation roadmap and language tiers
- [docs/architecture.md](docs/architecture.md): engine design and crate layout
- [docs/conformance.md](docs/conformance.md): verification layers, cross-platform determinism, and diagnostic harnesses
- [docs/scripts.md](docs/scripts.md): script tiers and per-language typographic targets
- [docs/dictionaries.md](docs/dictionaries.md): dictionary formats and capabilities
- [docs/matrix-injection.md](docs/matrix-injection.md), [docs/interaction-steps.md](docs/interaction-steps.md): how test variants and scripted interactions are defined

## Contributing

Pick a script or a feature, claim the issue, and fix things one class at a time. See [CONTRIBUTING.md](CONTRIBUTING.md) and [GOVERNANCE.md](GOVERNANCE.md). Issues and PRs in English or Chinese are both welcome.

## License

fushi-layout's own code is MPL-2.0. See [LICENSE](LICENSE).

Third-party code and data keep their original licenses:

- The crates vendored under `third_party/*` keep their upstream licenses; the `LICENSE*` files and `Cargo.toml` in each directory are authoritative. kurbo, resvg, svgtypes and usvg are MIT OR Apache-2.0; pxfm is BSD-3-Clause OR Apache-2.0; tiny-skia and tiny-skia-path are BSD-3-Clause; rquickjs-sys is MIT.
- rquickjs-sys bundles QuickJS-ng (MIT, `third_party/rquickjs-sys/quickjs/LICENSE`). Its `src/det_math.rs` ports math code from V8's `src/base/ieee754.cc` (V8 BSD-3-Clause, plus the Sun fdlibm notice that file carries). Its `src/glibc_tanh.rs` ports fdlibm `s_tanh.c` / `s_expm1.c` as shipped in glibc 2.43, under the Sun fdlibm notice, including Naohiko Shimizu's 1997 modification.
- Dictionary data embedded in the engine is covered by the `LICENSE` / `LICENSE.*` files in each `crates/fl_engine/data/*` directory. The word-break dictionaries `thai`, `lao`, `burmese` and `khmer` are Unicode-3.0 (ICU). The hyphenation dictionaries compiled in by default (`crates/fl_engine/data/hyphenation`, taken from Chromium) are per language MIT (de-1996, es, fr, it), Unicode-DFS-2015 (en-gb), FSFAP (en-us), BSD-3-Clause OR CC-BY-3.0 (nl) and BSD-3-Clause (pt). The Russian hyphenation dictionary (`crates/fl_engine/data/hyphenation-ru`) is LGPL-2.1 and is only compiled in with the `hyphenation-lgpl` cargo feature (off by default); without it the same file can be supplied at run time with `--hyphen-data`.
- Code ported from upstream projects keeps the upstream notices, and the crate `license` fields say so. `crates/fl_blur` ports Skia's blur code (BSD-3-Clause, `crates/fl_blur/LICENSE-SKIA`); its `glibc_mathf.rs` ports single-precision `powf` / `sinf` / `cosf` / `expf` / `log2f` from Arm optimized-routines (MIT OR Apache-2.0 WITH LLVM-exception, used under MIT, `crates/fl_blur/LICENSE-ARM-OPTIMIZED-ROUTINES`). `crates/fl_aaa` ports Skia's path rasterizer, stroker and dasher (BSD-3-Clause, `crates/fl_aaa/LICENSE-SKIA`). `crates/fl_engine` ports color, easing, image sampling, bitmap drawing, border and gradient code from Chromium / Blink 158 (Chromium BSD-3-Clause, `crates/fl_engine/LICENSE-CHROMIUM`; a few Blink files carry Apple / Adobe BSD-2-Clause or Google BSD-3-Clause headers, reproduced in `crates/fl_engine/LICENSE-BLINK-FILE-HEADERS`) and from Skia (`crates/fl_engine/LICENSE-SKIA`). Its JPEG decoder ports libjpeg-turbo (IJG license, `crates/fl_engine/LICENSE-IJG`; this software is based in part on the work of the Independent JPEG Group) and its WebP decoder ports libwebp (BSD-3-Clause, `crates/fl_engine/LICENSE-LIBWEBP`). `crates/fl_script/src/dom_shim.js` ports QuickJS-ng's `js_Date_parse` (MIT). The ported files and upstream revisions are listed in section 4 of THIRD_PARTY_NOTICES.

[THIRD_PARTY_NOTICES](THIRD_PARTY_NOTICES) lists every crate linked into the engine binary, including the extra crates of the optional `windows-skia` feature, with its version, SPDX license, copyright lines and full license text. Regenerate it with `node tools/third_party_notices.mjs` after dependency changes. The test fonts are under OFL-1.1. They are downloaded by script, are not stored in the repo, and are not part of the binary.

## 中文简介

用 Rust 编写的原生 HTML/CSS 多语种出版级排版引擎。替换 WebView 的核心目的是参照 W3C 各语种排版规范（日文 [JLREQ](https://www.w3.org/TR/jlreq/)、中文 [CLREQ](https://www.w3.org/TR/clreq/)、韩文 KLREQ、阿拉伯文 ALREQ 等）做出超越通用浏览器的显示效果——涵盖精确浮点字形度量、基本版面行网格、约物精细挤压与悬挂载、含注音段落全局最优断行、不探入相邻汉字的 Ruby 与台式直排注音、多语混排字体协调及跨平台逐字节确定性渲染，并对导入的词典与卡片模板默认启用规范增强。规范蓝图与路线图见 [docs/typography-specs.md](docs/typography-specs.md) 与 [docs/roadmap.md](docs/roadmap.md)。本项目代码以 MPL-2.0 发布；`third_party/*` 下内置的 crate（含 QuickJS-ng 及移植自 V8 / fdlibm 的数学代码）、`crates/fl_blur` / `crates/fl_aaa` / `crates/fl_engine` 里移植自 Skia、Chromium / Blink 与 Arm optimized-routines 的代码，以及 `crates/fl_engine/data/*` 下的词典数据各自保留原许可（默认编入的断字词典为 MIT / Unicode-DFS-2015 / FSFAP / BSD-3-Clause 等，LGPL-2.1 的俄语断字词典只在开启 `hyphenation-lgpl` feature 时编入），汇总见 [THIRD_PARTY_NOTICES](THIRD_PARTY_NOTICES)。

---

Built first for [Fushi](https://github.com/hajisensai/Fushi), an immersion language-learning suite, with the goal of replacing the WebViews used for reading and dictionary lookup once conformance is verified.
