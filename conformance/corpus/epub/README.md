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
| `layout` | 9 | `css-epub-*`：EPUB 前缀 CSS 属性（断字、CJK 断行、末行对齐、纵中横、字形方向、全角转换、下划线位置、断词、书写模式） | 内容文档锁定字体后进 L1；接入前需按 WPT 的方式改编字体 |
| `pagination` | 6 | `rendition:flow` 的 paginated / scrolled-continuous / scrolled-doc、固定版式忽略 flow、`layout` 缺省值、`align-x-center` 逐页居中 | 阅读系统行为，结果格式 `fl-epub-rs/1` |
| `reading-order` | 6 | 书脊顺序、重复引用、`linear="no"`、`page-progression-direction`（缺省 / ltr / rtl） | 同上；`checks` 含 `spine` 的由 `hosts/reader/w3c.py --check-host` 核对 |

`checks` 列出已经接入的自动检查。同一本书可以同时验证书脊和版式，按检查名分别计入报告。未登记、漏项和执行失败均不计通过。

未收录 `css-epub-text-emphasis`，因为它自带字体文件 `KentenGeneric.otf`，而上游许可声明只覆盖 EPUB、Markdown、HTML 文档，字体的许可需要另行确认。固定版式（`lay-fxl-*`、`fxl-*`）、媒体覆盖（`mol-*`）、脚本（`scr-*`）等与排版引擎无关的用例也没有收录。

## 阅读视口与分页

在仓库根目录准备好清单中的 `pagination` 组、锁定字体、Python 3.10 以上版本和 Flutter，然后执行下列命令。

```sh
node conformance/fonts/fetch_fonts.mjs
cargo build --locked --release -p fl_host --example fl_view_host
(cd bindings/flutter && flutter pub get && cd example && flutter pub get)
python3 -B -m unittest discover -s conformance/corpus/epub
python3 -B conformance/corpus/epub/check_pagination.py
```

可以通过 `--books` 指定含许可的离线目录，通过 `--host` 指定已经构建的 `fl_view_host`。脚本核验许可、ZIP 条目和 SHA-256，读取 6 本测试书的 OPF 和 20 个书脊位置。只处理锁定样本内的 XHTML 和已知样式。口径与原生加载器分别统计的学习单位一致时才能加载。

导出只存放在临时目录。Noto Serif 同时注册为正文字体和宿主后备，覆盖 UA 样式为 `code` 指定的通用族。两张固定页的 `fixed.css` 指向原书未附带的 STIX 字体，加载器保留定位声明，用同一份 Noto Serif 替代缺失的字面。此组考察内容视口和交互，不对替代字体作视觉等价声明。

Flutter 测试直接启动包会话，实际翻页、跨章滚动和回翻，并在组件树读取页面边界。另测左右页留白、无缝对开、第二页加载失败以及滚动与换章手势的分工。报告只记录锁定书的结果，检查名见[分页规范](../../../docs/pagination.md)。补充交互用例的变体不计入原书数量。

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

## 升级上游提交

1. 改 `upstream.commit` 与 `date`；
2. 用 GitHub 的 git trees 接口列出新提交下各用例目录的文件，重新计算 sha256 并写回 `files`；
3. 运行 `--check-upstream`，确认全部摘要一致；
4. 上游许可有变化时同步更新 [LICENSE](LICENSE) 与 `license_notice_sha256`。
