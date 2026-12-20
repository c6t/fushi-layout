# fushi-layout Agent Rules

AI 代理（Claude / Codex / Gemini 等）进入本仓库的硬规则。`AGENTS.md` 指向本文件。

- 始终用中文回复用户；代码注释、文档用中文，标识符用英文。
- 先读 [CONTRIBUTING.md](CONTRIBUTING.md)、[GOVERNANCE.md](GOVERNANCE.md)、[docs/typography-specs.md](docs/typography-specs.md)、[docs/conformance.md](docs/conformance.md)。
- **核心导向**：替换 WebView 的目的是参照各语种 W3C 排版规范（[JLREQ](https://www.w3.org/TR/jlreq/)、CLREQ、KLREQ、ALREQ、SEALREQ、ILREQ、TLREQ、MLREQ）做出**超越 WebView 的出版级显示效果**。文字排版、断行、注音与字形度量一律优先遵循语言规范与精确度量（`GlyphMetricsBackend::Exact`）；严禁为迁就浏览器的未实现特性或定点舍入怪癖而阉割引擎排版效果，旧版复刻 WebView 文字怪癖的规则与基线直接归档。
- 第三方内容（MDX 词典、Anki 卡片模板等）默认开启多语种规范排版增强，仅在作者 CSS 显式声明关闭时遵从作者样式退回。
- 按机制实现与修复：先定位背后的排版规范条款或布局机制，配套补充规范不变量测试或自绘对照；严禁用特例分支、放宽断言、删减检查来掩盖问题。
- `crates/fl_tree` 是公共契约：改它要同步 `conformance/reference/extract.mjs`、升 `SCHEMA`，先开 issue。
- 词典格式与能力只在 `conformance/dictionaries.toml` 登记一次（同样要有冒烟用例与格子）；词典语料只写原创内容。
- 语言支持只在 `conformance/scripts.toml` 登记一次；新文字 / 特性必须同时有冒烟用例与 `ratchet.json` 格子，否则覆盖守卫红。
- 函数要有明确类型签名；Rust 禁 `unsafe`（workspace lint `unsafe_code = "deny"`），确需时开 issue 讨论边界。
- 提交前 `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`；只 stage 相关文件，不 `git add -A`。
- 合并由任一 Maintainer（@hajisensai 或 @W1ght）决定，可以合并自己的 PR，不需要第二个人审批；代理只在其中一人明确指示后才合并。
