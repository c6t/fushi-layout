# 治理

## 角色

| 角色 | 谁 | 权限 / 职责 |
|---|---|---|
| Maintainer | @hajisensai、@W1ght | 合并 PR、最终裁定、发布、改本文件 |
| Script owner | `conformance/scripts.toml` 里各文字的 `owners` | 审该文字的 PR（CODEOWNERS 自动请求）、规范与分歧初审 |
| Contributor | 任何人 | 认领格子、提 PR、提用例、报规范差距或回归 |

Script owner 由本人在 PR 里自荐、Maintainer 合并即生效；连续 90 天无活动自动移出。

## 合并规则

- `main` 只收 PR，CI 全绿、审查对话全部解决才能合并。
- 任一 Maintainer 可以直接合并，包括自己开的 PR，不要求第二个人审批。审查照常做，但只有阻断项和应修项挡合并；建议项另开 issue / PR 跟进。
- 改到某文字的 PR 会自动请求该文字 owner（有的话）审查，owner 的意见由合并的 Maintainer 处理，不作为硬门槛。
- 公共契约（`crates/fl_tree` 的格式、引擎对外 API）、排版规范基线、矩阵维度、仲裁顺序的变更由任一 Maintainer 决定。

## 维护流程

- **不注册公开仓库 self-hosted Actions runner**。`.github/workflows/ci.yml` 的全部 job 均跑在 GitHub 托管 runner 上，避免 fork PR 的工作流修改威胁维护者机器，也避免本机离线拖停全仓 CI。需要本机算力分摊时，通过维护者本机主动运行的 `tools/local_gate.mjs` / `tools/auto_gate.mjs` 经工作单元状态 `fl-unit/*` 与托管 CI 协作（详见 [docs/conformance.md](docs/conformance.md)）。
- **本机自动认领严禁触碰 fork PR**。`tools/auto_gate.mjs` 仅认领本仓库内非草稿且作者在 base 分支 `tools/gate_policy.mjs` 白名单（或由写权限成员打上 `merge-approved` 标签）的 PR；任何 fork PR 在解析、跳过、计划、启动四层均被拒绝（`tools/auto_gate.test.mjs` 守卫）。外部 fork PR 经 Maintainer 审查工作流与代码 diff 并打上 `merge-approved` 标签后，才可由 Maintainer 手动运行 `node tools/local_gate.mjs --pr=<编号>` 或直接等托管 CI 完成。
- **审批 fork PR 的 CI 前先看工作流 diff**。仓库设置要求所有外部贡献者的 fork PR 经 Maintainer 审批才运行 Actions。审批前必须先看这个 PR 是否改了 `.github/`（工作流、composite action、`dependabot.yml`、CODEOWNERS）：改了就逐行审完再批，看不懂或不必要的改动先请作者拆出去。
- dependabot 升级 action 的 PR 合并前同样看 diff：确认新版本的提交 SHA 与发布说明对得上；dependabot 的 PR 一律走托管只读模式，不进入本机门。

## 排版规范与参考仲裁顺序

替换 WebView 的目的是做出**优于通用浏览器的出版级多语种显示效果**（详见 [docs/typography-specs.md](docs/typography-specs.md)）。排版与渲染行为按以下优先级判定：

1. **各语种 W3C 排版需求规范与 CSS 正式规范优先**：文字排版、断行、标点挤压、悬挂载、注音、对齐、混排及复杂文字整形一律优先遵循对应语种的 W3C Layout Requirements（日文 [JLREQ](https://www.w3.org/TR/jlreq/)、中文 [CLREQ](https://www.w3.org/TR/clreq/)、韩文 [KLREQ](https://www.w3.org/TR/klreq/)、阿拉伯文 [ALREQ](https://www.w3.org/TR/alreq/)、东南亚 SEALREQ、婆罗米系 ILREQ、藏文 TLREQ、传统蒙古文 MLREQ）及 CSS Text 4、CSS Ruby 1、CSS Line Grid 1、CSS Inline 3、CSS Writing Modes 4 规范；
2. **出版排版质量与高精度量准则**：规范留有实现空间时（如含 `<ruby>` 段落全局最优断行、行调整伸缩优先级、精确浮点字形度量、线性光空间抗锯齿混色与跨脚本字体协调），以更高的排版视觉品质和跨平台逐字节确定性为准；
3. **浏览器仅作通用 CSS 容器盒模型参考**：Chromium 与 WebKit 仅用于核对容器级布局（Flex、Grid、Table、块流、定位、层叠）的兼容性。浏览器因未实现语言规范或历史包袱导致的文字排版缺陷（定点度量截断、半字号整像素舍入、不支持悬挂载、Ruby 盲目探入相邻汉字、遇 Ruby 退化贪心断行等），其旧版复刻要求与参考答案直接归档，严禁向浏览器降级妥协；
4. **默认开启原则**：第一方内容（阅读器、查词正文、歌词、漫画气泡）与导入的第三方内容（MDX 词典、Anki 模板等）默认开启多语种规范排版增强；仅在作者 CSS 显式声明关闭（如 `text-spacing: none`、`text-autospace: no-autospace`、`text-spacing-trim: space-all`、`ruby-overhang: none`）时遵从作者声明。

## 切换门槛

Fushi 里各类可控内容（查词弹窗 → 歌词 / 有声书 → 阅读器 → Anki 卡面 → 漫画叠加层 → 小工具）从 WebView 切到 fushi-layout 的条件：

1. 对应语种梯队的核心规范不变量（V1）、段落排版美学量化指标（V2）、容器盒布局与自绘 Reftest（V3）及八路跨平台确定性（V4）全部通过；
2. 真机 Flutter 最终画面（明暗/纸色主题、横竖排、高分屏缩放）、核心交互、无障碍及端到端性能（首字、翻页、滚动 P50/P95 与内存预算）全部验收通过，且排版显示效果不低于并显著优于旧 WebView；
3. 按内容类型整类切换（禁止按语言分流），达标默认启用并保留一个完整发布周期的整类回退开关；观察期满无阻断缺陷后删除对应 WebView 实现。
