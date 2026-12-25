# 多语种出版级排版规范设计（唯一规范基准）

本文定义 `fushi-layout` 在文字排版、段落断行、注音体系、多语混排与屏幕字形渲染上的权威规范基准。自 2026-12-19 需求重定起，**替换 WebView 的核心目标是参照各语言规范做出显著优于通用浏览器的出版级显示效果**；旧版为凑齐 Chromium `1/64 px` 对照而复刻的浏览器未实现特性与定点舍入怪癖一律归档。

逐条核对的源码依据、回归测试与已知缺口见[多语种排版实现审计](typography-audit.md)。

## 1. 总则

### 1.1 规范优先与浏览器兼容边界

1. **文字与段落微排版**：严格以 W3C 国际化排版需求文档系列（`*LREQ`）及最新 CSS Typography 规范（CSS Text 4、CSS Ruby 1、CSS Line Grid 1、CSS Inline 3、CSS Writing Modes 4）为第一权威。
2. **容器盒模型兼容**：Flex、Grid、Table、块流、定位与 CSS 层叠继续遵守 W3C CSS 标准，保障第三方词典与卡片模板结构不破版。
3. **默认开启与作者显式退回**：第一方界面（阅读器、查词正文、歌词、漫画叠加层）与导入的第三方内容（MDX 词典、Yomitan、DSL、StarDict、Anki 卡片模板）**均默认开启本规范定义的排版增强**。仅当作者 CSS 显式写出关闭声明时按作者意图退回：

| 排版增强项 | 默认行为（未声明或 `normal` / `auto`） | 作者显式关闭方式 |
|---|---|---|
| 约物连续挤压与行首行尾字取 | 按语种（JLREQ / CLREQ）自动挤压连续标点及折行行首括弧 | `text-spacing: none` 或 `text-spacing-trim: space-all` |
| 行末句读悬挂载（ぶら下げ） | 阅读器与正文段落默认按语种启用 `allow-end` | `hanging-punctuation: none` |
| 和欧 / 中西文自动空隙 | 表意文字与西文/数字间自动插入弹性空隙，行首尾与相邻约物处消重 | `text-spacing: none` 或 `text-autospace: no-autospace` |
| Ruby 字符类别感知探出 | 仅允许向假名及特定约物探出，**严禁探入相邻汉字** | `ruby-overhang: none` |
| 段落级最优断行（含 `<ruby>`） | 多行正文段落启用支持注音与悬挂载的动态规划寻优断行 | `text-wrap-style: stable` 或 `white-space: nowrap / pre` |
| 语言字形消歧（`locl`） | 按元素有效 `xml:lang` / `lang`（或宿主词典/书籍默认语种）激活对应 OpenType `locl` | `font-language-override` 或显式 `font-feature-settings: "locl" 0` |

> **EPUB 3 / XHTML 与词典生态兼容**：引擎原生识别 XHTML 文档中的 `xml:lang` 语种继承、非空自闭合标签（如 `<a id="..."/>`）与沙箱内联 `<svg><image>` 封面位图，并完整支持 EPUB 3 规范定义的 `-epub-*` / `-webkit-*` 排版前缀属性（书写模式、字向、禁则断行、连字符、末行对齐、下划线方位、纵中横、圈点着重号、注音方位）、`text-transform: full-width | -epub-fullwidth | full-size-kana`、`text-justify: inter-ideograph` 与四边百分比 `margin` / `padding`。

### 1.2 高精字形度量与跨平台确定性

- **默认精确度量（`GlyphMetricsBackend::Exact`）**：字形前进宽度、字距、注音与着重号派生字号一律按字体 `units_per_em` 在 IEEE 754 双精度下精确线性缩放，不经过 Blink 的 `1/100 px` 字号缓存截断、FreeType `26.6 → 16.16` 两次定点舍入或派生半字号整像素取整。
- **跨平台逐字节一致**：所有几何运算仅使用 IEEE 754 精确四则运算、`sqrt`、`floor`、`ceil`、`round` 与纯 Rust `libm`，同一输入在 Windows、Linux、macOS、Android、iOS 上产出的字形坐标、断点与分页结果 100% 一致。

---

## 2. 第一梯队：日文（JLREQ）、中文（CLREQ）与中日英混排

### 东亚文字的行首禁则与书写系统

[CSS Text 3 §5.2](https://www.w3.org/TR/css-text-3/#line-break-property) 规定了各断行等级必须区分的边界。[附录 F](https://www.w3.org/TR/css-text-3/#script-tagging) 规定显式文字子标签优先。精确模式分别处理作者指定的等级与 `auto` 的语言默认值。下表适用于默认的精确模式。

为复核历史断点，显式选择归档的 `DirectWrite` 或 `FreeType` 时继续按主语言选择原来的 ICU 规则表。归档表对小假名、前后缀和连字符的处理仅供历史对照。两类模式共用同一套断行入口，命令行和实际排版按相同的配置取断点。

| 边界 | `normal` | `strict` | `loose` |
|---|---|---|---|
| 小假名、长音记号、迭代符前和相邻 IN 之间 | 禁止 | 禁止 | 允许 |
| 〜、゠ 前 | 中文或日文允许 | 禁止 | 中文或日文允许 |
| U+2010 与 U+2013 前 | 禁止 | 禁止 | 左侧按 ID 处理时允许 |
| 指定的居中标点前、东亚宽度 A/F/W 的 PR 后与 PO 前 | 禁止 | 禁止 | 中文或日文允许 |

允许表示候选断点。不可换行连接符、括号禁则和组合序列仍然生效。`word-break: break-all` 重分类后的 ID 同样参与判定。PR、PO 只在规定的一侧放开，避免一并改写数字表达式的另一侧。

在 W3C 锁定样本 `css-epub-line-break` 的 192 CSS 像素视口下，`loose` 可分别在「々」和「ぁ」前换行，显式 `normal` 与 `strict` 都需避开这两个行首。该处按 CSS Text 判定。旧测试中的韩语 `strict` 放开小假名、`loose` 强制粘连 `1°` 和 `a％` 来自 ICU 或浏览器快表的行为，已改为检查上述条款。`auto` 仍有独立测试。

书写系统按语言标签中的有效文字子标签判定，例如 `ko-Hani` 依照汉字书写系统，`ja-Latn` 不启用日文专属断点。没有文字子标签时，中文宏语言成员（如 `yue`）、日语与韩语分别按对应惯例处理。扩展和私用序列里的四字母串不参与判定。

### 2.1 日文 — 参照 [W3C JLREQ](https://www.w3.org/TR/jlreq/) 与 JIS X 4051

1. **基本版面（`kihon-hanmen`，JLREQ §2.2 / §4.2）与行网格（Line Grid）**
   - 阅读器版心行长对齐全角字宽整数倍（字诘数），剩余像素分配至版心两侧留白，消除行尾零碎余白。
   - 建立段落与页面级行网格：标准字号比例（如 `50%`）的 `<ruby>`、混排西文与回退字体落入预设行间（`line-height` 留白）内，**不得撑裂单行行距造成行间不均（行間ムラ）**；仅当多层注音或超大字号超出标准行间时，按半格/整格步进扩展。
2. **字符类别（`cl-01`..`cl-30`）与约物组版（JLREQ §2.3 / §3.1 / 附属书表 1–3）**
   - 完整区分开括弧（`cl-01`）、闭括弧（`cl-02`）、连字符（`cl-03`）、区切约物（`cl-04`）、中点类（`cl-05`）、句点类（`cl-06`）、读点类（`cl-07`）、不可分割文字（`cl-08`：`――`、`……`、`‥‥`）、音引与小假名（`cl-10`、`cl-11`）、平片假名（`cl-15`、`cl-16`）、汉字（`cl-19`）与欧文字符（`cl-26`、`cl-27`）。
   - 连续约物按 JLREQ 间距表执行二分/四分精细挤压（如句读接闭括弧 `。」`、闭括弧接中点 `」・`、相邻开闭括弧 `」「`），兼容字体 `chws`/`vchw` 与引擎度量回退。
   - 行首括弧字取：折行行首开括弧默认二分字取（贴齐版心字面边缘）；段落行首支持全角一字下沉后二分/全角字取配置。
   - 行末悬挂载（ぶら下げ組，JLREQ §3.8.2）：支持 `hanging-punctuation`（`first`、`last`、`allow-end`、`force-end`），句点（`cl-06`）与读点（`cl-07`）到达行末时可悬挂于基本版面外缘半角区。
3. **Ruby 注音与圈点（JLREQ §3.3）**
   - 支持单字注音（モノルビ）、群组注音（グループルビ）、**熟语注音（熟語ルビ：词内跨汉字协同微调，跨行折断时自动退化为词片独立对齐）**，支持中付（JIS `1:2:1` `space-around` / `center`）与肩付（`start`）。
   - **探出铁律（JLREQ §3.3.7）**：当注音长于基文时，最多向前后平假名、片假名及允许探入的约物各探出注音字号的 1 字宽（半个亲文字宽）；**严禁探入相邻汉字（`cl-19`）**，严禁探出行首行尾外侧。
   - **圈点 / 着重号（`text-emphasis`，JLREQ §3.3.8）**：字号精确取基文字号的 `0.5` 倍（不向整像素舍入）；同一字符或同行内同侧同时存在圈点与 `<ruby>` 时自动分层外推避让，禁止墨迹重叠。
4. **和欧混植与纵中横（JLREQ §3.2）**
   - 和字（汉字、假名）与西文字母/数字间默认留四分（或按排版紧凑度 `1/6 ~ 1/4 em`）弹性空隙，参与行调整压缩与扩展，在行首、行尾及紧邻约物已带余白处自动消除。
   - 纵中横（`text-combine-upright`）：支持 `all` 及 `digits 2..4` 自动连续数字纵中横，优先调用字体 OpenType `hwid`（2 字）、`twid`（3 字）、`qwid`（4 字）专用等宽窄字形；字体缺少对应特性需几何缩放时，保持基线居中并避免非必要的过度压扁。
5. **禁则处理与优先级行调整（JLREQ §3.7 / §3.8）**
   - 结合段落级 **Knuth-Plass 动态规划断行器**（原生支持 `<ruby>`、悬挂载与行尾约物挤压状态转移，不受行数与注音限制）求整段最优断点。
   - 两端对齐行调整遵循**先追込（压缩）后追出（扩展）**，伸缩优先级按：约物自带空隙压缩 → 和欧间空隙微调 → 欧文词间空格 → 中点/括弧外侧 → 假名与汉字字间。严禁拆开 `cl-08` 不可分割对（`――`、`……`）或连数字。

### 2.2 中文（简中 / 繁中 / 港台）— 参照 [W3C CLREQ](https://www.w3.org/TR/clreq/)

1. **区域标点定位与字形分流**：按 `zh-Hans`（横排左下、竖排右上标点，弯引号 `“”‘’`）与 `zh-Hant` / `zh-TW` / `zh-HK`（横竖排全身居中标点，直角引号 `「」『』`）严格驱动 `locl` 与标点挤压；支持全身制与开明制切换。
2. **台湾直排/横排注音符号（Bopomofo，CLREQ §3.4）与双侧注音（`<rtc>`）**：
   - 直排注音在汉字右侧建立注音专栏（至多 3 个注音拼合纵向排布，阴平不标、阳平/上声/去声调号定位于注音右侧次栏中部偏上，轻声点 `˙` 定位于注音专栏顶端中央）。
   - 支持 `<rtc>` 双侧注音（如上/右侧拼音或粤拼、下/左侧词性或训读）。
3. **专名号、书名号与连贯标点**：直排左侧单直线专名号与波浪线书名号，相邻两个带专名号元素间自动留断口避免粘连成同一词；二倍破折号 `——` 与六点省略号 `……` 强制成对不断行且墨迹连贯。
4. **中西文混排（盘古之白）**：汉字与西文/数字间自动留 `1/6 ~ 1/4 em` 弹性空隙，与全身标点余白自动消重。

### 2.3 中日英同屏混排与视觉渲染协调

1. **按脚本字体路由与视觉尺度协调**：同一行内按 Unicode Script 分派最佳字体，支持从属西文字体相对东亚主字体的 `size-adjust` 视觉高度对齐及 `ic` / `central` / `alphabetic` 多基线精确对齐。
2. **高精字形渲染**：可变字体自动绑定 `opsz` 光学字号轴；栅格合成采用 **sRGB 线性光空间（Linear-light）抗锯齿混合**与暗色/墨水屏字干微调（Stem Darkening），消除暗黑模式白字发虚或泛糊。

---

## 3. 第二梯队：西文（拉丁/西里尔/希腊）、韩文（KLREQ）与阿拉伯文（ALREQ）

### 3.1 西文微排版（Latin / Cyrillic / Greek）
- **Knuth-Plass 全局最优断行 + 连字符限制**：消除两端对齐大河空白（Rivers），支持 `hyphenate-limit-chars`、`hyphenate-limit-lines`（防连续多行连字符阶梯）与 `hyphenate-limit-last`。
- **光学边缘对齐（Optical Margin Alignment）**：西文行首尾引号（弯引号/直引号/书名引号）与行尾连字符、句逗微探出版心边缘，保持版心灰阶边缘视觉垂直。
- **精细轮廓级 `text-decoration-skip-ink`** 与语言敏感大小写/连字（土耳其语 `i/İ`、希腊语词尾 `ς` 与大写重音消除、荷兰语 `IJ` 词首双大写与立陶宛语 `lt` 重音/上点保留规则等）。

### 3.2 韩文 — 参照 [W3C KLREQ](https://www.w3.org/TR/klreq/)
- **语节（어절）断行与助词黏附**：默认按空格语节断行，超长复合语节在音节块边界安全回退，禁止助词/闭括弧孤立落入行首。
- **汉谚混排与横竖排句读适配**：现代横排半角句读配空格与传统竖排全角句读定位自适应。

### 3.3 阿拉伯 / 波斯 / 乌尔都 / 希伯来 — 参照 [W3C ALREQ](https://www.w3.org/TR/alreq/) 与 HLREQ
- **Kashida（Tatweel）书法基线延展对齐**：两端对齐结合词间空格与词内安全连接点平滑延展基线，遵循 ALREQ 词内位置优先级与每词单次上限。
- **密集附标（Harakat / Tashkeel / Niqqud）与 Nastaliq 保护**：针对语言学习全音标文本，按真实附标与 Nastaliq 斜向字群包围盒动态保护最小行高，下划线精确避让下部元音与点符。
- **不断连写的字素级高亮（Non-destructive Shaping Highlight）**：查词、朗读与选区高亮在完整整形后的字形流上按字素簇墨迹区间着色/叠加，**绝不拆分整形文本段、绝不破坏阿拉伯连写形态（`init`/`medi`/`fina`）**。

---

## 4. 第三梯队：东南亚（SEALREQ）、婆罗米系（ILREQ）、藏文（TLREQ）与传统蒙古文（MLREQ）

- **东南亚无空格文字（泰 / 老挝 / 高棉 / 缅甸，SEALREQ）**：词典断词叠加正字法音节簇原子守卫（严禁劈开前置元音、声调符或高棉 `Coeng` / 缅甸叠辅音）；两端对齐实施短语空格保护，优先以音节/词边界微调而不拉裂泰/东南亚短语分隔空格；多层上下叠音符顶底防裁切。
- **南亚婆罗米系文字（天城 / 孟加拉 / 泰米尔 / 泰卢固 / 古吉拉特 / 僧伽罗，ILREQ）**：以 **Akshara（正字法音节簇）** 为排版最小原子单位——断行、`letter-spacing`、两端对齐扩展、`initial-letter` 首字下沉、着重号与光标选区均不得拆裂 Akshara。
- **藏文（TLREQ）**：以音节隔点 `tsek`（`་`）为主断点，规范处理行末单双垂线 `shad`（`།` / `༎`）与下加字垂直堆叠深度。
- **传统蒙古文（MLREQ）**：`writing-mode: vertical-lr` 竖排中脊线（Nirugu）基准对齐，正确处理 `U+202F (NNBS)` 格助词连接与 `U+180E (MVS)` 词尾元音变形。

---

## 5. 已归档的旧版 WebView / Blink 复刻清单

以下曾为迁就 Chrome 158 L1/L2 对照而引入的行为正式归档（不再作为引擎目标或限制）：

1. **归档** `GlyphMetricsBackend::FreeType` 作为默认后端（`FT_Set_Char_Size` 26.6 截断 + `FT_DivFix` / `FT_MulDiv` 16.16 两次定点舍入误差）与 Blink `1/100 px` 字号缓存截断 —— 现默认切换为 `GlyphMetricsBackend::Exact`。
2. **归档** `text-emphasis` 派生半字号向整像素四舍五入（如 `15px → 8px`、`17.5px → 9px`）—— 现按 W3C CSS Text Decoration 3 与 JLREQ §3.3.8 精确取 `0.5em`（`7.5px`、`8.75px`）。
3. **归档** `ruby-overhang` 注音字号向整像素舍入后再整除 2（如 `8.75px → 9/2 = 4px`）及无视汉字类别的盲目探出 —— 阶段 0 起恢复精确半宽，阶段 2 落地完整 JLREQ 字符类别探出守卫。
4. **归档**「拒绝解析 `hanging-punctuation` 与 `text-spacing`、`@supports` 返回假」的人为封锁 —— 阶段 2 完整开放并默认服务正文排版。
5. **归档**「段落含 `<ruby>` 即禁用打分断行（`IsScoreLineBreakDisabled`）及 6 行上限」—— 阶段 2 升级为支持 `<ruby>` 的全局 Knuth-Plass 段落断行器。
6. **冻结** `fl_aaa`、`fl_blur`、`glibc_mathf` 等纯粹为逐位凑齐 Chrome Skia 光栅末位舍入的移植扩展，仅作既有代码保留与画面正确性维护。

---

## 6. 四层自动化验证体系（V1–V4）与宿主配置落地状态

| 层级 | 验证内容与工具入口 | 判定标准 |
|---|---|---|
| **V1 · 规范不变量（Spec Invariants）** | [`crates/fl_engine/tests/typography_specs.rs`](../crates/fl_engine/tests/typography_specs.rs)：`*LREQ` 条款几何断言（禁则零违规、约物间距精确等于规范 `em` 分数、Ruby 零汉字探入、行网格对齐、Akshara 零劈裂、阿拉伯高亮零断连） | 100% 严格通过 |
| **V2 · 排版美学量化指标（Quality Metrics）** | 量化基准套件 [`crates/fl_engine/tests/typography_v2_benchmark.rs`](../crates/fl_engine/tests/typography_v2_benchmark.rs) 与并排视觉诊断工作台 [`tools/typography_workbench.mjs`](../tools/typography_workbench.mjs)（配套单测 [`tools/typography_workbench.test.mjs`](../tools/typography_workbench.test.mjs)）：覆盖日文含 `<ruby>` 小说行基线间距方差、非末行行尾余白平方和、英文窄栏最大连续连字符阶梯与行宽变异系数、中日英混排词典和欧间距/约物挤压、阿拉伯语 Kashida 词间空白膨胀比以及六语种窄栏 Akshara 零拆裂率 | 量化指标全面优于归档 WebView 基线 |
| **V3 · 容器兼容与自绘 Reftest** | CSS 容器盒布局（Flex / Grid / Table / Cascade）几何回归 + WPT / 规范参考页引擎自绘比对 | 关键清单零回退 |
| **V4 · 八路跨平台确定性** | Linux / Windows / macOS / Android 各架构同一输入产出的布局几何、帧与位图摘要 | 逐字节 100% 一致 |

### 6.1 阶段 5 宿主排版配置落地状态

阶段 5 H 泳道已向宿主会话、交互同步排版、C ABI 与 Flutter 绑定全链路暴露并闭环 `default_lang` 及以下四项出版级排版开关（文档作者显式 CSS 声明仍优先）：

| 宿主配置项 | 规范映射 | 落地状态 |
|---|---|---|
| `default_lang` | 第 1.1 / 2.2 / 3.1 节文档级默认语种回退（`locl` / 断行 / 标点 / 大小写上下文） | 已落地（引擎 DOM 回退 + 连续/分页/交互同步排版 `EngineLayout` + `fl_ffi` C ABI 校验 + Flutter `FlSettings`） |
| `kihon_hanmen` | JLREQ §2.2 / §4.2 基本版面字诘行长对齐与行网格锁定 | 已落地（引擎基本版面 + 连续/分页/交互同步排版 `EngineLayout` + `fl_ffi` C ABI 透传 + Flutter `FlSettings`） |
| `hanging_punctuation` | JLREQ §3.8.2 / CSS Text 4 行首尾悬挂标点（`first`、`allow-end`、`last`）与西文引号/连字符光学悬挂 | 已落地（引擎布局 + 连续/分页/交互同步排版 `EngineLayout` + `fl_ffi` C ABI 透传 + Flutter `FlSettings`） |
| `harmonize_fonts` | 第 2.3 节按脚本跨字体 `x-height` 视觉尺度协调 | 已落地（字体匹配/缩放管线 + 连续/分页/交互同步排版 `EngineLayout` + `fl_ffi` C ABI 透传 + Flutter `FlSettings`） |
| `punctuation_style` | CLREQ / JLREQ 标点挤压制度（全身制 / 开明制 / 规范默认） | 已落地（约物挤压引擎 + 连续/分页/交互同步排版 `EngineLayout` + `fl_ffi` C ABI 透传及 `InvalidView` 校验 + Flutter `FlSettings`） |

其中：交互脚本同步排版（`EngineLayout`）同步注入 `default_lang` 与宿主排版矩阵层并向 `getComputedStyle` 暴露对应排版计算属性，消除 JS 几何/样式读取与最终渲染帧之间的漂移；`fl_ffi` C ABI 对非法 `punctuation_style` 与含控制字符 `default_lang` 精确返回 `InvalidView`（`18`）且保留原有正常快照；Flutter 侧 `FlSettings` 完整实现 `copyWith`（可空字段显式清空）与值相等比较（`operator ==` / `hashCode`），供 `FlSpineReader` 按值相等复用会话。
