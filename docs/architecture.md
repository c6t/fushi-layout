# 架构（草案）

当前工作区有九个 crate。[`fl_host`](host-api.md)（[#144](https://github.com/hajisensai/fushi-layout/issues/144)）提供有状态文档会话，[`fl_ffi`](host-api.md#h5-句柄与结果所有权)（[#145](https://github.com/hajisensai/fushi-layout/issues/145)）提供 C ABI 与句柄/缓冲所有权边界，`fl_engine` 负责解析与排版，`fl_tree` 定义对照格式，`fl_conformance` 负责矩阵、差异与覆盖，`fl_script` 在单独的 QuickJS 运行时处理离线词典脚本，`fl_selectors` 是样式系统与脚本 DOM 共用的 CSS 选择器解析与匹配，`fl_blur` 是从 Skia 移植的模糊核（no_std，图像模糊与蒙版模糊两套，内置 resvg 的 SVG 滤镜也经补丁使用它；另含复现参考端 C 库单精度超越函数的 `glibc_mathf`），`fl_aaa` 是从 Skia 移植的路径光栅化（解析式抗锯齿扫描器、裁剪栈、描边与虚线，内置 tiny-skia 也经补丁使用它）。接口接入和验证范围见 [引擎说明](../crates/fl_engine/README.md)。

## Crate 划分与依赖（Issue #8）

| crate | 职责 | 主要依赖 |
|---|---|---|
| `fl_tree` | 对照格式 `fl-tree/2`（公共契约，改动须同步参考端 `extract.mjs` 并升 `SCHEMA`） | serde、serde_json |
| `fl_engine` | HTML 解析、样式级联与计算值、盒树、块 / 行内 / 弹性 / 网格 / 表格 / 定位 / 浮动布局、文本切分与整形、显示列表、CPU 绘制 | html5ever、ICU4X（`icu_segmenter` / `icu_properties`）、unicode-bidi、rustybuzz、tiny-skia、resvg、libm |
| `fl_host` | 有状态文档会话、版本化快照、字素范围、命中查询、分页与语义（公共契约 [#144](https://github.com/hajisensai/fushi-layout/issues/144)） | fl_engine、fl_tree、fl_script |
| `fl_ffi` | `fl_host` 的 C ABI 包装、句柄/缓冲所有权与跨线程隔离（D5 / [#145](https://github.com/hajisensai/fushi-layout/issues/145)，仅在 C 边界局部允许 `unsafe`） | fl_host、serde_json |
| `fl_conformance` | 矩阵展开、L1/Q1/Q2 差异、L2 像素判据、ratchet 与覆盖守卫、fuzz 缩减 | fl_tree、png、toml、encoding_rs |
| `fl_script` | 词典与卡面脚本的 QuickJS 沙箱与 DOM 子集（选型见[脚本引擎](script-engine.md)） | rquickjs、html5ever |
| `fl_selectors` | 样式系统与脚本 DOM 共用的 CSS 选择器解析器、AST 与与树无关的匹配谓词 | unicode-bidi |
| `fl_blur` | 移植自 Skia 的模糊核（no_std）；`glibc_mathf`：复现参考端 C 库单精度超越函数（Arm optimized-routines 同源算法） | libm、pxfm（可选） |
| `fl_aaa` | 移植自 Skia 的路径光栅化：解析式抗锯齿扫描器、裁剪栈、描边、虚线与路径测量 | tiny-skia-path、libm、fl_blur |

依赖取舍（相对于 issue 中列出的候选）：

- **样式**：自研级联与计算值，不引入 Stylo。原因是计算值必须逐项对齐 Blink 的 `LayoutUnit` 量化与字体度量取整，且要支持矩阵基准层注入；Stylo 带来大量与对照无关的代码和 Servo 侧的数据结构。[dictionaries.md](dictionaries.md) 的抽样结论（级联、选择器、自定义属性是基本盘）由自研实现覆盖：`dict-mdx/css-cascade`、`selectors`、`custom-properties` 等格子 L1 全过。
- **布局**：自研，不引入 Taffy。行内排版、ruby、竖排、表格与弹性盒的基线都要与 Blink LayoutNG 同一套取整规则，通用布局库无法按这一口径逐项对齐。
- **文本**：ICU4X 负责字素 / 词 / 断行（含与参考端同一套 ICU 词典数据），unicode-bidi 负责双向，rustybuzz 负责整形（纯 Rust，便于跨平台逐字节一致）。不引入 Parley：其行内排版模型与 Blink 的断行和量化口径不同，只取了与它同类的底层组件。

里程碑「查词弹窗 CSS 子集 + 全部 T0 文字横排」的 L1 证据（main CI run 49266090039，核心矩阵 3 组）：
smoke 87/87、features 243/243、dict 72/72、交互步 18/18、引擎回归 189/189；`ratchet.json` 中全部 T0 格子通过数等于总数。
L2（CPU 绘制对照）与两两覆盖全矩阵尚未达标，不在本里程碑内。

未做的部分：issue 要求「每个候选先用冒烟语料跑 L1 再决定」，Stylo / Taffy / Parley 的候选实现没有做过并排对照，上面的取舍依据是自研实现的对照结果与上述对齐要求，不是候选间的实测比较。

## 边界

- **输入**：HTML 字符串 + CSS + 字体集 + 视口参数，以及词典条目自带的脚本（见下「脚本」）。
- **输出**：[版本化显示列表](display.md)（字形 run、矩形、边框、图片引用）+ L1 布局树（`fl-tree/2`，供对照）。
- **宿主目标**：Flutter（Impeller）按显示列表绘制。引擎不依赖 GPU 或窗口系统。命令行自测使用 CPU 绘制，[Flutter 离屏原型](display.md)已验证三种绘制方法，Fushi 产品接入和设备验收尚未完成。
- 计划中的 Fushi 接口遵守 Fushi「Rust 胖核心、Flutter 薄 UI」规则：C ABI + `dart:ffi`，粗粒度命令（加载文档、设视口、分页、命中测试、取选区）+ 快照，不逐元素跨边界。

## 流水线

```
HTML 解析 → 样式（级联 / 计算值）→ 盒树 → 布局（块 / 行内 / 弹性 / 表格）
                                          ↘ 文本：切分（ICU4X：字素 / 词 / 断行 / bidi）
                                                  → 整形（HarfBuzz 系）→ 断行 → 行内排版
→ 显示列表 + L1 布局树
```

## 表格

表格按 Blink LayoutNG 的结构实现，代码在 `crates/fl_engine/src/table_*.rs`：

| 文件 | 职责 |
|---|---|
| `table_style.rs` | 表格角色（含 `inline-table`、`table-column(-group)`）、`border-collapse`、`border-spacing`、`caption-side`、`empty-cells`、`table-layout`、单元格 `vertical-align`、合并边框用的线型 |
| `table_hints.rs` | HTML 呈现属性：`border`、`cellpadding`、`cellspacing`、`width`、`height`、`bgcolor`、`align`、`valign`、`nowrap`、`span` |
| `table_anon.rs` | 匿名表格、行、单元格（CSS 2.2 §17.2.1），只进排版树，不出现在 `fl-tree/2` |
| `table_grid.rs` | 行组次序（首个 thead / tfoot）、`colspan` / `rowspan`、列与列组、可合并列 |
| `table_algo.rs` | LayoutUnit 整数运算的列宽分配（auto 五档猜测、fixed）、跨列分配、网格 min / max、行高多余量分配 |
| `table_borders.rs` | 合并边框冲突解决：hidden、宽度、线型、来源（单元格 > 行 > 行组 > 列 > 列组 > 表格） |
| `table_layout.rs` | 横排布局：表格行内尺寸、列偏移、单元格排版、基线与 `vertical-align`、标题 |
| `table_vertical.rs` | 竖排表格：复用列与行算法，做逻辑到物理的坐标映射 |
| `table_paint.rs` | 合并边框网格、列组与列背景、行组与行背景、`empty-cells: hide` |

## 文本是成败关键

- 切分与 bidi 用 ICU4X；泰 / 老挝 / 高棉 / 缅甸断词必须用与参考端同一套 **ICU 词典数据**，不用 LSTM 模型，否则断行点必然对不上。
- 整形用 HarfBuzz 系实现，并与参考端 Chromium 内置的 HarfBuzz 行为对齐。
- 竖排：`writing-mode`、`text-orientation`、纵中横、标点按地区的位置（日 / 简体 / 港台不同）。
- ruby：只渲染来源自带的 `<ruby>`，**不做任何自动注音**（Fushi 功能黑名单）。

## 脚本与资源

[fl_script](../crates/fl_script/README.md) 运行词典 DOM 子集，选型和基准数据见[脚本引擎](script-engine.md)。命令行对照仅对仓库离线词典开放脚本回放。外链脚本由内存资源表提供，查词和音频动作只记录。宿主对照走独立的真实页面快照路径。

## 数据流

HTML 由 html5ever 构建 DOM。作者样式、UA 样式和矩阵基准层共同决定计算值。ICU4X、unicode-bidi 和 rustybuzz 负责切分、双向处理和整形。布局阶段保存元素、字素片段和按节点索引的绘制记录，定位结束后按树序建立绘制帧。布局的产物是引擎自己的片段树（`fragments.rs`：元素 border box、跨行 / 跨栏元素的逐段矩形、字素簇矩形），绘制帧与对照转储都从它导出；对照导出由 export.rs 单独处理，是唯一依赖 `fl_tree` 的模块（见 [display.md](display.md#与对照格式解耦issue-58)），伪元素参与布局而不改变原始文档中的路径。CLI 可同时输出几何、绘制命令和 PNG。
