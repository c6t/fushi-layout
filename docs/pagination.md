# 原生分页规范（草案）

本文落实 [#44](https://github.com/hajisensai/fushi-layout/issues/44) 的第二、三部分：阅读器分页由引擎**原生**实现。本文规定分页要遵守的规则、引擎的实现机制，以及怎样和参考端对照。EPUB 阅读系统层面的测试集见 [corpus/epub](../conformance/corpus/epub/README.md)，阅读器宿主见 [hosts/reader](../conformance/hosts/reader/README.md)。

## 依据与仲裁

| 主题 | 规范 |
|---|---|
| 碎片化模型、断点种类、`break-*`、`orphans` / `widows`、`box-decoration-break` | [CSS Fragmentation 3](https://www.w3.org/TR/css-break-3/)（`always` 等新增取值见 [Level 4](https://www.w3.org/TR/css-break-4/)） |
| 分栏容器与栏盒 | [CSS Multi-column Layout 1](https://www.w3.org/TR/css-multicol-1/) |
| 页盒、`@page`、页边距、左右页 | [CSS Paged Media 3](https://www.w3.org/TR/css-page-3/) |
| 书脊顺序、`linear`、翻页方向、`rendition:*` | [EPUB 3.3](https://www.w3.org/TR/epub-33/)、[EPUB Reading Systems 3.3](https://www.w3.org/TR/epub-rs-33/) |

仲裁顺序按 [GOVERNANCE](../GOVERNANCE.md)：规范明确的按规范，未定的按 Chromium，Chromium 与 WebKit 的分歧记进 `conformance/divergences.toml`。Chromium 的打印输出与 Fushi 现有的多栏模拟分页只是对照手段，不是参考答案本身。

## 模型

- **碎片化上下文**有两种：分栏（column）与分页（page）。引擎内部用同一套断点算法，只靠种类参数区分哪些 `break-*` 取值生效（`crates/fl_engine/src/columns.rs` 的 `FragmentationKind`）。
- **碎片容器**（fragmentainer）在分栏里是一个栏盒，在分页里是一个页面区域（页盒减去页边距）。阅读器的一页对应一个碎片容器。
- **推进方向**：分栏的碎片容器沿行内方向依次排列：横排向右（`direction: rtl` 时向左），竖排向下（`rtl` 时向上）。分页的页面沿页面推进方向排开：横排按 `direction`，竖排沿块流方向（`vertical-rl` 向左、`vertical-lr` 向右）。EPUB 的 `page-progression-direction` 只决定翻页顺序的呈现，不改变碎片化本身。
- **块轴抽象**：引擎用逻辑块坐标描述碎片化（`column_layout.rs` 的 `Flow`）：横排沿 y 向下，`vertical-rl` 沿 x 向左（逻辑坐标取物理右边沿的相反数），`vertical-lr` 沿 x 向右。断点算法只看逻辑坐标，横排与竖排共用一套代码。
- **主书写模式**（CSS Writing Modes 3 §8）：根元素为 `horizontal-tb` 而 body 为竖排时，body 的书写模式与 `direction` 传播到视口，作为页面的主书写模式：根元素按它参与分页（整体断开，不再当作正交的不可分盒只拆子盒），页面沿它的块流方向推进（`column_layout.rs::principal_writing_mode`）。
- **浮动**：浮动不参与块级兄弟的断点，含浮动的块容器照常断开。浮动是平行流（Blink 的 parallel flow）：`column_layout.rs::place_floats` 按块起点查到所在的碎片容器，`fragment_float` 从那里起在独立的一次碎片化里像普通块一样断开（行间断点、只有高度的块按块向尺寸拆开），越过末端的部分续到下一个碎片容器的块起点；不可分的浮动（替换元素等）整体放置，放不下时排版期就断在它之前（`floats.rs::place_float_in_flow`）。浮动的 `display` 按 CSS Display 3 块化后再判断可不可分。
- **续接部分的排除区**：Blink 在每个碎片容器里带着上一栏延续下来的排除区排版。本引擎先排在一条连续的长条上再事后分片；排除区与行盒求交依赖绝对块向位置，所以含浮动的顺序填充、定高横排分栏在排版期就把行盒排在栏坐标里（`floats.rs::align_lines_to_columns`：越过栏底的行按与碎片化一侧相同的孤行寡行规则选段内断点，移到下一栏栏顶），浮动内部的行同样如此。这样长条位置就是栏内位置，浮动续到下一栏的部分在那一栏的行盒旁边占据排除区；整个落在当前栏之后的内容（被续接的浮动挤下去的行）留在长条位置所在的那一栏（`column_layout.rs::jump`）。段内选不出断点的情形（首行放不下、本栏不从栏顶开始且没有完美断点）交给事后碎片化，这时排除区按长条位置近似。
- **分段**：跨碎片容器的盒在每个碎片容器里各有一段。L1 目前只导出各段的并集，逐段矩形依赖 [#43](https://github.com/hajisensai/fushi-layout/issues/43)，见下文「跨页元素」。

## 断点

CSS Fragmentation 3 §4 的三类断点，引擎都在块流里实现：

| 类别 | 位置 | 由谁控制 |
|---|---|---|
| A | 块级兄弟之间 | 前者的 `break-after`、后者的 `break-before`（含传播来的值） |
| B | 同一块容器里相邻行盒之间 | 容器的 `orphans` / `widows`、`break-inside` |
| C | 最后一个子盒与容器的内容边缘之间 | 容器的 `break-inside` |

### 取值与旧别名

`break-before` / `break-after` 取 `auto | avoid | avoid-page | avoid-column | column | page | left | right | recto | verso`，另接受 Level 4 的 `always`（按 `page` 处理）。`break-inside` 取 `auto | avoid | avoid-page | avoid-column`。三个属性都不继承。

旧别名的映射与 Blink（`MapFromPageBreakBetween` / `MapFromColumnBreakBetween`）一致：

| 旧属性 | 取值映射 |
|---|---|
| `page-break-before` / `page-break-after` | `always` → `page`；`auto` / `avoid` / `left` / `right` 不变 |
| `-webkit-column-break-before` / `-after` | `always` → `column`；`auto` / `avoid` 不变 |
| `page-break-inside`、`-webkit-column-break-inside` | 只接受 `auto` / `avoid` |

### 强制断点

1. **哪些取值强制断开**取决于上下文：分栏里只有 `column`；分页里是 `page`、`left`、`right`、`recto`、`verso`。连续媒体的单独分栏没有页级断点。在分页内部换页同时结束当前栏和当前排，普通换栏进入下一栏。第一个和最后一个流内子盒的页级指令能传到多栏容器外，栏级指令止于最近的栏容器（CSS Fragmentation 3 §3.1.1）。
2. **传播**（§4.1）：首个流内块子盒的 `break-before` 传播到父盒的 `break-before`，末个流内块子盒的 `break-after` 传播到父盒的 `break-after`。不可分盒（替换元素、表格、网格、行内块、嵌套分栏、正交书写模式）既不向外传播，也不在内部断开。传播到碎片化根的值不再生效，所以内容开头不会出现空页。
3. **合并**：同一断点上的多个取值按优先级合并：`auto` < `avoid-column` < `avoid-page` < `avoid` < `column` < `page` < `left` / `right` / `recto` / `verso`。优先级相同时取流中较后者，因此 `left` 与 `right` 冲突时听后一个（§4.1）。这与 Blink 的 `JoinFragmentainerBreakValues` 一致。强制取值总是压过避免取值。
4. **外边距**（§5.2）：强制断点之前的外边距截断，之后的外边距保留。非强制断点两侧的外边距都截断。
5. **整盒放得下也要断开**：子树里有强制断点的盒不能整体平移，必须逐个子盒排版。
6. **左右页**（只用于分页）：`left` / `right` / `recto` / `verso` 与 `page` 一样强制分页，**不插入空白页**：Blink（branch-heads/8127）的 `IsForcedBreakValue` 把它们都当作普通的分页断点，`PaginatedRootLayoutAlgorithm` 没有空白页，本引擎跟 Blink 走（Maintainer 裁定，`Page` 不再有 `blank` 字段）。哪一页是左页照 Blink `PageRuleCollector::IsLeftPage`：只看根元素计算样式的 `direction`，ltr 时首页是右页，rtl 时首页是左页，第 *i* 页是左页当且仅当 (*i* + 首页为左页) 为奇数。书写模式不参与：`vertical-rl` 的文档在根元素 ltr 时首页仍是右页（`paged.rs::first_page_left`、`is_left_page`）。`recto` 是首页那一侧，`verso` 是另一侧。
   - 与 css-page-3 §3.3 的差别：规范要求必要时插入空白页使内容落在指定的一侧，Blink 不这样做，本引擎同 Blink。

### 非强制断点与避免断开

引擎顺序填充：逐个放置块级兄弟，放不下时找断点。规则依据 §4.4：

1. **A 类断点**两侧都是 `auto`（或不针对当前上下文的避免值）时才是完美断点。
2. **`break-inside: avoid`**（含针对当前上下文的 `avoid-column` / `avoid-page`）以及不可分盒：放不下就整体移到下一个碎片容器。如果在新碎片容器里独占一页仍放不下，可分盒允许在内部断开；不可分盒原样溢出，保证向前推进。
3. **兄弟间的避免值与提前断点**：每个可选断点按 Blink 的断点吸引力（`BreakAppeal`）打分：完美 > 违反孤行寡行 > 违反避免。引擎在每一层碎片化盒里记录同一碎片容器中已经过的最佳断点（吸引力不低于已有者的较后断点胜出）。某处不得不自然断开、而它的吸引力低于已经过的最佳断点时，把那个断点记为**提前断点**，从头重排（Blink 的 `EarlyBreak` / `kNeedsEarlierBreak`）。重排时走到提前断点就换到下一个碎片容器，外边距按非强制断点截断。
   - 最佳断点可以是兄弟之间（A 类），也可以是段落行盒之间（B 类），包括**前一个已经分段的兄弟**留在当前碎片容器里的那几行：标题与正文要求避免断开时，前一段的末尾几行随标题一起移到下一栏，只要移走后两侧仍满足该段的孤行寡行。
   - 整块放下的盒内部的断点也参与比较（Blink 在子盒排完后上报其 EarlyBreak）。
   - 盒自身有 `break-inside: avoid` 时，盒内断点在盒内照常比较；交给外层比较时吸引力不高于「违反避免」。
   - 同一碎片容器里找不到更好的断点时，按当前断点原地断开（放宽规则）。碎片容器顶部的断点不可用，否则不会推进。
4. **B 类断点**：段落按实际行盒断开，见下节。
5. **放宽顺序**：可选断点都不满足约束时，先放宽孤行与寡行，再放宽避免断开。这与 Blink 的断点吸引力排序一致：完美 > 违反孤行寡行 > 违反避免 > 最后手段。
6. **至少推进一行**：碎片容器顶部的首行或首个不可分盒总是放得下，不会死循环。每次回退必须选取一个尚未兑现的兄弟边界或行首。可选断点的集合有限，现有断点不能重复提出，长章后续页仍使用同样的吸引力规则。

### 孤行与寡行

`orphans`（碎片容器底部至少留几行）与 `widows`（下一个碎片容器顶部至少带几行）都继承，初始值为 2，只接受正整数。断开段落时：

1. 逐行放入当前碎片容器，每经过一个行间断点就按「断点前本段在本碎片容器里的行数 ≥ `orphans`、断点后剩余行数 ≥ `widows`」给它打分（完美或违反孤行寡行）；
2. 放不下下一行时，若本碎片容器里已经过更好的断点（例如 `count - widows` 处，或段落之前的兄弟间断点），回退到那里重排；这同时覆盖了「把断点提前到 `count - widows`」与「整段移到下一个碎片容器」两种情况；
3. 在碎片容器顶部时至少放一行（放宽孤行寡行）。

行盒的几何与字形在断开时整行平移，不重新整形（分栏的栏宽不随碎片容器变化）。分页时行内尺寸不同的页按该页的宽度重排，见「逐页重排」。

### 栏首和页首的注音留白

同一块流内，上置注音可借用上一行行尾留白和折叠外边距。起始边能折叠的嵌套块可以把这部分空间传给首个流内子块。独立格式化上下文会隔断传递。平衡分栏先按独立块测量，再按碎片容器容量规划断点。

`Tracks::record_leads` 记录注音超出行盒块起始侧的尺寸。行间已经为本行注音补出的间隙随本行走，不挤占上一行的容量。下一栏或下一页没有上一栏的兄弟留白，试排与实际放置时都按当前碎片内的可用空间补差。强制换栏保留的外边距、起始内边距和 clone 重复的盒边只扣一次。首段盒起点保持在原位，行盒和绘制项一起移动。固定块尺寸不因未跨段的行内避让而扩大。

横排和竖排沿逻辑块轴使用同一规则。显式换行与普通行共用换行项定位，隐藏子树没有可平移的盒。`display:contents` 只移动后代。复跑 [ruby 专项](../crates/fl_engine/tests/ruby.rs) 可核对整段换栏、段内续行、嵌套、竖排和宽度交替的原生页。

[分栏差分工具](../conformance/hosts/reader/ruby_columns.py)在 target 下新建独立目录，生成 70 组输入并提取一次 Chrome 参考。每组用两个版本分别计算严格 L1，输出 counts.json，任何一组差异项增加都会返回非零。请先保存基线二进制，准备锁定字体和新版本工具，在仓库根目录运行。下例假定基线另存为 target/fl-engine-before.exe。

```powershell
python conformance/hosts/reader/ruby_columns.py --node (Get-Command node).Source --chrome $env:CHROME --before target/fl-engine-before.exe --after target/release/fl-engine.exe --differ target/release/fl-conformance.exe --metrics directwrite
```

## 列平衡

`column-fill: balance`（初始值），以及块向尺寸不受限（`height: auto`）的多栏容器，按 Blink `ColumnBalancer` 求栏高（CSS Multi-column Layout 1 §7.1）：

1. **内容段**：栏高不受限地试排一次，只在强制断点处换栏，得到各内容段的高度（末段含末子盒的外边距）。
2. **初始栏高**：使用列数减去内容段数就是剩余的隐式断点，逐个分给当前单栏最高的段（`DistributeImplicitBreaks`），取分配后最高的单栏高度；再与最高的不可分片段（不可分盒的整盒、段落里最高的行盒）取大，向上取整到 1/64 px。
3. **加高**：按这个栏高试排，内容需要的栏数超过列数时，把各自然断点处的空间缺口（再多多少空间就能放下越过栏底的第一个不可分片段）取最小值，加到栏高上再试（MinimumSpaceShortage / `StretchColumnBlockSize`），直到放下、没有缺口或碰到上限。加高次数有上限，只用于保证终止。
4. **上限**：显式 `height` 时栏高不超过它，容器高度不变；`height: auto` 时不超过 `max-height`，容器的内容高度取平衡后的栏高。放不下的内容进入溢出栏。

平衡发生在排版阶段（`layout_block_box` / `layout_vertical_block` 得到流内内容之后），只试排、不移动几何；求得的栏高记进 `Tracks::balanced`，碎片化阶段按它切栏，与顺序填充走同一套代码。

## 竖排分栏

竖排多栏容器的列盒行内尺寸是物理高度：内容先按栏宽（`column-width` / `column-count` 对容器内容高度求值）排成一栏，再沿块轴（物理 x）断开，各栏沿行内方向（物理 y）排开。竖排和 `sideways-rl` 在 `direction: rtl` 时首栏贴底边、向上排，`sideways-lr` 的行内轴相反。顺序填充要求块向尺寸（物理 `width`）确定；否则按上节平衡，`vertical-rl` 的内容在换成平衡栏高后整体平移，保持贴住右侧的块起始边。行盒按竖排的列（逻辑块偏移）记录，与横排的行盒共用 B 类断点。与碎片化上下文书写模式正交的盒不可分。

### 分栏线

按 [CSS Multi-column Layout 1 §4](https://www.w3.org/TR/css-multicol-1/#column-rule)，`column-rule` 的线宽、线型和颜色独立层叠。计算宽度遵循 [CSS Values 4 §6](https://www.w3.org/TR/css-values-4/#snap-a-length-as-a-border-width)。`none` 与 `hidden` 对应零宽，显式继承取得父级的计算值。立体线型按 [CSS 2.2 §17.6.3](https://www.w3.org/TR/CSS22/tables.html#table-border-styles) 处理。

- 正式分片时记录有内容的栏，包括浮动和跨栏碎片。每排仅在相邻两栏都有内容时画线，在实际栏隙中央连接内容区两端。尺寸变化的页面重新排栏。跨栏元素处中断，强制分页跳过的空栏不产生线。
- 两端扣除当前片段实际保留的边框与内边距，栏宽和起点同时扣除占位的滚动条及稳定槽。线绘制在容器边框上方、内容下方，随栏滚动和变换。即使线比栏隙更宽，也不改变栏宽、断点、滚动尺寸和命中。
- `column_rules.rs` 集成测试按像素、页内绘制命令、布局矩形和脚本读回值分别核验。

## 多栏跨页

依据 [CSS Fragmentation 3 §2.2](https://www.w3.org/TR/css-break-3/#nested-flows) 及 [CSS Multi-column Layout 1 §7.1、§8.2](https://www.w3.org/TR/css-multicol-1/)。分页可达的同轴流内多栏块，在行盒确定后与外层页一起分片。正交、行内原子、浮动和独立滚动容器仍在各自的格式化上下文内分栏。

- 首排使用该页剩余的块向空间，每个外层碎片从行内起点重新排栏。强制换页跳过的空栏只记一次跳转，栏数再大也只保存实际使用的片段。
- 页面区域耗尽时在下一页开一排。作者限制的块向尺寸耗尽后，多出的栏在行内轴上溢出。显式高度未用完的留白仍占用页面空间。边框和内边距按切片或克隆规则分配。
- `column-fill: auto` 顺序填充，`balance` 仅平衡末排，`balance-all` 逐排平衡。先固定分页位置，再同时检查候选栏高、各页的首块或首行记号。内栏的最小空间缺口逐层提供给外栏。页尾的避免断开、连字符限制及对页限制依据真实页序号判断。
- 试排复用只在一次分页请求内有效。按多栏元素、提前断点、实际查询的各排空间和页边界核对。命名页、强制影响上层栏序的换页、定高约束和续排前导区独立求解，正式放置始终重建几何。试排记录的容量只影响是否需要重新计算。
- `paged_multicol.rs` 覆盖横竖排、首尾传播、不同页宽、跨页逐簇定位和长章回退。`multicol_pages.rs` 经宿主协议验证每个学习单位都有页内位置。

## 跨栏元素

按 [CSS Multi-column Layout 1 §6](https://www.w3.org/TR/css-multicol-1/#column-span)，`column-span: all` 的流内块级盒即使在单栏模式下也建立独立格式化上下文。在最近的多栏容器中，它使用整个内容区的行内尺寸。中间的独立格式化上下文或固定定位包含块阻止跨栏，`display: contents` 本身不生成屏障。

- `column_span.rs` 把跨栏盒前后的内容分成独立的多栏行。跨栏前平衡栏高，末排沿用作者的填充模式。确定块向尺寸要先减去先前各排和跨栏盒的占用，横排与竖排沿各自块轴计算。
- 穿过跨栏盒的祖先保留首末片段及各自的装饰。空首片的外边距、边框、内边距照常占位。只有不产生栏盒的空白和脱流对象夹在两个跨栏盒之间时，两者仍可折叠外边距。不可拆块以实际高度参与栏高试排，空间不足时仍遵守碎片化规则。
- 同一栏中行内内容与块混排时，`page_anon.rs` 按盒序包裹行内段，保留透明祖先两侧的同一行。分页接续沿用块或行的起点，换到不同宽度的页面时重算栏宽。源 DOM 的文字、片段、脚本几何与命中不暴露匿名栏组。检查 `getClientRects()` 可区分真实跨栏盒和在两栏中分片的普通块。
- `column_spanners.rs` 和 `script_scroll_style.rs` 覆盖跨栏前后平衡与顺序填充、同轴嵌套、正反向竖排、保留空白、大小页交替、强制分页、动态样式与命中。

## 跨页元素

跨碎片容器的盒按 `box-decoration-break` 绘制（§5.4）：

- **`slice`**（初始值）：先按未断开的整盒绘制，再按碎片容器切开。首段之外的段没有块起始边的边框与内边距，末段之外的段没有块结束边的边框与内边距，背景按整盒延续。
- **`clone`**：每段都有完整的边框、内边距与背景（含圆角、阴影），内边距与边框占用每个碎片容器的空间，会影响断点位置。

引擎实现（`box-decoration-break` 与 `-webkit-box-decoration-break` 都解析，不继承）：

- **布局**：`clone` 的盒在每段都重复块轴两端的边框与内边距，其内容在每个碎片容器里可用的块向范围相应缩小（首段之后从碎片容器顶部让出起始侧，每段末尾让出结束侧）。断开的盒在中间各段延伸到碎片容器末端。
- **绘制**（`paint_block_fragments`）：`slice` 把各段在块轴上接回一个未断开的整盒，背景色、渐变与圆角按整盒求值后裁剪到本段；首段之外去掉起始侧边框与对应圆角，末段之外去掉结束侧边框与对应圆角。`clone` 每段各按完整的盒绘制背景、渐变、圆角、边框与阴影。竖排时块轴两端是左右两侧。
- **`slice` 的盒阴影**（`shadow.rs::enqueue_sides`）：照 Blink `PaintNormalBoxShadow` / `PaintInsetBoxShadow` 的 `sides_to_include`，断开处的边不属于本段：该边两端的圆角去掉；投影形状越过断开的边延伸（`AdjustRectForSideClipping`：外阴影在起始侧延伸 max(偏移, 0) + 模糊半径，结束侧延伸模糊半径 − min(偏移, 0)），断口处看不到阴影的边缘与衰减；外阴影再裁到「属于本段的边向外留足阴影范围、断开的边贴着盒边」的矩形（`ClipToSides`），内阴影裁到本段的内边距盒。`clone` 每段各是完整的盒，阴影不裁。
- **只有高度、没有内容的块**照 Blink 的 consumed block size 按块向尺寸拆开：块的子盒排完后，若块没有内容或块向尺寸不是 `auto`，剩余的块向尺寸像一串可断开的空间逐个碎片容器消耗（断点吸引力按 `break-inside` 计）。`break-inside: avoid` 的空块放不下时整体移到下一个碎片容器。
- **竖排的行内盒**按列（竖排的行）逐段记录片段：跨栏的行内元素每一列各是一段，碎片化时各段跟随自己那一列移动，并集取移动后各段之和（`layout.rs::layout_inline_vertical`、`column_layout.rs::move_inline_fragments`）。绘制时各段在行内轴（y）上接回一条连续的装饰盒再按本段裁剪，首段保留行内起始侧（上侧，`direction: rtl` 时下侧）的边框与圆角，末段保留结束侧（`paint_vertical_inline_surface`）。
- **行内盒的 `clone`**（`inline_clone.rs`）照 Blink：
  - 断行：续行开头仍开着的 clone 行内盒，其行内起始侧的外边距、边框与内边距计入行首位置（`LineBreaker::RecalcClonedBoxDecorations` 把 `ComputeOpenTagResult` 的尺寸加到 position_），占用本行的可用宽度。行内结束侧不参与断行：按结束侧收窄可用宽度的 `BoxDecorationBreakCloneLineBreaking` 在 Chrome 158 里是 `status: "test"`，稳定版不启用。
  - 排版：续行上的盒片段有起始边，在行尾断开的片段有结束边（`InlineLayoutStateStack::OnBeginPlaceItems` / `OnEndPlaceItems`），两侧盒边都占行内空间，行宽另加结束侧（影响 `text-align`）。引擎把这些盒边补到续行首项、断开行末项的 `InlineItem::edges` 上，片段矩形与 bidi 重排按普通盒边处理。
  - 绘制：每个片段各按完整的盒绘制背景、渐变、四角圆角、四边边框与阴影（Blink 对 clone 不按 image strip 接回），`slice` 仍把各行接回一条装饰带再裁剪。
  - 竖排的行内盒边在引擎里不占行进，竖排的 clone 只按片段绘制完整的盒。

**依赖 #43**：逐段矩形属于公共契约（`fl-tree/2` 的 `BoxNode.fragments`），由 swarm/displist 一线负责，接口尚未发布。本线只消费该接口，不自行扩展 `fl_tree`。引擎内部已经保存逐段矩形（`column_layout.rs` 的 `Tracks::fragments`）。接口发布后由导出层填写，比对器逐段比较。逐段比较至少需要以下信息，具体字段以 #43 定稿为准：

- 段所在的碎片容器序号；
- 段的 border box；
- 段是否为首段 / 末段（决定 `slice` 下哪条边有边框）。

在此之前，L1 只比较各段的并集，以及每个字素簇的矩形。字素簇不会跨段，所以丢字、重字和行的错位仍然能查出来。

## 页盒（分页上下文）

- 页面区域的尺寸取页盒减去页边距，排版视口就是页面区域（`vw` / `vh` 与初始包含块都按它求值）。
- 页面区域变化（旋转、字号变化）时，按新的可用空间从头重排，不对旧分页结果做增量修补。

### 原生分页入口（新增 API，需 Maintainer 评审）

分页入口是引擎对外 API 的**新增**（「分页」粗粒度命令，见 [architecture](architecture.md)），以加法方式扩展，不改动 `RenderOptions`、`LayoutConfig` 等已有类型的字段，**合并前须经 Maintainer 评审**：

| 新增项 | 说明 |
|---|---|
| `fl_engine::render_html_paged(html, base_dir, &RenderOptions, &PageOptions) -> Result<PagedOutput, String>` | 原生分页渲染。`RenderOptions` 的视口尺寸在这里是 `@page { size: auto }` 时的页盒尺寸 |
| `fl_engine::pipeline::render_paged(..., &Axes, &PageOptions)` | 同上，带书写模式 / 主题 / 缩放轴 |
| `fl_engine::paged::PageOptions { page_gap, margin }` | 页间距（缺省 0，页盒首尾相接）；`margin: Some([上, 右, 下, 左])` 覆盖 `@page` 的页边距。`#[non_exhaustive]`：crate 外用 `PageOptions::new().with_page_gap(..).with_margin(..)`（或 `Default`）构造 |
| `fl_engine::paged::PagedOutput { output, pages }` | `output` 与 `render_html` 的输出格式相同（显示列表 + `fl-tree/2`），`pages` 是各页信息 |
| `fl_engine::paged::Page { index, side, name, page_box, page_area }` | 页序号、左右页、页名（命名页）、页盒与页面区域矩形 |

坐标约定：所有页排成一条胶片带。第 0 页的页盒左上角在原点；第 *i* 页的页盒沿页面推进方向紧接前一页（偏移前面各页的页盒宽 + 页间距之和；各页同宽时即 *i* ×（页盒宽 + 页间距）），横排 LTR 与 `vertical-lr` 向右，横排 RTL 与 `vertical-rl` 向左（x 为负）。页面区域在页盒内按页边距偏移。于是第 *i* 页的内容与「页面区域等大、栏距 = 页盒宽 − 页面区域宽 + 页间距」的分栏容器第 *i* 栏只差一个固定平移，下文的对照方式直接适用。

实现：根元素是 `FragmentationKind::Page` 的碎片化根（`column_layout.rs::fragment_pages`），与分栏共用断点、提前断点与孤行寡行规则。`page` / `left` / `right` / `recto` / `verso` 强制断开，`column` 不强制；左右页取值不插空白页（见上文「左右页」）。各页行内尺寸不同时逐页重排，见下文「逐页重排」。

### `@page`

`@page` 规则按层叠顺序（来源、`!important`、层、出现顺序）求页面上下文的声明，`@media` 条件按调用方视口求值：

- `size`：`auto`（取调用方视口）、一或两个正长度、具名尺寸 `A5` / `A4` / `A3` / `B5` / `B4` / `JIS-B5` / `JIS-B4` / `letter` / `legal` / `ledger`，可加 `portrait` / `landscape`；非法值整条忽略（css-page-3 §7.1）。
- `margin` 与 `margin-top` / `-right` / `-bottom` / `-left`：长度、百分比（左右相对页盒宽度、上下相对页盒高度）或 `auto`（按 0）。文档没有声明时页边距为 0，阅读器的版心边距通常由宿主样式或 `PageOptions::margin` 提供。

#### 页面选择器与命名页（`page_style.rs`）

照 Blink `PageRuleCollector` 求每一页的页面上下文：

1. 页的键是（页名，是否首页，左 / 右页）（`paged.rs::PageKey`）。首页是序号 0 的页；左右页同上文「左右页」。
2. 选择器的语法照 Blink `CSSParserImpl::ParsePageSelector`：可选的一个页名（CSS 标识符，区分大小写），后接可选的**一个** `:first` / `:left` / `:right`（伪类名不区分大小写，冒号与伪类名之间不能有空白），此后只能是 `{`（`ConsumeEndOfPreludeForAtRuleWithBlock`）。所以下列写法都让整条 `@page` 规则无效：
   - `:blank`（`CSSSelector::UpdatePseudoPage` 只认 first / left / right，其余为 `kPseudoUnknown`）；
   - 逗号分隔的选择器列表（如 `@page :left, :right`）；
   - 叠加多个伪类（如 `@page chapter:first:left`），页名与伪类之间有空白（如 `@page chapter :first`）；
   - 未知伪类、带参数的伪类。
   `auto` 按页名接受，但 `page: auto` 的页没有页名，所以它永远不匹配。
3. 特异性按 Blink `SpecificityForPage`：页名 4（`kTagSpecificity`），`:first` 2，`:left` / `:right` 1；一条规则最多是页名加一个伪类（如 `chapter:first` 为 6）。
4. 命中的规则按（层，特异性，出现顺序）排序后按来源与 `!important` 层叠（与元素样式相同的层叠顺序）。
5. 页面上下文从根元素的计算样式继承（Blink `StyleForPage`），页盒的 `size` / `margin` 由此求出；不同的页可以有不同的页盒与页面区域。
6. **命名页**（css-page-3 §4.2）：`page` 属性（`auto | <custom-ident>`，继承同 Blink 的实现：按值传给子盒）。块级兄弟之间页名改变时强制分页（`column_layout.rs::page_name_changes`）；页的名字取该页上第一个内容的页名（`Columns::claim`）。

#### 逐页重排（`page_reflow.rs`）

各页的页面区域可以不同。Blink 的分页根（`PaginatedRootLayoutAlgorithm::Layout`）逐页调用 `LayoutPageContainer`：每页按本页的页面区域尺寸作碎片容器，从上一页留下的断点记号（`BlockBreakToken` / `InlineBreakToken`）续排。碎片容器的行内尺寸变了，续排的块盒就按新的可用行内尺寸求宽度，段落从断开处的文本偏移按新宽度重新断行。本引擎先整体排版再碎片化，按同样的语义分段：

1. **首段**按首页的页面区域排版并碎片化，同时记下每页起点的断点记号（`column_layout.rs::ResumeAt`）：块级盒之前（`Before`），或段落里某个行首在逻辑行缓冲区里的字节位置（`Line`）。逻辑缓冲区与行内尺寸无关，所以记号可以带进按另一宽度重排的排版。
2. 当前段里第一张行内尺寸（横排为宽，竖排为高）与本段排版尺寸不同的页 *k*：以第 *k* 页的页面区域为视口，从第 *k* 页的记号**续排**（见下文「续排窗口」）。`Line` 记号所在的段落在该位置强制断行（`Tracks::forced_line_starts`，Blink 从文本偏移续排；固有尺寸的测量不受影响）。碎片化时第 *k* 页起点之前的内容全部进入**前导区**（`column_layout.rs::Resume`：碎片容器 0，块向尺寸无限，放在胶片带之外 2^23 px 处），前导区里不发生自然断点、强制断点也不生效，只在记号处断开；其后照常碎片化，页框接在已有的 *k* 页之后。第 *k* 页之前各页的断点在上一段里已经确定（Blink 同样先排完前一页再续排），不受重排影响。
3. 重复第 2 步，直到各页都按自己的行内尺寸排过。记号不能表示的起点（断在只有高度的块的块向尺寸里，或段落首行之前）以及重排后找不到起点的情况，沿用上一段的排版，从后面的页继续找。每轮从上次找到的页之后继续寻找，至少前进一页，直到没有后续候选页。

**续排窗口**（`page_reflow.rs::Window`，对应 Blink 的 `BlockBreakToken` / `InlineBreakToken`）：Blink 续排时记号之前的兄弟不再排版（记号带着已消耗的块向尺寸 `consumed_block_size`），记号之后只排到碎片容器放满。本引擎在碎片化根所在的块流（`Analysis::chain`：根元素及其中可以在内部断开的普通块）里同样只排一个窗口：

- 记号之前：完全位于记号之前、与位置无关的兄弟（`Analysis::plain`：子树里没有浮动、脱流定位与粘性定位；排版时本 BFC 已有的浮动都在它上方、没有清除间隙）不再排版，按同一视口下记下的排版摘要（边框盒块向尺寸、折叠外边距、基线、留给后继的注解空白）推进块流。摘要就是 consumed block size 逐个兄弟的分量，按它推进后记号处的块流位置与排完前面全部内容逐位相同，续排内容的几何因此不变。没有摘要的兄弟照常排版并记下摘要；同一视口下每个块至多排一次（强制断行的段落除外），所以整体代价与页数成线性。
- 记号之后：块流里先序序号不小于窗口末端的兄弟不排。碎片化按文档顺序贪心确定断点，提前断点只回退到同一碎片容器里，所以由窗口内内容开出的页与排完整份文档逐位相同。窗口初始跨度取上一页内容先序跨度的三倍；在窗口里找不到本段的下一张不同宽度的页时加倍窗口重排本段，直到找到或排到文档末尾。其后各页的行内尺寸都与本段相同（如只有 `:first` 不同）时，窗口不设末端。
- 表格、弹性、网格、多栏、浮动、列表项与其他独立格式化上下文不在块流里开窗：它们整体作为一个兄弟按摘要跳过或整体排版。
- 降级为每段排整份文档（结果相同，只是代价不再线性）：主书写模式为竖排（块流沿 x 轴，`vertical-rl` 的根元素按整份内容的宽度平移），或文档里有脱流定位、粘性定位或按百分比偏移的相对定位元素（偏移按包含块碎片化后的尺寸求，取决于窗口之外的内容）。
4. **拼接**：每段只取自己负责的那些页。胶片带上各段占据互不重叠的区间（分界取相邻两页页盒之间的中线）。绘制命令包进裁剪到本段区间的图层（已有的 `Push` / `Pop`，`fl-display` 协议不变，`frame.rs::Scene::append_clipped`）；旧显示列表没有裁剪指令，按项的代表 x 取舍；L1 的盒矩形取各段落在本段区间里的片段（跨段盒用逐段矩形）求并集，字素簇矩形逐簇取舍。

只有一段时（各页行内尺寸相同）不做任何拼接，输出与逐段之前完全相同。

已知限制：样式（`vw` / `vh`、`@media`）仍按首页的页面区域求一次，重排只改变初始包含块与碎片容器的尺寸；竖排与含脱流定位的文档按上述降级路径每段排整份文档；拼接后多出的裁剪图层在 8 位合成时可能与不分段的结果差 1 个色阶。

#### 页边距盒（`page_margins.rs`、`page_margin_layout.rs`）

16 个页边距盒照 Blink `PageContainerLayoutAlgorithm::LayoutAllMarginBoxes`：

1. 只有 `content` 不为 `none` / `normal` 时生成盒（`CreateBlockNodeIfNeeded`）；`counter(page)` 是页序号（从 1 起），`counter(pages)` 是总页数。
2. 盒的样式继承页面上下文；UA 样式（Blink `html.css` 的 `@page` 部分）给各位置的 `text-align` 与 `vertical-align` 缺省值。
3. 角上的盒填满页边距的角区。每条边上的三个盒按 css-page-3 §5.3.2 / Blink `CalculateEdgeMarginBoxSizes` 分配主轴尺寸：有居中盒时它居中、两侧盒对称（`ResolveTwoEdgeMarginBoxLengths` 与「假想的 AC 盒」），没有居中盒时两侧按 max-content 比例或 min-content 分配；交叉轴 `auto` 拉伸到边距区（`kStretchImplicit`）。
4. 只有与页边相邻的轴解析 `auto` 外边距（Blink `ResolveMargins`），过约束时调整背离页中心一侧的外边距。
5. `vertical-align`（`top` / `middle` / `bottom`）让内容在盒内沿块轴对齐。
6. 页边距盒画在页面内容之后，顺序从左上角起顺时针（Blink 的排版顺序）。页边距盒只进入绘制，不进入 L1 的 `fl-tree`（`fl_tree` 是公共契约，不扩展）。

## 对照方式

分页几何与 Chromium 分栏分页**用同一套方法对照**：

1. **参考端**：章节放进与页面等大的分栏容器（`column-fill: auto`、`height` = 页面区域高度、`column-width` = 页面区域宽度、`column-gap` = 页间距）。Chromium 在每一栏里的布局就是每一页的参考几何。阅读器宿主的「分页参考组」（`conformance/hosts/reader/profiles.mjs`）就是这样生成的。
2. **被测端**：引擎对同一分栏容器做分栏碎片化，与参考端逐元素、逐字素簇比较 L1。第 *i* 页的内容位于第 *i* 栏，横向偏移为 *i* ×（栏宽 + 栏距）。原生分页入口落地后，在页 *i* 的坐标上加同样的偏移，得到的 L1 必须与分栏结果一致。所以分栏对照通过，就意味着分页几何正确。
3. **只在分页上下文生效的行为**（`page` / `left` / `right` / `recto` / `verso` 的强制断开、`avoid-page`、`@page`）在 Chromium 分栏里没有对应，不能拿分栏截图当答案，也不能修改参考答案去迁就。这类行为用 L3 自测：测试页走原生分页，参考页用 `break-before: column` 等价地写出同一断开位置，两者像素全等。规范与 Chromium 打印行为不一致的点登记进 `divergences.toml`。
4. **允许多个合法断点时**（规范只约束优先级，不规定唯一位置），以 Chromium 的选择为参考答案（GOVERNANCE 第 2 条）。但引擎自测只断言约束本身（不违反避免断开、孤行寡行、向前推进），避免把实现细节当成规范。

阅读系统层面的断言（书脊顺序、`linear`、翻页方向、`rendition:flow` / `layout`）不放进 L1，另用结果格式 `fl-epub-rs/1`：

```json
{
  "schema": "fl-epub-rs/1",
  "commit": "<epub-tests 固定提交>",
  "results": {
    "<上游测试目录名>": { "order": true, "linear": true, "direction": true }
  }
}
```

每个检查项都是布尔值，缺项视为未测，不算通过。`conformance/hosts/reader/w3c.py --check-host` 输出这种格式。`rendition:flow` 与固定版式的检查项名在接入对应宿主时再登记进本文。

## 实现清单

| 机制 | 状态 | 位置 |
|---|---|---|
| 顺序填充的等宽栏（`column-fill: auto`） | 已有 | `column_layout.rs` |
| `orphans` / `widows` | 已有，改为按断点吸引力回退 | `column_layout.rs::fragment_lines` |
| `break-inside`（四个取值、两种旧别名，区分上下文） | 已有 | `columns.rs`、`column_layout.rs` |
| `break-before` / `break-after`（全部取值、两种旧别名） | 已有 | `columns.rs` |
| 强制断点、传播、合并优先级、强制断点后保留外边距 | 已有 | `column_layout.rs::fragment_siblings` |
| 断点吸引力与提前断点（兄弟间 avoid、孤行寡行、已分段兄弟的末行回退） | 本次 | `column_layout.rs::Pass`、`settle` |
| 碎片化种类参数（分栏 / 分页共用规则） | 已有 | `FragmentationKind` |
| 分页中的多栏、末排平衡与内层续排 | 已有 | `column_pages.rs`、`column_trials.rs` |
| 流内块跨栏和同源片段 | 已有 | `column_span.rs`、`page_anon.rs` |
| 竖排分栏 | 本次 | `column_layout.rs::Flow`、`layout.rs::layout_vertical_block` |
| 列平衡（`column-fill: balance`、无约束块向尺寸） | 本次 | `column_layout.rs::balance_columns` |
| `box-decoration-break`（slice / clone）、跨段边框与背景 | 本次（块盒） | `columns.rs`、`column_layout.rs::fragment_block`、`layout.rs::paint_block_fragments` |
| 原生分页入口、`@page` size / margin、左右页 | 本次（新增 API，待 Maintainer 评审） | `paged.rs`、`pipeline.rs::render_paged`、`column_layout.rs::fragment_pages`、`style.rs::page_declarations` |
| `@page` 页面选择器（Blink 语法：页名加至多一个 `:first` / `:left` / `:right`）、命名页、逐页不同的页面区域 | 本次 | `page_style.rs`、`paged.rs::PageModel`、`column_layout.rs::PageChain` |
| 左右页按根元素的 `direction`（Blink `IsLeftPage`） | 本次 | `paged.rs::first_page_left`、`is_left_page` |
| 行内尺寸不同的页逐页重排（断点记号、前导区、续排窗口、拼接） | 本次 | `page_reflow.rs`、`column_layout.rs::Resume`、`frame.rs::Scene::append_clipped` |
| 行内盒的 `box-decoration-break: clone` | 本次 | `inline_clone.rs`、`layout.rs::compute_line_breaks`、`paint_inline_surface` |
| 页边距盒（16 个位置） | 本次 | `page_margins.rs`、`page_margin_layout.rs` |
| 根元素与 body 书写模式不同：主书写模式传播并整体分页 | 本次 | `column_layout.rs::principal_writing_mode`、`fragment_pages` |
| 只有高度的空块按块向尺寸拆开 | 本次 | `column_layout.rs::fragment_block` |
| 竖排行内盒逐列片段 | 本次 | `layout.rs::layout_inline_vertical`、`paint_vertical_inline_surface` |
| `slice` 盒阴影按断开的边裁切 | 本次 | `shadow.rs::enqueue_sides` |
| 含浮动的块照常断开；浮动的碎片化接口 | 本次（接口，浮动本身由 swarm/floats2 负责） | `column_layout.rs::place_floats`、`fragment_float` |
| 逐段 L1 导出 | 未做 | 等 #43 |
