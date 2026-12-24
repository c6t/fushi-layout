# 本机文档级汇总

复用 [Fushi 弹窗](../../../docs/conformance.md#fushi-宿主对照本机) 和 [阅读器](../reader/README.md) 的 Chromium 与引擎 fl-tree/2 文件。运行前固定输入范围、样本数、文字、方向、格式和组合。真实清单、转储及断点文件保留在仓库外或忽略的 `conformance/local-dict/`，不要提交。

```sh
cargo build -p fl_conformance
node --test conformance/hosts/corpus/report.test.mjs
node conformance/hosts/corpus/report.mjs <manifest.local.json> <fl-conformance 可执行文件>
```

默认只读取仓库的 `conformance/local-dict/` 直属的 `.local.json` 清单。若清单位于子目录或仓库外，先将环境变量 `FL_CORPUS_ROOT` 设为清单所在目录的绝对路径。清单内的 JSON 文件使用相对路径，不允许跨出清单目录。比对器限 Cargo 目标目录的 release 或 debug 下的 fl-conformance，省略时使用 release。自定义目标目录请设置 `CARGO_TARGET_DIR`。报告只含固定枚举与计数。

同一入口支持 `popup`、`reader`、`srs`、`lyrics`、`manga`、`tools`。一类一份清单，分组顺序由清单预先确定，输出只包含组序号、最低数量和计数。下面的 `v` 在实际使用时须替换为完整 variant。每个文档只出现一次，必测组合全过才计通过。缺样本、坏文件和工具错误返回 2，有失败或缺断点返回 1，静态检查全过返回 0。

```json
{"category":"reader","groups":[{"minimum":1,"variants":["v"],"documents":[
  {"id":"d01","samples":{"v":{"reference":"ref/a.json","actual":"out/a.json","breaks":"breaks/a.json"}}}
]}]}
```

可选的独立断点文件需包含同一 `case_id`、`variant`、`reference` 与 `actual`。两端分别提供 `lines` 和 `columns`，按阅读顺序列出每行与每栏首个可见字素的三元组 `[元素路径, 文本节点下标, UTF-16 偏移]`，单栏也需记录起点。检查器验证锚点存在、无重复且次序一致。检查器无法证明外部提供的断点列表没有漏项，验收前还需核实采集端。未提供独立证据时几何候选保持未验证。

`q0Text` 仅比较同构正文中有矩形的文本节点及其字素序列，不含实际绘制、脚本展开、运行时预算、可访问性或截图。无可见文本的参考页不可据此验收。Q0 运行时、Q3、交互与性能保持 null。该命令不作生产切换决定。

## 生成试验表

将上面命令的标准输出保存到本机 JSON，先运行 `node tools/scoreboard.mjs --preview <报告.json> ...`。一类一份，所有要保留的类别必须在同一次调用提供。确认 README 的平台、版本和样本说明与本批对应后，用 `--write` 更新标记之间的表格，`--check` 验证结果。输出只含固定类别、数字和固定状态文案，其他字段不会进入表格。脚本只生成试验表，不自动变更切换进度。

## 复跑 Fushi 的公开模板

输入来自 [Fushi cdde696](https://github.com/hajisensai/Fushi/tree/cdde696a517cb88933ac9ab876da95ddab850d6d/fushi)，使用应用自身的生成器和内置样本。查词弹窗 1 页、歌词横竖排 2 页、漫画的鼠标与触屏横竖排 4 页、卡片正反面 2 页、工具预览 1 页。阅读器的独立测试见[章节和书脊对照](../reader/README.md)。

### 生成输入

在本仓库根目录设置 `FUSHI_APP`，指向上述检出的 `fushi` 子目录。使用应用指定的 Flutter、已准备的 Dart 依赖和本机原生库。测试把结果写入随机创建的临时目录，只把 18 个文件的名字和摘要登记到 [templates.lock.json](templates.lock.json)。测试不读取用户词典、媒体、数据库或书架。

```sh
set -eu
layout="$PWD"
test "$(git -C "$FUSHI_APP" rev-parse HEAD)" = cdde696a517cb88933ac9ab876da95ddab850d6d
node conformance/fonts/fetch_fonts.mjs
node --test conformance/hosts/corpus/templates.test.mjs
(
  cd "$FUSHI_APP"
  dart tool/heavy.dart --here -- "$(command -v flutter)" test --no-pub -r expanded \
    "$layout/conformance/hosts/corpus/dart/public_templates_test.dart"
)
```

### 独立加载与比较

将输出中 `FL_PUBLIC_DIR=` 后的路径设为同名环境变量。生成与复跑须使用同一系统临时目录；只接受它实际列出的直接子目录，不能用联接、链接或转存目录。`FL_CHROME` 指向本机 Chrome for Testing。原生宿主使用 [#241](https://github.com/hajisensai/fushi-layout/pull/241) 的控制台计数与输入能力协议。可在联合工作区构建，也可将 `CARGO_TARGET_DIR` 指向提供该协议的独立构建目录。缺少协议时检查失败。不能把缺项当作零错误。

```sh
cargo build --locked --release -p fl_host --example fl_view_host
FL_CHROME="$FL_CHROME" node conformance/hosts/corpus/templates.mjs "$FL_PUBLIC_DIR"
```

- 加载前逐一检查普通文件、字节上限、锁定摘要和 UTF-8 文档。资源按页面、用途和路径单独授权。浏览器和原生宿主都只得到清单内的输入。临时目录有额外文件、文件链接、资源缺失或版本不符时直接失败。
- 两端分别核验正文、几何和资源请求。9 个有脚本的页面须无异常、控制台错误、失败断言和静态回退。原生端解码并校验整幅 PNG、语义标签、26 个搜索请求和版本一致的命中。查询后再次取帧，必须与查询前逐字节相同。漫画逐字检查行进方向，触屏模式把拖动留给翻页，仍须支持搜索高亮。
- 报告里的 `host.css` 依次记录未知属性、未知规则、拒绝的选择器和不支持的值。保留原始计数，以便复核具体能力。两端字形和几何允许按各自的排版规则计算。本项没有用互相相等的截图代替语种规范断言。
- 这十页是可公开复跑的应用模板。真实内容抽样、同设备性能与发布切换有不同的验收条件，不能把这些页面计入用户语料。另见[五类宿主同机采样](../../../docs/host-device.md)。
