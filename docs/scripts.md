# 文字与特性

唯一登记源是 [conformance/scripts.toml](../conformance/scripts.toml)，本页说明文字分级与各语种排版规范对标方向；完整规范设计见 [docs/typography-specs.md](typography-specs.md)。

## 语种推进三梯队与文字分级

`scripts.toml` 按 Fushi 界面覆盖分为 `tier = 0`（8 种核心界面文字）与 `tier = 1`（18 种扩展主要文字）；排版规范攻坚按以下三个梯队推进：

### 第一梯队：东亚出版级排版与中日英混排
- **`japanese`（`ja`，[W3C JLREQ](https://www.w3.org/TR/jlreq/)）**：基本版面（`kihon-hanmen`）与行网格锁定、`writing-mode: vertical-rl`、`text-orientation`、`sideways-rl / sideways-lr`、单字/群组/熟语 Ruby 与字符类别感知探出（严禁探入汉字）、严格/宽松禁则、`cl-01`..`cl-30` 约物连续挤压、行首括弧字取、行末句读悬挂载（`hanging-punctuation`）、纵中横（优先 `hwid`/`twid`/`qwid`）、圈点（精确 `0.5em` 字号并与同侧 Ruby 自动分层避让）、东亚字形变体（`font-variant-east-asian`）、和欧弹性空隙、含 `<ruby>` 段落级 Knuth-Plass 最优断行与 §3.8 优先级行调整。
- **`han-simplified`（`zh-CN`，[W3C CLREQ](https://www.w3.org/TR/clreq/)）**：横竖排、左下/右上区域标点与 `locl` 字形、开明/全身制标点挤压与行末句读悬挂、拼音注音与 `<rtc>` 双侧注音、直排专名号/波浪书名号、连贯破折号与省略号、中西文弹性间距（盘古之白）、优先级两端对齐。
- **`han-traditional`（`zh-HK` / `zh-TW`，[W3C CLREQ](https://www.w3.org/TR/clreq/)）**：横竖排、全身居中标点与直角引号嵌套挤压、台湾直排注音符号（Bopomofo 右侧拼合专栏 + 声调副栏 + 轻声顶置）与粤拼注音、禁则、中西文弹性间距、优先级两端对齐。

### 第二梯队：西文微排版、韩文与阿拉伯 / RTL 文字
- **`latin`（`en de es fr id it nl pt-BR tr vi`）、`cyrillic`（`ru`）、`greek`**：Knuth-Plass 全局最优断行、按语种自动断字与 `hyphenate-limit-*` 约束、光学边缘对齐（Optical Margin Alignment）、越南语叠加声调、土耳其语/希腊语语言敏感大小写、OpenType 特性（连字 / 小型大写 / 数字样式 / `opsz`）、精细字形轮廓 `text-decoration-skip-ink`。
- **`hangul`（`ko`，[W3C KLREQ](https://www.w3.org/TR/klreq/)）**：语节（어절）断行与助词黏附、汉谚混排间距、横竖排标点适配、谚文音节块装饰线避让。
- **`arabic`（`ar`，[W3C ALREQ](https://www.w3.org/TR/alreq/)）、`persian-urdu`（含 Nastaliq）、`hebrew`（HLREQ）**：UBA（UAX #9）与 `unicode-bidi`、连写整形、Kashida（Tatweel）书法基线延展对齐、密集元音附标（Harakat / Niqqud）与 Nastaliq 斜向字群动态行高保护及下划线避让、阿拉伯-印度数字混排、**不断连写的字素簇墨迹高亮**。

### 第三梯队：东南亚、南亚婆罗米系与藏蒙文字
- **`thai`、`lao`、`khmer`、`myanmar`（SEALREQ）**：ICU 词典断词 + 正字法音节簇防拆断守卫、多层上下叠元音/声调与下标辅音墨迹防裁切、保护短语空格的两端对齐。
- **`devanagari`、`bengali`、`tamil`、`telugu`、`gujarati`、`sinhala`（ILREQ）**：**Akshara（正字法音节簇）** 一等原子化（断行、字距、`initial-letter` 首字下沉、着重号、光标选区绝不拆裂半辅音连写簇）。
- **`tibetan`（TLREQ）**：音节隔点 `tsek`（`་`）断行、行末 `shad`（`།` / `༎`）折叠与下加字堆叠保护。
- **`mongolian`（MLREQ）**：`writing-mode: vertical-lr` 竖排中脊线（Nirugu）对齐、`U+202F (NNBS)` 格助词粘连与 `U+180E (MVS)` 变形。
- **`armenian`、`georgian`、`ethiopic`、`emoji`**：各文字断行、连字符、ZWJ 序列、变体选择符与彩色字形度量。

### 表情呈现与变体选择符

[CSS Fonts 4 §9.3](https://www.w3.org/TR/css-fonts-4/#font-variant-emoji-prop) 只允许对 [Unicode 表情变体序列](https://www.unicode.org/Public/17.0.0/ucd/emoji/emoji-variation-sequences.txt) 列出的基字设置默认呈现。`normal` 保留字体栈的原有选择。`text` 与 `emoji` 分别按 VS15 和 VS16 选择，`unicode` 使用 [Emoji_Presentation](https://www.unicode.org/Public/17.0.0/ucd/emoji/emoji-data.txt) 的默认值。作者写出的 VS15 和 VS16 逐基字优先。没有符合呈现要求的字体时仍选用能绘制该簇的字体。

- 字体回退和 OpenType 整形均考虑呈现选择。优先接受 cmap format 14 明确支持的变体，否则按字体的彩色表判断。动态样式、分行、分页、竖排、纵中横、注音、控件和列表标记使用相同的选择。临时插入的选择符不进入 DOM，局部特性边界和整形簇索引按原文换算。
- `tools/emoji_presentation.py` 校验两份 Unicode 17.0 文件的 SHA-256，从 371 个基字生成区间，其中 152 个默认表情呈现。下载这两份文件到同一目录，在仓库根目录执行 `python3 tools/emoji_presentation.py <目录> --check` 可核对区间表。许可在 `crates/fl_engine/data/emoji/LICENSE`。
- `tools/emoji_test_font.py` 生成原创的三档字宽测试字体。运行 `cargo test -p fl_engine --test emoji_presentation` 可离线检查，取得锁定字体后追加 `-- --include-ignored` 验证 Noto 两种字体的回退顺序。

## 认领

在 `scripts.toml` 里给文字加 `owners = ["你的账号"]`，并在 `.github/CODEOWNERS` 加对应语料目录，随 PR 提交。

## 多语种出版级排版与度量已落地实现现状

多语种排版引擎的核心实现分布在 `glyph_metrics.rs`、`glyph_mask.rs`、`painter.rs`、`font_match.rs`、`fonts.rs`、`line_grid.rs`、`text/cjk_spacing.rs`、`cjk_spacing_layout.rs`、`ruby.rs`、`ruby_overhang.rs`、`emphasis.rs`、`akshara.rs`、`hyphenate_style.rs` 及 `fl_host/src/overlay.rs`，阶段 0–4 核心规范特性均**已落地实现**：

- **高精度量与出版级屏幕渲染（阶段 0–1，已落地实现）**：
  - 默认字形度量切换为 `GlyphMetricsBackend::Exact`（IEEE 754 双精度精确线性缩放，无 `1/100 px` 字号截断与 FreeType `26.6 → 16.16` 定点误差）；
  - `Platform::Publication`（`Exact` 后端默认启用）采用 sRGB 2.4 线性光纯灰阶抗锯齿渲染与无微调线性轮廓，消除暗色/亮色边缘彩边；
  - 可变字体光学字号轴 `opsz` 自动绑定与跨字体 `x-height` 视觉谐调；
  - 宿主默认语种透传（`View.default_lang` / JSON `Settings.default_lang`、`fl_engine::render_html_with_lang`、命令行 `--lang <bcp47>`），为无 `lang` 属性的词典与卡片激活 OpenType `locl` 与多语种排版规则且不覆盖显式 `lang`。
- **东亚 JLREQ / CLREQ 出版级排版（阶段 2，已落地实现）**：
  - `kihon-hanmen` 与 CSS `line-grid` / `line-snap` 行网格锁定，标准 `<ruby>` 与混排西文不撑裂行距；
  - JLREQ 17 类约物与正文分类（`cl-01`..`cl-27`）、连续约物挤压、折行行首括弧字取、`text-spacing` / `text-autospace` 默认开启与作者显式退回、`hanging-punctuation` 行首尾悬挂载及 JLREQ §3.8 分级两端对齐（保护 `cl-08` 不可分割对）；
  - 带 `<ruby>` 的全段 Knuth-Plass 最优断行器；
  - `text-emphasis` 精确 `0.5em` 派生字号、与同侧 `<ruby>` 自动分层避让；
  - JLREQ §3.3.7 字符类别感知 Ruby 探出（严禁探入相邻汉字）、熟语注音（Jukugo Ruby）、`<rtc>` 双侧注音、CLREQ 台湾直排注音符号（Bopomofo 声调副列与轻声顶置）及纵中横 `hwid`/`twid`/`qwid` 优先。
- **西文、韩文与阿拉伯 / RTL 排版（阶段 3，已落地实现）**：
  - 西文 Knuth-Plass 全局最优断行及 `hyphenate-limit-chars` / `hyphenate-limit-lines` / `hyphenate-limit-last`；
  - 韩文语节断行与助词黏附；
  - ALREQ 阿拉伯语 Kashida 书法拉伸对齐、密集叠音符/附标动态行高防裁切，以及 `fl_host` 覆盖层对阿拉伯语连写词与合字子簇（`لا` / `لإ`）的无损选区高亮。
- **婆罗米系、东南亚与藏蒙复杂文字（阶段 4，已落地实现）**：
  - ILREQ 婆罗米系 Akshara 正字法音节簇原子化（断行、字距、`letter-spacing`、着重号与宿主选区绝不拆裂复合音节）；
  - SEALREQ 东南亚无空格文字（泰/老挝/高棉/缅甸）音节簇防拆断与多层叠音符防裁切；
  - TLREQ 藏文 `tsek` 断行与 `shad` 保护；MLREQ 传统蒙古文竖排中脊线与 `NNBS`/`MVS` 保护。

后续按 [docs/roadmap.md](roadmap.md) 阶段 5 推进宿主全端绑定、并排对比台、`HarfRust` 迁移评估与 V2–V4 真机验收。
