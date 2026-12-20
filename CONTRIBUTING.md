# 参与贡献

English contributions are welcome; maintainers reply in the language you write in when they can.

## 1. 先看规范与认领

- 本引擎以各语种 W3C 排版规范（[JLREQ](https://www.w3.org/TR/jlreq/)、CLREQ、KLREQ、ALREQ 等）为第一权威，目标是做出超越 WebView 的出版级显示效果，详见 [docs/typography-specs.md](docs/typography-specs.md) 与 [GOVERNANCE.md](GOVERNANCE.md)。
- 工作单位是 **「文字 × 特性」格子** 或 [路线图](docs/roadmap.md) 工作包，文字清单见 [conformance/scripts.toml](conformance/scripts.toml) 和 [docs/scripts.md](docs/scripts.md)。
- 在对应 issue 下留言认领（没有就用「Script / feature support」模板开一个），维护者会 assign 给你。**一个格子同时只有一个认领人**；14 天没有进展的认领会被释放。
- 想长期负责一个文字：在 `scripts.toml` 该文字的 `owners` 里加上自己的 GitHub 账号，并在 `.github/CODEOWNERS` 加上 `conformance/corpus/**/<文字>/` 一行，随 PR 提交。owner 负责审该文字相关 PR、审查该文字排版规范对齐情况。

## 2. 一个 PR 只做一类机制

- 实现排版特性或修回归时，针对的是**规范条款背后的通用机制**，不是只让单个样例通过。PR 描述里写清：对应哪条规范（如 JLREQ §3.3.7）、根因与机制、新增了哪些规范不变量测试。
- 禁止：为迁就浏览器（Chromium / WebKit）未实现的规范或定点舍入缺陷而降级引擎排版质量；禁止写特例分支、放宽断言或静默删检查。旧版复刻 WebView 文字怪癖的用例变动按 [GOVERNANCE.md](GOVERNANCE.md) 归档并替换为规范断言。
- 公共契约（`crates/fl_tree` 的转储格式、引擎对外 API）的修改必须先开 issue 讨论。

## 3. 本地必须通过

**推送前运行 preverify**：

```sh
node tools/preverify.mjs
```

它按 CI 的口径一次跑完 `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`（Windows 上再加 `windows-skia` feature 跑一遍）、`cargo test --locked`、覆盖与 ratchet 守卫、内置第三方 crate 守卫、第三方许可声明，以及全部 `.mjs` 语法检查和 Node 单测（真浏览器测试除外）。互不依赖的步骤并行跑，任何一步失败就停下，最后打印汇总；各步日志写在 `target/preverify/logs/`。

- 改了 `crates/`、`third_party/`、`Cargo.*` 或 `conformance/{corpus,fonts,matrix.toml}` 时，还会做一次跨平台确定性转储，保证同一输入在各平台逐字节一致。
- 在 Windows 上，如果装了带 cargo 和 node 的 WSL 发行版，会把同一份工作区放进 WSL，跑一遍 Linux 版 `cargo test` 和确定性转储，再和 Windows 的转储逐字节比对，不一致判红。`--wsl never` 可以关掉。
- `fl_script` 的墙钟上限测试在 debug 构建下会随机器负载抖动，所以 preverify 用 `--release` 跑这个 crate，其余 crate 和 CI 一样用 debug。

PR 在主仓库只跑必需检查；跨平台确定性矩阵由维护者推到 fork 上跑（`node tools/ci_offload.mjs push|status <PR 号>`），见 [docs/conformance.md](docs/conformance.md#跨平台确定性)。

## 4. 守卫与回归

- `conformance/scripts.toml`、`conformance/dictionaries.toml` 与 `conformance/ratchet.json` 由 `fl-conformance coverage` 守卫结构完整性。
- 容器盒布局（Flex / Grid / Table / Cascade）与已落地的语种规范不变量单测严禁回退。

## 5. 语料

- 词典用例放 `conformance/corpus/dict/<格式>/`，只写原创内容；真实词典（受版权保护）只在本机测试，回报脱敏指标并在 `dictionaries.toml` 的 `[[targets]]` 登记词典名。
- 新用例放 `conformance/corpus/<类别>/<文字>/`，只用 `conformance/fonts/fonts.css` 里的锁定字体（用 `var(--fl-font-<文字>)`），不写 `serif` 等通用族，保证各平台字体度量与字形完全可复现。
- 用例必须可以按 MPL-2.0 或与之兼容的更宽松许可再分发；不提交受版权保护的书籍正文。

## 6. 提交

- 提交信息写真实改动；与 Fushi 主仓库一致使用 Conventional Commits 前缀（`feat:` / `fix:` / `test:` / `docs:` / `chore:`）。
- 贡献按 inbound = outbound 原则以 MPL-2.0 授权，不需要另签 CLA。

## 7. AI 代理

AI 代理（Claude / Codex / Gemini 等）提交的 PR 同样遵守本文件；代理入口规则见 [CLAUDE.md](CLAUDE.md)。
