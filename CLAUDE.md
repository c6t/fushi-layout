# fushi-layout Agent Rules

AI 代理（Claude / Codex 等）进入本仓库的硬规则。`AGENTS.md` 指向本文件。

- 始终用中文回复用户；代码注释、文档用中文，标识符用英文。
- 先读 [CONTRIBUTING.md](CONTRIBUTING.md)、[GOVERNANCE.md](GOVERNANCE.md)、[docs/conformance.md](docs/conformance.md)。
- 「完美」只认对照结果：`cargo test` + 受影响格子的对照通过数（Q2 沿用 1/64 px 逐格只升不降，交付切换按 [GOVERNANCE.md](GOVERNANCE.md#切换门槛) 的 Q0–Q3 口径）。不许用特例分支、放宽容差、删用例、改参考答案让对照变绿。
- 按类修：一个对照失败先问「是哪个机制让这一类失败出现」，修机制，并在 PR 里列出同类变绿的用例。
- 先查规范与上游：PR 写明规范条款、参考文件与版本、差异原因；移植前逐文件核实许可并登记到 `THIRD_PARTY_NOTICES` 第 4 节，AGPL / GPL 项目只看行为不抄代码。能用现成 crate 不手写（新依赖须过 `third_party/dependency_audit.json` 审计）。
- 止损与聚焦：以通过数为目标的工作包连续三轮没有让通过数上升就停下写根因报告；每个 PR 须说明推进了哪个工作包及哪类内容的切换门槛。
- `crates/fl_tree` 是公共契约：改它要同步 `conformance/reference/extract.mjs`、升 `SCHEMA`，先开 issue。
- 词典格式与能力只在 `conformance/dictionaries.toml` 登记一次（同样要有冒烟用例与格子）；词典语料只写原创内容。
- 语言支持只在 `conformance/scripts.toml` 登记一次；新文字 / 特性必须同时有冒烟用例与 `ratchet.json` 格子，否则覆盖守卫红。
- 函数要有明确类型签名；工作区默认禁 `unsafe`（`unsafe_code = "deny"`），按 D5 / [#145](https://github.com/hajisensai/fushi-layout/issues/145) 仅在 `crates/fl_ffi` 的 C ABI 最小边界局部允许 `unsafe`（逐处写明安全前提），其余 crate 继续禁 `unsafe`。
- 提交前 `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`；只 stage 相关文件，不 `git add -A`。
- 合并由任一 Maintainer（@hajisensai 或 @W1ght）决定，可以合并自己的 PR，不需要第二个人审批；代理只在其中一人明确指示后才合并。
