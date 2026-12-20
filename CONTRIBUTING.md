# 参与贡献

English contributions are welcome; maintainers reply in the language you write in when they can.

## 1. 先认领，再动手

- 工作单位是 **「文字 × 特性」格子**（如 `arabic/joining`、`japanese/vertical-ruby`），见 [conformance/scripts.toml](conformance/scripts.toml) 和 [docs/scripts.md](docs/scripts.md)。
- 在对应 issue 下留言认领（没有就用「Script / feature support」模板开一个），维护者会 assign 给你。**一个格子同时只有一个认领人**；14 天没有进展的认领会被释放。
- 想长期负责一个文字：在 `scripts.toml` 该文字的 `owners` 里加上自己的 GitHub 账号，并在 `.github/CODEOWNERS` 加上 `conformance/corpus/**/<文字>/` 一行，随 PR 提交。owner 负责审该文字相关 PR、裁定该文字的参考引擎分歧初审。

## 2. 一个 PR 只做一类事

- 修对照失败时，修的是**产生这类失败的机制**，不是只让报上来的那个用例变绿。PR 描述里写清：根因在哪、同类还有哪些用例因此变绿，以及本 PR 推进了 [docs/roadmap.md](docs/roadmap.md) 中的哪个工作包与哪类内容的切换门槛。
- **先查规范和上游**：PR 写明规范条款、参考文件与版本、差异原因。移植前逐文件核实许可并登记到 `THIRD_PARTY_NOTICES` 第 4 节；不明许可的代码不得复制，AGPL / GPL 项目（如 Vivliostyle、KOReader）只看行为、不抄代码。能用现成 crate 就不手写，新依赖须通过 `third_party/dependency_audit.json` 审计。
- **止损规则**：以对照通过数为目标的工作包连续三轮没有让通过数上升时，停下来写清现象、已排除的原因与怀疑的上游差异，交回认领人或请审查者定根因，不继续盲试。
- 禁止：为某个用例写特例分支、放宽容差、删用例、改参考答案来让对照变绿。容差与参考答案只能通过 [GOVERNANCE.md](GOVERNANCE.md) 的决策流程改。
- 公共契约（`crates/fl_tree` 的转储格式、`fl_host` / `fl_ffi` 对外 API、显示帧协议）的修改必须先开 issue 讨论。工作区默认 `unsafe_code = "deny"`，仅按 D5 / [#145](https://github.com/hajisensai/fushi-layout/issues/145) 在 `crates/fl_ffi` 的 C ABI 最小边界局部允许 `unsafe`（逐处说明安全前提）。

## 3. 本地必须通过

**推送前运行 preverify**：

```sh
node tools/preverify.mjs
```

它按 CI 的口径一次跑完 `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`（Windows 上再加 `windows-skia` feature 跑一遍）、`cargo test --locked`、覆盖与 ratchet 守卫、内置第三方 crate 守卫、第三方许可声明，以及全部 `.mjs` 语法检查和 Node 单测（真浏览器测试除外）。互不依赖的步骤并行跑，任何一步失败就停下，最后打印汇总；各步日志写在 `target/preverify/logs/`。

- 改了 `crates/`、`third_party/`、`Cargo.*` 或 `conformance/{corpus,fonts,matrix.toml}` 时，还会做一次确定性转储，并和 main 最新一次 CI 的同平台摘要比对（需要已登录的 `gh`）。比出差异只作提示，加 `--strict-baseline` 才判红。`--determinism always|never` 可以强制开或关。
- 在 Windows 上，如果装了带 cargo 和 node 的 WSL 发行版，会把同一份工作区放进 WSL，跑一遍 Linux 版 `cargo test` 和确定性转储，再和 Windows 的转储逐字节比对，不一致判红。`--wsl never` 可以关掉。
- `--pixel`（仅 Windows）：跑 Windows 原生绘制端测试；同时给了 `--chrome` 或 `--reference` 时，再用 `windows-skia` 和 `FL_GLYPH_METRICS=directwrite` 跑像素基准，结果只作报告。
- `fl_script` 的墙钟上限测试在 debug 构建下会随机器负载抖动，所以 preverify 用 `--release` 跑这个 crate，其余 crate 和 CI 一样用 debug。

改了引擎或语料时，再跑对照（见 [docs/conformance.md](docs/conformance.md)），并在 PR 里贴出受影响格子的前后通过数。

PR 在主仓库只跑必需检查；跨平台确定性矩阵与 `webkit-host` 由维护者推到 fork 上跑（`node tools/ci_offload.mjs push|status <PR 号>`）。合并条件是主仓库必需检查通过，且 fork 上同一 SHA 的 `determinism-compare` 与 `webkit-host` 通过，见 [docs/conformance.md](docs/conformance.md#跨平台确定性)。

## 4. 通过率只升不降

`conformance/ratchet.json` 记录每个格子的通过数，CI 里任何格子下降都判红。你的改动让通过数上升时，用

```sh
cargo run -p fl_conformance -- ratchet bump conformance/ratchet.json <本次结果.json>
```

把基线抬上去，和改动在同一个 PR 里提交。

## 5. 语料

- 词典用例放 `conformance/corpus/dict/<格式>/`，只写原创内容；真实词典（受版权保护）只在本机对照，回报通过数并在 `dictionaries.toml` 的 `[[targets]]` 登记词典名。
- 新用例放 `conformance/corpus/<类别>/<文字>/`，只用 `conformance/fonts/fonts.css` 里的锁定字体（用 `var(--fl-font-<文字>)`），不写 `serif` 等通用族——参考端遇到系统字体回退会直接判失败。
- 失败用例先缩到最小再提交（最小复现比整本书有用）。
- 语料必须可以按 MPL-2.0 或与之兼容的更宽松许可再分发；不提交受版权保护的书籍正文。

## 6. 提交

- 提交信息写真实改动；与 Fushi 主仓库一致使用 Conventional Commits 前缀（`feat:` / `fix:` / `test:` / `docs:` / `chore:`）。
- 贡献按 inbound = outbound 原则以 MPL-2.0 授权，不需要另签 CLA。

## 7. AI 代理

AI 代理（Claude / Codex 等）提交的 PR 同样遵守本文件；代理入口规则见 [CLAUDE.md](CLAUDE.md)。
