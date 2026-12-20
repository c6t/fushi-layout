//! fushi-layout 对照框架。标准见 `docs/conformance.md`。
//!
//! - [`diff`]：L1 布局树比对（参考引擎 vs 被测引擎）。
//! - [`fuzz`]：CSS 子集模糊用例生成与失败用例自动 delta 缩减。
//! - [`fuzz_run`]：fuzz 校验命令约定与「生成 → 对照 → 缩减 → 归档」流水线。
//! - [`pair_run`]：对同一用例成对运行参考端与被测端并比对，统一退出码约定。
//! - [`local_dict`]：本地受版权词典抽样对照与隐私脱敏汇总。
//! - [`pixel`]：L2 像素比对（字形边缘掩码 + 非边缘零差异）与 L3 逐像素比对。
//! - [`ratchet`]：每个「文字 × 特性」格子的通过数只升不降。
//! - [`coverage`]：Fushi 界面语言全部落到 T0 文字、每个 T0 文字有冒烟语料、每个特性有守卫格子。
//! - [`critical`]：关键 L2 / L3 回归清单（G7）校验与防回退/防漏跑守卫。
//! - [`dictionaries`]：Fushi 能导入的词典格式全部登记、每种格式有冒烟语料、每项能力有守卫格子。
//! - [`matrix`]：对照矩阵展开（`[[core]]` 全量 + 确定性 pairwise 两两覆盖）。
//! - [`runner`]：批量对照运行器与 `ratchet` 结果汇总。
//! - [`tool_path`]：外部命令（node、平台 shell）的绝对路径解析。

pub mod coverage;
pub mod critical;
pub mod dictionaries;
pub mod diff;
pub mod fuzz;
pub mod fuzz_run;
pub mod local_dict;
pub mod matrix;
pub mod pair_run;
pub mod pixel;
pub mod ratchet;
pub mod runner;
pub mod tool_path;
