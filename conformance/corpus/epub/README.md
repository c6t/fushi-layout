# W3C EPUB 3 测试集（锁定子集）

本目录登记从 W3C [epub-tests](https://github.com/w3c/epub-tests) 引入的阅读器测试，对应 [#44](https://github.com/hajisensai/fushi-layout/issues/44) 第一部分。分页规范见 [docs/pagination.md](../../../docs/pagination.md)。

## 上游固定版本与许可

- **上游仓库**：`https://github.com/w3c/epub-tests`
- **固定提交**：`41a08f90ec71ae3d57bce69f1c69949f884bdca5`（2026-12-10）
- **许可协议**：上游 `LICENSE.md` 声明全部文档（EPUB、Markdown、HTML）按 [W3C Software and Document License](https://www.w3.org/copyright/software-license-2023/) 授权，允许复制、修改、再分发，条件是保留许可全文与原有声明，修改时注明出处。全文见同目录 [LICENSE](LICENSE)。打包产物旁边另放一份上游 `LICENSE.md`。
- **入库方式**：与 [WPT 子集](../wpt/README.md)一样锁定上游提交，并登记每个文件的 sha256。不同的是正文不进版本库：[epub-tests.json](epub-tests.json) 只存路径和摘要，拉取脚本把文件下载到被忽略的 `conformance/out/epub-tests/`。这些用例原样使用，不做任何改编；要改编（例如锁定字体）时，按 WPT 的做法把改编后的文件放进本目录，并在清单里写明改编说明。

## 用例与分组

清单的每个用例对应上游 `tests/<目录>`，共 21 个，分三组：

| 分组 | 数量 | 内容 | 对照层 |
|---|---:|---|---|
| `layout` | 9 | `css-epub-*`：EPUB 前缀 CSS 属性（断字、CJK 断行、末行对齐、纵中横、字形方向、全角转换、下划线位置、断词、书写模式） | `check_layout.py` 比较 L1、显示帧与独立规范断言 |
| `pagination` | 6 | `rendition:flow` 的 paginated / scrolled-continuous / scrolled-doc、固定版式忽略 flow、`layout` 缺省值、`align-x-center` 逐页居中 | 阅读系统行为，结果格式 `fl-epub-rs/1` |
| `reading-order` | 6 | 书脊顺序、重复引用、`linear="no"`、`page-progression-direction`（缺省 / ltr / rtl） | 同上；`checks` 含 `spine` 的由 `hosts/reader/w3c.py --check-host` 核对 |

`checks` 列出已经接入的自动检查。同一本书可以同时验证书脊和版式，按检查名分别计入报告。未登记、漏项和执行失败均不计通过。

未收录 `css-epub-text-emphasis`，因为它自带字体文件 `KentenGeneric.otf`，而上游许可声明只覆盖 EPUB、Markdown、HTML 文档，字体的许可需要另行确认。固定版式（`lay-fxl-*`、`fxl-*`）、媒体覆盖（`mol-*`）、脚本（`scr-*`）等与排版引擎无关的用例也没有收录。

## 拉取与校验

```sh
# 下载、逐文件校验 sha256、打包成 EPUB：conformance/out/epub-tests/books/*.epub 与 index.json
node conformance/corpus/epub/fetch_epub_tests.mjs
# 之后只用本地缓存
node conformance/corpus/epub/fetch_epub_tests.mjs --offline
# 只打包某一组
node conformance/corpus/epub/fetch_epub_tests.mjs --group reading-order
# 忽略缓存重新下载，比对上游摘要（升级提交前后手动跑）
node conformance/corpus/epub/fetch_epub_tests.mjs --check-upstream
# 离线单测：清单结构、CRC-32、确定性打包
node --test conformance/corpus/epub/fetch_epub_tests.test.mjs
```

打包规则：`mimetype` 放在第一项，所有条目都用 STORED（不压缩），时间戳固定为 1980-01-01，不带扩展字段，所以同一份清单在任何机器上打出的书逐字节相同。

## 字素、显示帧与前缀 CSS

在仓库根目录用 Python 3.10 或以上版本执行。先按上面的命令打包 `layout` 组并安装仓库锁定字体。

```sh
node conformance/fonts/fetch_fonts.mjs
cargo build --locked --release -p fl_engine --bin fl-engine
python3 -B conformance/corpus/epub/check_layout.py --engine target/release/fl-engine
```

`--books` 可指向含 `LICENSE.md` 的离线打包目录。脚本核对许可和每本书的所有条目、顺序与 SHA-256，按 OPF 书脊读取 9 本书的 16 个内容页。在临时目录注入经清单核对的 Noto Serif 与 Noto Sans JP。正文、规则次序和文字示例不变。原书、去除等价后备声明的前缀版本、仅采用标准属性的版本分别比较 L1 与 `fl-display/2`。相同输入只渲染一次。结果按 `fl-epub-rs/1` 输出，每本均须同时通过 `layout`、`frame`、`behavior`。

| 验证内容 | 独立断言 |
|---|---|
| 断字和断词 | 在 144 像素窄栏核对手动软连字符的位置、自动断点与实际绘出的 U+2010 字形，并检查禁止断字、普通英文与 break-all 的区别 |
| 日文禁则 | 在 192 像素和常用宽度逐行检查「々」「ぁ」。上游文字说明与 [CSS Text 3 §5.3](https://www.w3.org/TR/css-text-3/#line-break-property) 不一致的部分按规范判断，normal 与 strict 禁止这两个行首，loose 允许 |
| 书写模式与纵中横 | 检查数字在组内的方向、字素坐标、行进方向、列的推进方向及日文和西文字形的矩阵 |
| 末行、全角与下划线 | 检查实际行首尾空白、转换字形和线条相对基线、竖排列的位置 |

[EPUB 3.3 附录 E.1.1](https://www.w3.org/TR/epub-33/#sec-css-prefixed-writing-modes-text-orientation) 所列的旧字形方向仅在相应的 EPUB 属性上生效。旧 `-epub-text-combine: horizontal <number>` 没有可直接替换的无前缀值。引擎按 [CSS Writing Modes 2010 §7](https://www.w3.org/TR/2010/WD-css3-writing-modes-20101202/#text-combine) 比较整个元素的可见扩展字素簇数。超限保持普通竖排。合字、跨标签和横排对照由 `vertical.rs` 补测。

## 升级上游提交

1. 改 `upstream.commit` 与 `date`；
2. 用 GitHub 的 git trees 接口列出新提交下各用例目录的文件，重新计算 sha256 并写回 `files`；
3. 运行 `--check-upstream`，确认全部摘要一致；
4. 上游许可有变化时同步更新 [LICENSE](LICENSE) 与 `license_notice_sha256`。
