# 治理

## 角色

| 角色 | 谁 | 权限 / 职责 |
|---|---|---|
| Maintainer | @hajisensai、@W1ght | 合并 PR、最终裁定、发布、改本文件 |
| Script owner | `conformance/scripts.toml` 里各文字的 `owners` | 审该文字的 PR（CODEOWNERS 自动请求）、分歧初审 |
| Contributor | 任何人 | 认领格子、提 PR、提用例、报对照失败 |

Script owner 由本人在 PR 里自荐、Maintainer 合并即生效；连续 90 天无活动自动移出。

## 合并规则

- `main` 只收 PR，CI 全绿、审查对话全部解决才能合并。
- 任一 Maintainer 可以直接合并，包括自己开的 PR，不要求第二个人审批。审查照常做，但只有阻断项和应修项挡合并；建议项另开 issue / PR 跟进。
- 改到某文字的 PR 会自动请求该文字 owner（有的话）审查，owner 的意见由合并的 Maintainer 处理，不作为硬门槛。
- 公共契约（`crates/fl_tree` 的格式、引擎对外 API）、容差、矩阵维度、仲裁顺序的变更由任一 Maintainer 决定。

## 维护流程

- **不注册公开仓库 self-hosted Actions runner**。`.github/workflows/ci.yml` 的全部 job 均跑在 GitHub 托管 runner 上，避免 fork PR 的工作流修改威胁维护者机器，也避免本机离线拖停全仓 CI。需要本机算力分摊时，通过维护者本机主动运行的 `tools/local_gate.mjs` / `tools/auto_gate.mjs` 经工作单元状态 `fl-unit/*` 与托管 CI 协作（详见 [docs/conformance.md](docs/conformance.md)）。
- **本机自动认领严禁触碰 fork PR**。`tools/auto_gate.mjs` 仅认领本仓库内非草稿且作者在 base 分支 `tools/gate_policy.mjs` 白名单（或由写权限成员打上 `merge-approved` 标签）的 PR；任何 fork PR 在解析、跳过、计划、启动四层均被拒绝（`tools/auto_gate.test.mjs` 守卫）。外部 fork PR 经 Maintainer 审查工作流与代码 diff 并打上 `merge-approved` 标签后，才可由 Maintainer 手动运行 `node tools/local_gate.mjs --pr=<编号>` 或直接等托管 CI 完成。
- **审批 fork PR 的 CI 前先看工作流 diff**。仓库设置要求所有外部贡献者的 fork PR 经 Maintainer 审批才运行 Actions。审批前必须先看这个 PR 是否改了 `.github/`（工作流、composite action、`dependabot.yml`、CODEOWNERS）：改了就逐行审完再批，看不懂或不必要的改动先请作者拆出去。
- dependabot 升级 action 的 PR 合并前同样看 diff：确认新版本的提交 SHA 与发布说明对得上；dependabot 的 PR 一律走托管只读模式，不进入本机门。

## 参考答案的仲裁顺序

参考引擎之间本身就不一致（尤其竖排、ruby、标点挤压）。判定以什么为准：

1. CSS 规范与 WPT 明确规定的，按规范；
2. 规范未定的，以 Chromium 为准；
3. Chromium 与 WebKit 不一致的点记进 `conformance/divergences.toml`（每条：用例、两边表现、规范依据、裁定、裁定人、日期），由 script owner 初审、Maintainer 裁定。裁定一次之后自动沿用，不再逐次讨论。

## 公共契约与 unsafe 边界（D5、D6）

- **D5（`fl_ffi` 的最小 `unsafe` 边界）**：工作区默认保持 `unsafe_code = "deny"`。按 [#145](https://github.com/hajisensai/fushi-layout/issues/145) 批准的所有权与 C 测试约定，仅允许在独立 crate `crates/fl_ffi` 的 C ABI 导出符号、外部回调与指针/切片转换处局部允许 `unsafe`；每处 `unsafe` 须逐条写明指针有效性、长度、生命周期、不跨边界 panic 与并发安全前提。句柄表、消息编解码与业务状态留在安全 Rust，其余 crate 继续 `deny`。
- **D6（Dart / Flutter 包归属）**：`bindings/flutter/` 放在本仓库，随 `fl-display` 与 C ABI 版本演进。Fushi 主仓库负责动态/静态库加载、权限与设备集成。ABI 版本不兼容须在创建会话前明确失败；离屏原型不计入生产交付。
- **公共契约变更**：`crates/fl_tree`、`fl_host`（[#144](https://github.com/hajisensai/fushi-layout/issues/144)）、`fl_ffi`（[#145](https://github.com/hajisensai/fushi-layout/issues/145)）及显示帧协议的变更须先开 issue 经 Maintainer 批准。

## 切换门槛

按 2026-12-19 批准的治理规则（D1–D4、D7，见 [docs/roadmap-governance.md](docs/roadmap-governance.md) 与 [docs/roadmap.md](docs/roadmap.md)），Fushi 从 WebView 切到 `fushi-layout` 改为**按内容类型验收**，共六个交付项：查词弹窗（含独立窗口、混排和脚本词典）、歌词与有声书、阅读器、Anki / SRS、漫画叠加层、小工具。

### 四层质量判据（D3、D4）

- **Q0 可渲染**：在预定时间与资源预算内完成，无崩溃、超时与正文丢失，按阅读顺序核对可见正文完整性；未知 CSS / DOM API 单列统计。
- **Q1 结构一致**：同输入、字体、视口与交互状态下，元素、文本节点、字素切分、实际断行/断栏偏移一致，盒与字素矩形各分量差 `≤ 1 CSS px`。原生分页按 [docs/pagination.md](docs/pagination.md) 逐项验证，连续流另测 Q1。
- **Q2 精确一致**：沿用现有 L1 的 `≤ 1/64 CSS px` 容差与 `conformance/ratchet.json` 逐格只升不降守卫，不要求全量 100% 才切换。
- **Q3 最终画面正确**：真机 Flutter 最终帧关键场景全部通过；缺字、错误遮挡、正文不可见、图片丢失、错序或截断任一项均阻断切换（CPU 截图不能代替最终帧）。
- **回归守卫**：全量 Chrome 像素（L2）和 WPT（L3）对照用于诊断，纳入关键清单（G7）的 L2 / L3 用例禁止回退与漏跑。在 G7 清单获批且守卫验证通过前，继续保留全部现行 CI 检查。

### 放行门槛与回退周期（D1、D2、D7）

- **抽样与通过率（D1、D7）**：每类切换前由 Maintainer 确认样本清单、抽样种子、最低样本数、设备、性能预算与必测分组（按语言 × 书写方向 × 格式分组，混排与脚本单列）。每份文档须通过全部预定组合才计入通过；每类及每个必测分组均须满足 **Q0 = 100%**、**Q1 ≥ 95%**（按整数交叉相乘判定，不取显示百分比舍入值）。漏跑、缺组、样本不足、工具错误或证据不足均标为未验证，不得放行。
- **共同条件**：宿主清单中的核心交互、无障碍、脚本沙箱、旧存档迁移及同设备性能对比均须通过（首次出字、翻页与滚动 P50/P95 不劣于 WebView，峰值内存不超过预算）。私有样本、截图、路径与原文只留本机，交付记录只留脱敏摘要与版本/证据编号。
- **切换、观察与删除（D2）**：禁止按语言分流。按内容类型逐类切换；查词弹窗以单次查询的整窗为单位，含未验收条目时整窗保留 WebView。达标后默认启用并保留整类回退开关**一个完整发布周期**；期间出现严重缺陷立即回退，修复后重新验收与观察。期满复核无阻断项后再删除旧 WebView 实现与回退开关（不得误删仍被其他入口共用的资源）。最终交付以发布版本中旧实现与开关均已删除为准。
