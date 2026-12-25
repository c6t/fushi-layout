# 宿主会话接口草案

[接口讨论 #144](https://github.com/hajisensai/fushi-layout/issues/144) · [ABI 边界 #145](https://github.com/hajisensai/fushi-layout/issues/145) · [路线图](roadmap.md)

本地原型默认处理静态文档，交互包须由宿主显式启用。公共接口仍在评审。每个窗口、预览、离屏导出任务单独创建 Session，所属执行器串行调用。Dart 保留应用权限、用户状态、存储与系统交互。Rust 只接收本次文档需要的数据。坐标使用视口 CSS px，输入端先消除窗口、设备缩放和宿主变换，DPR 仅用于输出光栅化。

## 已实现的状态转换

| 调用 | 成功结果 | 异常与失效规则 |
|---|---|---|
| load(html, root, view) | HTML5 / XHTML 解析一次，返回进程内唯一文档代号及修订号 0；包模式 `Endpoint` 的 `load` 可选传包内条目路径 `entry` 以解析子目录相对样式/字体/图片 | 仅宿主可指定每本文档的资源目录；目录模式传 `entry` 或越界路径拒绝，无效目录或渲染错误保持旧状态 |
| reflow(version, view) | 复用解析树，统一更新宽高、字号、行高、主题、书写方向、默认语种（`default_lang`）、宿主排版增强开关（`kihon_hanmen`、`hanging_punctuation`、`harmonize_fonts`、`punctuation_style`）、缩放和 DPR | 视图相同不重排。成功换帧才递增修订号并清空旧坐标事件 |
| scroll_to(version, offset) | 使用现有视口滚动原点，夹取后重排。固定元素按引擎规则保留位置 | 越界夹取，非有限数报错，无变化保留版本。切换书写方向时回到新原点 |
| snapshot(version) | 只读借用同次排版的几何、滚动范围、字体和 fl-display 帧 | 拒绝空会话、跨窗口、旧版本和已关闭请求，借用期间不能销毁 |
| enqueue / next_input | 按序接收或取出点击与滚动量 | 非有限坐标、队列超过 256 项返回错误。仅接收输入，视口移动通过 scroll_to 显式提交 |
| hit(version, x, y) | 沿现有 HitMap 取变换和裁剪后的最上层元素、链接、图片及字素起点 | 视口外返回空，非有限输入报错，不自动导航 |
| snapshot.text | 基文和注音分别映射到 UTF-16 字素起点，可取范围矩形、Unicode 句界和 HTML 语义段落 | 省略无矩形字素，br 用合成换行。已核对浏览器插入点与跨栏样例，混合双向文字尚待验证 |
| overlay_commands / highlighted_frame | 按每层 UTF-16 范围、正文或注音通道及 RGBA 生成独立高亮或完整帧；支持阿拉伯语连写词/合字子簇与婆罗米系 Akshara 无损叠加 | 字素或 Akshara 内偏移、越界与过期版本整批拒绝。同层共享透明度，不拆散 DOM 节点、不改变正文 `GlyphRun`，移除后原文档和原帧不变 |
| close | 释放文档、资源及队列 | 可重复关闭，关闭后禁止复用 |

进程内版本不写入存档。重排会复制解析树并完整布局，尚未做局部失效和分块。包内字体的派生数据可在重新授权后复用。目录模式关闭脚本，根目录由可信宿主单独提供，不得指向整个用户目录。任何读取失败不得升级权限。

包资源根另持有至多 64 个字体路径的弱引用，路径长度超过 4096 时跳过登记。下一次排版必须再次经过提供方授权、读取、校验和解压。只有同一根、同一路径、解码结果逐字节相同且上次使用方仍持有字面时才共享字体及派生缓存。路径和文件长度都不能代替内容比对。包内的 @font-face 在普通读取、文档树缓存、静态读取记录与重放时传递本次授权的只读字节。未压缩字体可以沿用原始分配，WOFF 与 WOFF2 仍先解压。两条路径都要验证字面后才能登记。更换同名文件、撤销权限与释放旧文档分别有回归测试。

## 静态章节与阅读位置（H3、C0-6）

协议 1 的 `load_chapter` 接收 html、view、chapter、units 和可选 entry。只加载静态正文，不执行书中脚本。chapter 是宿主分配的非空稳定键（最多 256 个 UTF-8 字节），应区分书籍、内容版本及书脊引用序号。重复引用同一资源也需要不同的键。entry 只用于包模式，相对包根定位资源，不能更换资源提供方。units 使用 Fushi 原生章节计数；若与净化后文档的学习单位总数不一致，拒绝替换旧页。

按阅读器的 DOM 文本节点顺序索引。排除注音、脚本、样式、模板和 data-fushi-chrome 等非正文子树。标记、连接符和词内撇号不断词，汉字等按码点计数，其余字母数字按连续串计数。不同节点分别计数。隐藏文字仍占原序号，无法取得有面积的字素时返回 invalid_range，不把下一个可见字当作原目标。ICU 与宿主原生字符表的版本、拆分到多个行内节点的西文词等仍可能出现计数差异。

- `chapter_points` 按版本和 offsets 查询 1 至 64 个学习单位。返回章节键、序号、首码点、DOM 路径、文本节点序号、节点内 UTF-16 偏移、正文首字素范围和视口 CSS 矩形。批内任一位置不可用即失败。普通 load 不建立该索引。
- `reading_window` 接收当前 version，按单栏连续阅读方向返回同一帧的 chapter、total、read、end、at_end 和可空 point。read 按视口首边之前完全通过的学习单位计数，跨行单词到末字母才计入。end 使用相同的判据和视口末边。物理章末（距边界不超过 1 CSS px）把两者置为总数。point 另按正文内边距加 2 CSS px 的行框探点选取，章末仍保留实际重开位置。仅当 point 非空且序号小于 end 时提供半开区间。纯媒体章无文字点，只有物理章末可以视为完成。
- 学习单位与字素几何按快照惰性关联，平移投影复用，重排后重建。对正文顺序沿块轴推进的文档，首末边查询在缓存建立后采用二分。行框按指定行高和字形框估算非负半行距。学习单位的阅读位置和任意坐标的编辑插入点使用不同的判据。
- `first_visible_unit` 接收当前 version，返回同版本、章节键和可空 point，不改变画面。按正文 DOM 顺序查找首字素的首个非空矩形中心在视口内的第一个学习单位。无可用正文时返回 null，不能将其写成偏移零。该查询不推断浮层遮挡或系统工具栏的位置。
- `hit` 命中学习单位时附带 anchor，包含 chapter、unit、cp。点击词内字母也指向该词的首码点。偏移从零起，勿把学习单位与 DOM 偏移、朗读匹配偏移混用。定位记录含阅读信息，不记录整份回复。
- `restore_anchor` 校验当前版本、章节键、学习单位与首码点。按当前布局把目标移入视口，受实际滚动范围限制。只有字素矩形通过所有内部滚动口的裁剪、与视口相交并成功绘制才发布新帧。无需滚动时保留修订号。此检查不判定浮层遮挡。请只保存定位记录，重新打开后使用新帧版本。

Flutter 的 restoreBookmark 为连续阅读提供旧格式跳转。非负 charOffset 优先，零为章首，越界时显式返回 invalidStart 并回章首。负数走 normCharOffset，夹取到 0–10000，0 为章首，9900 及以上为章末。中段调用 `restore_progress`，传入 version、chapter 和 norm（1–9899）。该操作只对旧格式估算有效，不能作为精确书签失败时的替代。竖排从右侧起读时，按旧阅读器 scrollIntoView 的整数滚动原点限制最左端。负向末边向零取整，保留中间段首、精确锚点和普通滚动的亚像素坐标。

- 按阅读器脚本的顺序计算 `ceil(total * (norm / 10000))`，从零开始找到所在文本节点。节点隐藏时优先取后面的可绘制正文节点，没有时再往前找。逐层按滚动口书写方向把父元素边框盒的块轴起点对齐到阅读区，行内轴选择较近一端，均受实际滚动边界限制。返回 approximate，point 标记所选文本节点的首个学习单位。该字素不保证处于视口内，例如父元素前面还有长段正文。
- 若向上取整后已到总数，或没有可绘制的正文节点，返回 unresolved 和空 point，原滚动位置和版本保持不变。调用方不可把该状态当作成功跳转。
- 近似落点不可用于删除书签。旧书数据库的事务和图片资源到达通知由应用管理。

`first_visible_unit` 的中心点还须通过祖先的逐轴裁剪。`reading_window` 先扣除这些裁剪，再按视口的实际可见带取点。视口外的章节几何仍可供下一次滚动复用。

精确锚点与旧进度共用滚动计划。按 [CSSOM View §6](https://drafts.csswg.org/cssom-view/#determine-the-scroll-into-view-position) 和 [CSS Scroll Snap 1](https://drafts.csswg.org/css-scroll-snap/#scroll-padding) 解析目标的物理或逻辑 `scroll-margin`、各层的 `scroll-padding` 及滚动原点，扣除边框和滚动条。从内向外只传递实际移动量。精确锚点按字素居中，已经完全可见的轴保持原位。`overflow:hidden` 可由程序滚动，`overflow:clip` 只裁剪。不可达的精确锚点返回错误，估算进度仍按先后查找规则选择可达段落。内层滚动在独立副本上重建布局、命中和文本几何。成功后一次替换快照并使旧页索引失效，任何检查失败均保留原文档、位置和版本。

### 静态章节资源刷新

宿主收到图片、字体或样式表的到达、替换或撤权通知后，可对通知所属的帧调用 `FlSession.refreshChapter`。协议 1 的 `refresh_chapter` 接受 version 和可选的 anchor。资源仅从原来的目录或包中读取，提供方应在同一次刷新期间保持内容稳定。资源变化要显式通知，视图参数相同的 `reflow` 仍然可以直接返回当前帧。

- 未指定 anchor 时取第一个字素中心可见的学习单位。各层滚动口如果还在原点就保持原点，避免章首插图刚载入就滚出屏幕。没有可用文字或没有需要补偿的滚动口时 point 为空。
- 指定 anchor 时先核对章节、序号、首码点和原帧中的可见交集。按同一字素中心相对每个滚动口的位置，从内向外补偿。使用滚动口的局部坐标与实际范围，内层已吸收的位移不会再次计入视口。新布局中目标消失或完全不可见则整次失败。
- 成功时返回同一文档的新帧、chapter、units 和可空 point。revision 只加一，旧页组、预览、命中与排队输入同时失效。过期、关闭或定位失败不会发布部分帧。资源读取被拒绝时使用正常的缺失资源排版，不能继续显示旧缓存中的同名插图。
- 连续阅读使用 `FlFlowReader.refreshResources(view)`，先在独立会话中重新拼齐同屏各章，保留活动章正文锚点与屏上位置。整书开头保留原点，无字的媒体章尽量保持逻辑偏移。旧的邻章预取只能写回旧缓存。原生翻页使用 `FlSpineReader.refreshResources(screen)`，以焦点或首个正文锚点重新分页，保留对开、重复引用和返回历史。两者均拒绝已替换的画面，任一章准备失败保留旧画面。

### 连续视口的章节切片

- `chapter_extent` 接收 version，返回章节键和沿逻辑块轴的 extent。可滚动章使用视口长度加滚动范围。短章用正文盒的远边，不额外补满一屏。没有正长度正文盒时以一屏为后备。
- `reading_window` 可带 `visible: [from, to]`。在章内位图的逻辑块轴上指定实际显示的半开区间，单位 CSS px，横排从上向下，竖排从书写起侧向另一侧。拒绝空区间、倒置和超出视口的请求。只有露出本章实际末边才按章末钳位；不可见部分不贡献可见区间终点。point 的矩形仍是该章位图内坐标，叠加所在切片的 shift 才得到组合视口坐标。
- FlFlowReader 保持各章的资源、文档、学习单位和输入版本独立。视口包含多个切片时只用活动章的阅读位置作默认保存目标。sequence 仅在活动章变化时增加。已替换视口的点击和进度查询会被拒绝。

### 连续章节的文字范围

`flow_select` 按静态章节 version 和两个端点 origin、focus 查询，不滚动、不切换活动章。端点 kind 为 point 时指定当前章位图内的 x、y（CSS px）。跨章选择由 Flutter 宿主分解，首章从 point 到 tail，完整中间章从 head 到 tail，末章从 head 到 point。单章允许正反向选择，跨章由宿主记录总方向。head 只能作起点，tail 只能作终点。

正文与注音不可混选。跨章边缘仅用于正文；只在单章内允许两个注音端点。与分页共用整字素、禁选、整块选择和每章返回量上限。返回章节键、版本及 selection，不重新渲染位图。没有可选正文的中间章返回空值，点选无效或非法边界顺序拒绝整次选择。宿主在全部可见切片成功后一次发布，章内偏移不跨文档相加。

## 静态章节原生分页（C3b 原型，待入口评审）

协议 1 的 `native_page` 接收当前静态章节 version 和 target。调用不改变连续视图、滚动位置、版本或当前页。宿主自行持有正在显示的页号。分页复用已解析的章节、包内目录、指针能力和资源提供方，按当前视图和 `@page` 重新排版。视图变化后废弃原分页缓存，调用方须拿新版本按稳定锚点找页。

连续阅读切到分页时，宿主可以取走当前章节在原点保留的一份未分片布局。分页请求仍独立加载和授权资源，求出页面区域和计算样式。只有布局树、样式、字面字节和实例、内置断字词典、像素密度、滚动条主题、字形度量和页面区域等输入一致，才沿用成行结果。每次重新计算分页、分栏、变换、命中、语义和最终绘制。变宽续排、子框架、选图与外部断字词典沿用完整布局路径。

每次加载或重排独立保留一份，首次整章分页检查后释放。准入条件为最多 4,096 个节点、1 MiB 节点文本与名称属性、32,768 个绘制项和 65,536 个字素簇。超出预算继续完整排版，断行求解范围和页数不受影响。普通文档和脚本视图不保留该状态。

| target.kind | 字段 | 结果 |
|---|---|---|
| page | index | 从 0 开始的物理页号，无正文页也计数 |
| anchor | anchor | 按章节键、学习单位与首码点严格定位，错误或不可见目标失败 |
| fragment | chapter、fragment | 由宿主传入已解码的片段标识。按文档顺序取有面积的首个 ID 目标，兼容旧式 a 元素的 name，以目标首个布局片段所在页为准。缺失或无可用矩形的目标拒绝跳转 |
| bookmark | chapter、char_offset、norm | 旧记录按精确值优先。零回首页，精确越界标 invalid_start。负偏移按章内进度估算节点，0 回首页，9900 及以上到最后一页。中间进度无可用节点时拒绝选页 |

默认回复含 PNG、viewport、dpr、页内版心 area、page、pages、CSS 左右页 side、页带向左推进标志 reverse、所在页首尾学习单位 first 和 last、该页有首字素的单位数 count。按内容定位时另有 selected 和 landing。点包含序号、首码点、DOM 路径、文本节点、UTF-16 偏移及页内字形矩形。跨页单词按首字素归属，注音不另占学习单位。unplaced 是全章没有可归页首字素的单位数（含隐藏文字），ordered 标记正文单位所属页号是否单调。二者只作诊断，不代表全部像素均已验证。

连续章的完整原点帧若带 `page_origin: true`，客户端仍持有同文档、同排版代号的原点图时，可在下述 `retained` 内加 `origin: true`，即使 `pages` 为空。只有同时具备静态章节和整像素滚动条件时，宿主才在快照内暂存这张原点图（至多 8 MiB）。首个需要绘制的原生页请求取走该图。滚动后的当前图不可冒充原点。

Flutter 仅在同一排版代号下复用原点。缓存预算容得下至少三张同尺寸位图时，长距离滚动仍可保留原点和最近两帧。预算更小时先满足滚动与当前显示。首次分页完成后取消原点优先级。总字节数、最多八帧的上限及屏幕上正在使用的图像句柄不变。

- 端点仍解析目标、排版、栅格化并计算语义与命中。核对文档、排版代号、页号列表及实际图像尺寸后逐行比较 RGBA。最小变化矩形超过半页、旧端点、旧客户端、缺图或不匹配时发送整页。已保留目标页时优先使用 `reused_page`。
- 纯文字页和原点帧使用相同尺寸、像素密度、不透明底色、字面和字体实例时，精确绘制端可以只重绘发生变化的区域。先核对两帧共同的绘制命令，再按整帧设备坐标取新旧蒙版覆盖的并集。并集内按原顺序重新混合所有相交的字形，包括共同前缀里的附标和半透明文字。最后比较实际 RGBA，发送与整页比较相同的最小补片。非恒等页变换、复杂背景、字体来源变化、彩色和轮廓绘制等不能证明等价的情况，以及蒙版并集的包围矩形超过半页时，先完整绘制再比较。
- 可选回复 `origin_patch: [x, y, width, height]` 使用整数设备像素。全零表示逐像素相同且没有 PNG，其他情况 PNG 恰好覆盖该矩形。客户端核实版本、章节、单位总数、排版代号、像素密度、边界与图像尺寸，在原图的副本上按源像素直接覆盖。它与 `reused_page`、滚动指令互斥，非法回复不能替换现有缓存。
- `reuse.strip` 与 `origin_patch` 的非空补片仍是 8 位 PNG。完全不透明的灰度图只写一个通道，其他不透明图有至多 256 种颜色时按首次出现顺序写原色调色板。存在透明度或超出调色板容量时沿用 RGBA，整帧编码不变。宿主应使用 PNG 解码器读取像素，按设备像素坐标原样贴回，不可假定补片有四个通道。

静态页回复的可选字段 `page_generation` 表示本次排版代号。确认端点支持后，客户端可随 `native_page` 发送 `retained: {document, generation, pages}`。仅当文档、排版均未改变、pages 不超过 8 项且包含解析后的页号时，端点返回 `reused_page` 和空 PNG 部分。仍须先校验本次 version，并重新计算锚点、选中单位、语义及落点。宿主须拒绝来源不在本次列表、声明跨代复用、页号不符或同时附图的回复。旧端点不收复用提示，旧客户端仍可逐次取得完整 PNG。

排版阶段仍生成整章命令，建立索引后释放分页布局树及计算样式，取图时只分配目标页的输出位图。页内坐标不能直接交给连续视图的 hit。当前仍需保留分页命中图、布局文本及其字素坐标。Flutter 宿主可在分页边界切换章节，连续拼接另用独立会话。移动端桥接尚未接入。入口讨论见 [#144](https://github.com/hajisensai/fushi-layout/issues/144)。

### 书脊与片段

`FlSpineReader` 在独立会话中准备新章或新视图，确认目标页和对开另一侧已加载才替换当前画面。书脊顺序与翻页方向分离，前进到下一线性章首，后退到上一线性章末。章内纯片段保持当前重复引用，显式资源路径按首次引用定位。链接先拆分路径、片段和各路径段，再做一次 UTF-8 百分号解码。越出包根、编码的路径分隔符、外部协议及未登记资源不进入资源加载器。普通 ID 优先于同名的旧式命名锚点。实际存在的零面积盒按自己的位置定位。无盒锚点按源顺序取可达的正文、注音或替换元素。跳过内容的包含盒、折叠的 details、display:none 与可被子元素覆盖的 visibility 分别判断。

#### 内容定位与文档交接

- 书脊可登记 `packageDocument`、`spineStep`、`spineId` 和每次引用的 `itemrefId`。按 [EPUB CFI 1.1 §3](https://idpf.org/epub/linking/cfi/epub-cfi.html) 把包路径与内容路径分开。内容端逐级处理偶数元素、奇数文本块、虚拟边界、图像替代文本、断言转义、断点亲和性和范围。XML 文本按 UTF-16 计数，忽略注释，两侧断言可跨元素且折叠空白。序号漂移时只接受唯一的 ID 或文本纠正。范围两端都要有效且顺序正确，跳转采用起点。
- 同源本地 iframe 的 `!` 只使用保留帧的已授权子文档。坐标由子盒向上逐层变换与裁剪，子文档不占用主文档的学习单位。不能把链接当成嵌入文档，也不会为定位而加载未绘制的对象、穿过隔离沙箱或把不可见的子视口内容当成成功。跨文档的几何路径以 `!` 连接各自的 DOM 路径。
- `restore_fragment` 按版本、章节键与已解码片段执行连续流定位，在候选帧复核后才提交滚动，返回 `fragment_path` 和 `fragment_rect`。原生分页按同一个片段索引落页，在有对应正文时另给 `fragment_point`，不以页首覆盖它。媒体位置返回 `media_path`、以秒计的 `media_seconds` 或 0 至 100 的 `media_percent`。播放由宿主决定。
- `freeze_chapter` 只接受已由宿主启用脚本并成功发布的交互文档。传入当前版本、稳定章节键和可选的预期学习单位数。直接复制挂接在主文档中的 DOM，保留相邻文本、嵌套链接、滚动位置和已结算的框架。重排与出帧成功才发布新文档并释放脚本运行时。返回的新版本从修订 0 开始，旧事件、旧书签请求和旧页缓存不能跨代使用。

### 分页点击和选区

在 native_page 成功后用相同 version 调用 `page_pick`。page 指要显示高亮的页号，origin 与可选 focus 分别带 page、x、y。坐标是从对应页盒左上角量起的 CSS px，不乘 DPR。命中先恢复为整条页带坐标，按变换、裁剪、绘制层次找元素，再取子树内字素。用字形矩形的横向中心判定所属页，防止分页带相邻页之间的分数像素外扩串页。

- 缺省 focus 时按句选择。指定 focus 时选取两个端点之间包含两端的完整字素。返回 DOM 坐标 position、最近字素边界 caret、可选正文学习单位 anchor 和所选文本。链接与图片地址只作数据，调用方须按资源策略判断，不自动访问。
- 连续流的 `hit` 和分页的 `page_pick` 同时报告起点 `position`、末尾后一位置 `cluster_end` 和靠近点击处的 `caret`。每个端点有独立的 path、node_index 和节点内 UTF-16 offset。跨节点音节的起点和终点可以分属不同元素，光标只能是两端之一。Flutter 的 `FlMark.offset` 保留旧语义，表示光标所在节点内的偏移。保存位置须使用完整的 `caret`。旧宿主没有 `cluster_end` 时连续流仍可单独返回光标，分页仅接受同一文本节点的起点和光标。
- 跨页范围按正文顺序返回，backward 单独表示反向拖动。ruby 注音与基文分开，禁止混选。user-select:none 从范围及文本中剔除，user-select:all 扩展到整个目标。空白点按可无选区。没有有效文字端点的拖选拒绝。
- selection.ranges 是该分页版本所属文本层的 UTF-16 半开区间，rects 只含请求页内的裁切结果。最多 4096 段、65536 字节 UTF-8 文本和 8192 个页内矩形，超出时拒绝整次请求。重排后重新命中，不能复用旧页的选区。返回值含阅读内容，不得写入遥测。

## 语义与 Flutter 示例

静态会话按 DOM 阅读顺序生成文本、标题、链接和图片条目。标题保留级别，链接只交付路径。隐藏的子树不朗读，CSS visibility 允许后代重新显示。Rust 和 [Flutter 示例](../bindings/flutter/README.md) 分别验证条目顺序、分段与首句高亮。实际移动端读屏和跨窗口焦点待验证。

## 内容映射与待评审接口

| 盘点 | 会话侧 | Dart 侧与回归 |
|---|---|---|
| [弹窗](host-inventory/popup.md) | 逐条加载正文，返回范围、链接、图片、内容尺寸。第三方事件只返回受限动作 | 列表、音频、排序、菜单、制卡、全局窗口路由。并发查询乱序时只显示当前查询，混排须整窗验收 |
| [阅读器](host-inventory/reader.md) | 章节快照、锚点与范围、分页和选区、高亮、滚动边界 | 章节预取、双页与 VN、朗读、书签及存档迁移。改字号、主题和横竖排后按文本锚点恢复 |
| [SRS](host-inventory/srs.md) | 题面和答案分文档加载，媒体请求、输入法、受控脚本和事件队列 | 模板、权限、提交与翻面，旧文档的媒体和异步事件不得触发下一张卡片 |
| [漫画、歌词、工具](host-inventory/manga-lyrics.md) | 气泡几何、逐行范围、同步高亮、确定时间的离屏帧 | 页图与气泡合成后截图，播放时钟、预览、音频和导出编码由应用管理 |

文本位置用元素路径、全部子节点中的文本下标及 UTF-16 偏移，范围左闭右开，不能拆开字素。ruby 基文与注音分通道。跨章节位置还需宿主保存书籍和章节标识及旧版定位字段。帧、选区和资源应答携带版本，文档被替换、窗口关闭或请求取消后丢弃旧应答。

资源请求须附文档代号、请求号、类型和包内路径，由宿主校验授权与尺寸。媒体、外链、制卡等动作需要可信用户手势。合成事件和导入脚本只拥有内容能力。禁止在 Rust 回调里同步重入同一会话。脚本、实时动画、宿主资源提供、语义树、分页存档、原生 ABI 和设备绘制需分别验收。

### 分页和连续阅读的无障碍节点（H12 原型）

- native_page 的 semantics 按实际页盒归属和裁切，跨页段落只下发本页的文字，显式换行保留停顿。aria-label 和图片 alt 作为整体标签，注音与 aria-hidden 子树不重复朗读。连续位图的全章语义仍可用。
- `reading_nodes` 需要静态章 version 和阅读方向上的 visible 半开区间，返回同一帧中与该区间相交的字素及朗读组。矩形仍是单章位图坐标。连续流宿主只把当前切片的语义交给 Flutter。
- `reading_link` 在当前 version 上接收路径及 page、visible 之一。只有当前可见的链接条目才能取地址，地址不出现在语义标签中。调用方必须重新按文档包边界和导航策略判权。

## 浏览器插入点与范围对照

令 `FL_CHROME` 指向安装的 chrome-headless-shell，在仓库根目录运行 `node conformance/fonts/fetch_fonts.mjs` 和 `cargo test -p fl_host --test browser_caret -- --ignored`。普通单测不启动浏览器，须另跑这条命令。Windows Chrome for Testing 158、DirectWrite，横排、日文竖排 ruby 基文与注音、跨栏四组共 27 个字素矩形和 54 个文内插入点通过。每个字素在行进方向 20% 和 80% 处各取一次 `caretPositionFromPoint`，按 DOM 路径和 UTF-16 偏移比对，范围取 `Range.getClientRects`，矩形沿用 1/64 CSS px。真实字体加载来自同一份锁定 CSS。

`hit.position` 表示命中字素的起点，`hit.caret` 表示靠近的编辑边界。后者按级联书写方向、文本组合和基础方向选取，尚未覆盖混合双向文本的重排层级、旋转变换下的斜边以及行外空白处的最近光标。高亮沿用视口矩形，尚未恢复祖先任意裁剪路径。不得据此宣称阅读器选区或最终画面完成验收。

## 安全 Rust 命令层与桌面试验

`Endpoint::dispatch` 接收协议版本 1 和 UTF-8 JSON 请求。load 由调用方提供 HTML 与 view，资源根只在端点创建时指定。reflow、scroll、frame、search、hit 和 highlight 都要传入 document 与 revision，旧版拒绝。静态会话关闭脚本。close 释放文档。一次请求上限 1 MiB，限制 DPR、字号和视口面积；这些上限不能代替不可信内容的完整沙箱。

加载、重排和滚动在绘制、PNG 编码成功后才发布快照。返回元数据和 PNG，搜索、点击与选区只回传覆盖层，减少重复绘制。搜索按字素边界匹配，不跨语义段。桌面试验用一行一条 JSON 的标准流传输，PNG 经 Base64 包装。正式 C ABI 的句柄、所有权、错误码和跨端测试仍需按 #145 实施。进程桥不计作 ABI 通过。

## H5 句柄与结果所有权（D5 / #145）

[`fl_ffi`](../crates/fl_ffi/src/lib.rs) 同时产出 `rlib`、`cdylib` 与 `staticlib`。句柄表、状态机与消息派发保持 100% 安全 Rust；按 2026-12-19 批准的 D5 / [#145](https://github.com/hajisensai/fushi-layout/issues/145)，仅在 [`crates/fl_ffi/src/c_api.rs`](../crates/fl_ffi/src/c_api.rs) 的 C ABI 导出符号、外部回调与指针/切片转换处局部允许 `unsafe`（每处逐条写明安全前提），其余 crate 继续 `unsafe_code = "deny"`。C99/C11 头文件见 [`crates/fl_ffi/include/fushi_layout_ffi.h`](../crates/fl_ffi/include/fushi_layout_ffi.h)。

| 调用（Rust / C ABI） | 输入和结果 | 失败时 |
| --- | --- | --- |
| `open` / `fl_session_open` | 主版本必须相等，所需次版本不能高于实现版本（当前 1.0）。`scripts` 仅接受 `0`/`1`，宿主可选提供 `FlResourceCallbacks`（同步 `FlWriteBytesFn` 复制资源字节，不跨分配器释放），返回非零 32 位会话号 | 版本不符返回 Version（`1`）；空指针或非法标志返回 InvalidRequest（`19`）；失败时不调用 `drop_data`，所有权归还调用方。不超过 32 个同时存活或正在创建、销毁的会话，名额或编号用尽返回 Capacity（`7`） |
| `send` / `fl_session_send` | 另验 Endpoint 消息协议（`FL_PROTOCOL_VERSION = 1`）。借用并立即复制 1 至 1,048,576 字节的 UTF-8 JSON 请求。返回非零 64 位结果号及元数据和 PNG 各自的字节长度（`FlOutput`） | 每个会话至多保留一个结果，未释放时返回 Pending（`6`）。空指针、空输入、超长输入返回 InvalidRequest（`19`）。请求失败不分配结果号且清零 `out_output` |
| `read` / `fl_session_read` | 指定会话号、结果号、分区（`FL_PART_METADATA = 0` / `FL_PART_PNG = 1`）、字节偏移和目标缓冲。`dst_len == 0` 时允许 `dst == NULL` | 先验证整段范围，再复制。越界返回 OutOfBounds（`8`）且不改写目标。跨会话返回 WrongOwner（`4`），已释放或旧号返回 InvalidBuffer（`3`） |
| `release` / `fl_session_release` | 同时释放两个分区 | 重复释放返回 InvalidBuffer（`3`），不影响后续结果 |
| `destroy` / `fl_session_destroy` | 放弃未读结果，同步等待工作线程退出并触发一次 `drop_data`（若已登记） | 无效或已销毁的会话返回 InvalidSession（`2`）。与并发读写冲突时返回 Busy（`5`），调用方稍后重试 |

字体资源在每次新授权时仍须由宿主回调交付。Rust 的 `ResourceProvider::read_shared_font` 默认调用原有的 `read`。C 入口按会话和包内键持有最多 64 个弱引用。回调成功并且长度与全部字节相同，才可沿用仍在使用中的 Rust 字节。内容改变时在回调结束前复制，拒绝访问时不给出历史结果。原生指针和写入回调的寿命、命令缓存与读取历史的字节预算保持不变。

会话号在库实例内单调递增。结果号的高 32 位为会话号，低 32 位为成功请求的序号，溢出时停止分配。编号用于检查生命周期，不能据此向不可信页面授予能力。

调用方可以在线程间交接会话。每个端点及 QuickJS 实例始终由同一个工作线程构造、使用和销毁。查表后释放全局锁，独占当前会话直到本次操作结束。资源回调必须及时返回，不得同步重入内核或等待正在请求它的调用线程。直接从工作线程重入返回 Busy。全部 `extern "C"` 导出函数均在 `catch_unwind` 边界内执行，panic 不会展开穿越 C 边界；回调中的可展开 panic 让该会话停止，首次观察到异常返回 Panic（`9`）。内存耗尽、进程终止、栈溢出和阻塞不返回的外部回调不在恢复范围内。

C ABI 回归由 Rust 侧 [`crates/fl_ffi/tests/c_abi.rs`](../crates/fl_ffi/tests/c_abi.rs) 与原生 C99 测试程序 [`crates/fl_ffi/tests/c_abi_test.c`](../crates/fl_ffi/tests/c_abi_test.c)（运行 `cargo build -p fl_ffi && node crates/fl_ffi/tests/run_c_test.mjs`）共同验证，覆盖协议 1 多语种排版视图配置（`default_lang`、`kihon_hanmen`、`hanging_punctuation`、`harmonize_fonts`、`punctuation_style`）经 `load`/`reflow` 的端到端透传、相同视图修订号保稳与切换配置递增、以及非法 `punctuation_style` 或含控制字符 `default_lang` 精确返回 `InvalidView`（`18`）且保留原有正常快照；移动端静态链接与 Flutter 真机 FFI 切换由 H6 / H11 接续完成。Rust 的 `Output` 和 `Part` 仍不直接作为 C 布局暴露。

## 滚动请求的可选复用字段

兼容原版仅传位置的请求。可复用的快照另给 generation，即最近一次真实重排的修订号。版本中的 revision 每次移动仍递增，过期请求仍拒绝。客户端在 scroll 中通过 retained 传回同一文档与 generation 的 offsets 数组，按最近使用顺序排列。回复中的 reuse.index 指向该次请求的数组，delta 为旧图在新视口中的设备像素位移，strip 给出新图补片的左、上、宽、高。完全重合时不再传 PNG。未提供 reuse 时必须按整图处理。客户端应校验索引、范围、版本和物理尺寸。参见 [Flutter 实现](../bindings/flutter/README.md)。

## 文档级后备字体（H8 原型）

设备字面由宿主用 `LoadedFont::device_face` 从共享 SFNT 字节和从零开始的索引构造。非集合只允许索引 0。每个字面独立缓存覆盖信息和整形数据，避免同一个 TTC 中不同语言的结果相互覆盖。桌面 [Flutter 预览](../bindings/flutter/README.md#本机字体h8) 可为包会话显式开启 `--device-fonts`。启动时按小端 u32 写入字面数量，再依次写入索引、文件字节数和原始字节。宿主校验完整列表后回复协议版本与字面数量，随后沿用原有命令。启动失败直接结束进程，不能把未消费的字体字节解释成命令。未启用时标准流格式不变。

包宿主通过 `ResourceProvider::fallback_fonts` 提供已验证的字体列表，缺省为空。按宿主顺序在作者声明的族栈之后尝试，覆盖普通元素、伪元素和子文档。字体字节由 LoadedFont 共享，后备注册名为文档内私有键，无需把系统路径开放给页面。目录和命令行的对照配置不自动添加字体。

`cargo test --locked -p fl_host --example card_probe -- --include-ignored` 使用已下载的锁定字体检查日、中、阿拉伯文和混合文字的字形编号。另有作者字体优先及跨会话隔离测试。Flutter 的 [设备字体目录](../bindings/flutter/lib/device_fonts.dart) 在独立 isolate 枚举平台可读的字体文件和集合索引，[选择页](../bindings/flutter/example/lib/font_picker.dart) 由用户显式选取，换字体后重新建立会话。文件系统不可见的系统字面不在枚举范围。仍需各平台真机验证。

## 按文档读取资源（H7 原型）

`Session::load_package(html, provider, view)` 保存本次文档的提供方。重排复用该对象，加载新文档成功后才换源。使用命令层时用 `Endpoint::package`，每个包单独建端点，消息无法切换资源根。目录模式继续使用 `Session::load` 和 `Endpoint::new`。命令行的资源边界保持原样。

`ResourceProvider::read` 接收用途、相对包根且以斜杠分隔的键和字节上限。主 HTML 以包根为基准，外链样式、导入和子文档分别使用自己的目录。地址先去查询和片段，再解码百分号。禁止越出根、盘符和远程访问。只允许从预先授权的条目表取值，缺失返回 None，不拼接到本机文件路径，也不向网络请求。宿主应限制解压大小并保证同一版内容稳定。字体单项最多 256 MiB，图片 8 MiB，其他用途 16 MiB。CSS 背景、边框、生成内容、列表标记、浮动轮廓和实际生成的页边距盒每份样式树共用 32 MiB 原始图片额度，img 与视频封面每次选图另有 32 MiB。重复引用重复计费。这些限制不覆盖全进程内存。

静态渲染自动读取样式表、字体、图片（含 `<img>` 与内联 `<svg><image>` 位图封面/插图，严禁嵌套 SVG 或绕过资源根直读文件系统）和框架。`Session::media` 按当前版本读取脚本或音频字节。宿主负责执行和播放决策。静态文档不能直接发起这两类调用。端到端多格式包集成回归见 [`crates/fl_host/tests/epub_and_dict_integration.rs`](../crates/fl_host/tests/epub_and_dict_integration.rs)。

### 外部样式表与 CSS 图片

- 按 [CSS Variables 1 §2](https://www.w3.org/TR/css-variables-1/#defining-variables) 和 [CSS Values 4 §4.5](https://www.w3.org/TR/css-values-4/#relative-urls)，在使用变量的声明所属目录解析相对地址。例中若 `theme/tokens.css` 定义 `--art:url(red.png)`，`book/main.css` 以 `background:var(--art)` 使用它，则读取 `book/red.png`。直接继承已经算好的图片值时保留原声明目录。行内声明使用文档目录。缺图、越界或不支持的协议都不会改从另一个目录重试。
- [CSS Syntax 3 §4.3.5–§4.3.8](https://www.w3.org/TR/css-syntax-3/#consume-url-token) 的字符串和 URL 转义在百分号解码之前处理。`@import`、字体和图片复用同一解析器。作者文本不能指向引擎内部的图片编号。
- [CSS Images 4 §2.2](https://www.w3.org/TR/css-images-4/#image-set-notation) 的 `image-set()` 先排除不支持的 MIME 类型，同一分辨率保留第一个候选。选择不低于设备像素比的最低分辨率，全部较低时取最高值。仅对入选的外部地址请求图片。零分辨率不绘制。背景与浮动轮廓还可在渐变与 URL 之间选择。
- `::before`、`::after`、`::marker` 和 [页边距盒](https://www.w3.org/TR/css-page-3/#margin-boxes) 分开保留生成内容与盒样式。计数器和引号改变文字位置时，已选图片仍按原来源与密度排版。页眉页脚按最终页码求值，未生成的左右页模板不消耗文件额度。图片不写回源 DOM。
- 容器查询在测量时加载会改变布局的生成图片、列表标记和浮动轮廓，使用所选密度下的固有尺寸。各轮对同一目录、同一地址只读取一次，按单轮最多引用数扣减总额度，缺图也不反复重试。背景、边框和页边距盒只在最终排版时加载。
- [CSS Syntax 3 §4.3.6](https://www.w3.org/TR/css-syntax-3/#consume-url-token) 与 [CSS Backgrounds 3 §2.10](https://www.w3.org/TR/css-backgrounds-3/#background) 要求完整解析。未加引号的 URL 含未转义的内部空白，或背景简写在位置缺失时写了斜杠与尺寸，都会使整条声明无效，原来的图层和底色保持不变。
- [宿主回归](../crates/fl_host/tests/resources/css_images.rs) 同时核对资源用途、包内键、文件系统与内存包的帧和 PNG、页码墨迹、未选地址零请求及重排后的密度选择。

### 生成内容、列表标记和朗读

[CSS Content 3 §1.2](https://www.w3.org/TR/css-content-3/#alt) 允许在内容列表后写斜杠和替代文字。显式空串让装饰保持静音，省略斜杠时使用实际生成的文字。属性读取与计数器计算沿用同一元素、同一伪元素顺序和相同的计数器作用域。引号控制符和图片不能放进替代文字。

- 宿主按[可访问名称计算 §4.3.2](https://www.w3.org/TR/accname-1.2/#computation-steps) 的内容顺序收集列表标记、前置内容、源子节点和后置内容。图片标记加载成功时不再读备用序号；显式标记可为图片提供替代文字。隐藏子树、显式命名的标题和链接沿用已有的朗读分组规则。
- 图片与字素采用终排矩形，分页按页盒裁切，拆出的首字母只读一次。朗读片段附在来源元素上，不新增 DOM 路径，不参与搜索、选区与旧书签的 UTF-16 偏移。页眉、页脚独立于章节正文。
- [CSS Lists 3 §3](https://www.w3.org/TR/css-lists-3/#markers) 规定标记盒来自列表项。内置图片与显式生成图片分别处理间隔。竖排时图片用物理高度作行进量，宽度参与首列伸展；侧排须计入字面中线相对字母基线的偏移。方向、首行缩进、双向重排和网格均由正文的行列布局决定。

[标记几何](../crates/fl_engine/tests/markers.rs)、[朗读顺序](../crates/fl_host/tests/semantics.rs)和[分页裁切](../crates/fl_host/tests/chapter.rs)分别检查绘制结果、语义与源文本。宿主输出仍须交由具体平台核查辅助技术的实际播报。

### 静态文档再次加载

同一包端点的 `load` 和 `load_chapter` 可以复用尚未重排或滚动的首帧。协议校验和请求解码照常执行。只比较当前文档的完整请求字节，因而基准目录、语种、书写方向、视图、章节标识和学习单位数均参与判定。切换字形度量后端后重新排版。重新加载成功总会分配新的文档号，旧输入、旧分页命中和先前的位图标识同时失效。失败保留原会话。

每次加载都重新向提供方申请资源。按用途、规范键、字节上限和调用顺序逐项核对，区分拒绝、空文件和非空文件，后备字体同时检查族名、数据、面索引、实例及顺序。遇到第一项不同就停止核对，让新内容决定剩余依赖。已取回的这段结果按顺序交给本轮排版，每项用一次。这样即使样式表移除了导入，也不会向宿主读取已经失效的依赖，或把同一请求发送两次。

在同一静态文档的滚动原点使用 `reflow` 切换视图时，还可保留刚离开的一个版面。它只供完整视图参数相等的下一次返回使用，资源照常逐项重新申请。修改主题、指针能力、字号或排版设置都会参与判定。复用时照常递增修订号和布局代号、丢弃旧分页并清空旧输入。首次实际滚动、刷新、换文档或转入脚本后不再携带备用版面。

每个版面的读取记录最多 128 项和 16 MiB 资源，首帧 PNG 最多 4 MiB。备用版面还要求 DOM 不超过 4096 个节点，文字范围不超过 8192 项，绘制指令不超过 4096 条，帧与显示列表的合计序列化长度不超过 4 MiB，且不含独立图像。这里约束的是保留条件，不能据此推算进程总内存。超过容量仍完整排版。目录输入、带子框架的页面（含内联、数据地址和空白文档）、样式诊断、容错加载与脚本执行各自保留完整流程。接口验证见 `local_resource::reload::tests` 和 `endpoint::initial::tests`。

### 交互文档的绘制结果

每次交互加载都会新建脚本会话，每次事件仍在本轮会话中执行。定时器、微任务、宿主动作和资源授权都按正常流程处理。脚本执行后，只有最终 DOM 的结构、节点内容、属性、排版标记、文档模式、视图、度量后端和当轮资源读取结果均一致时，才可复用版面和 PNG。即使像素相同，无障碍名称变化也会重新排版。重载时换文档号，事件更新时换修订号，旧输入和旧分页命中均失效。

这里最多保留当前结果和前一份符合上述容量限制的版面。脚本快照还要求 DOM 不超过 4096 个节点，标签、属性名值和文本合计不超过 1 MiB。目录、子文档接口、含 `iframe` 的快照、图像校验和样式诊断均走完整排版流程。读取记录不能用来延长当轮授权。

### 同一文档内复用完整位图

在端点完成上述核对后，若完整帧允许留存，回复会标出 `retain_view: true`。允许复用的是这次实际交付的整图。修订号和文档号一起标识这次交付。客户端保留完整 PNG 的独立副本和解码图，在原有会话预算内最多留两张。换文档、滚动或淘汰后不再声明持有旧图。

`activate`、`set_value`、`reflow`、`tick` 请求可携带 `retained_views`，其中 `document` 和 `latest` 指明当前文档及修订号，`earlier` 可指出仍然持有的另一张图的修订号。只有先前交付的版面通过本轮复核、完整位图与保留记录逐字节相等、文档相同且交付修订号在请求列表中时，宿主才省略 PNG。此时 `reuse_view` 指向较早的交付修订号，`retain_view` 仍为真，后续按这次回复的新修订号登记。例如翻面时先收齐第 0 和 1 版，返回正面时第 2 版可以引用第 0 版，再次返回背面时第 3 版可引用第 1 版。

客户端必须核对本轮声明、文档、修订号和物理尺寸。不得同时接受完整 PNG、滚动补片或分页原点补片。当前页面的动作、无障碍信息、时间线、几何和版本都由本轮返回。旧客户端不声明持有，始终收到完整图像。新客户端收到没有 `retain_view` 的帧不会向旧端点发送此扩展。

## 容错首帧与加载诊断（X3 原型）

协议 1 的 `load_resilient` 需要 html、view 和布尔值 scripts；包模式静态加载（`scripts: false`）可选传包内条目路径 `entry`（不可与交互子文档的 `frame_document` 同传，且目录模式拒绝 `entry`），使 `OEBPS/Text/*.xhtml` 等子目录章节可按自身目录解析 `../Styles/*.css` 与 `../Images/*`；脚本开启但回退静态排版时同样优先沿用 `frame_document` 或 `entry` 的包内父目录。Dart 的 `loadResilient` 默认关闭脚本。只有显式允许脚本的包端点才能传 true。脚本执行或快照提取失败时，销毁临时脚本会话，从未修改的 HTML 静态排版，丢弃动作与事件处理器。替换图片、背景与边框在选图时额外校验可解码性，重排沿用该策略。无效请求、超出脚本预算、布局或最终绘制失败仍会拒绝换页并保留旧帧。原有三种 load 行为不变。

首帧带 diagnostics。宿主按文档号保存，滚动和重排不刷新。字段只含汇总，不能用它还原属性名、地址、脚本文本或异常消息。正常返回的语义节点仍含正文，切勿记录整份回复。

- unknown_properties 和 unsupported_values 统计匹配到的不同作者属性和值组合。unknown_at_rules 和 rejected_selectors 分别统计解析时遇到的未知规则和拒绝的选择器列表。
- resource_errors 统计读取、限额和解码等失败。包提供方返回空也计入这一项。permission_denied 记录引擎明确拦截的路径、远程请求与脚本媒体拒绝。按发生次数计，多次解析可重复计数。
- 默认保留八项加载诊断。只有在 `scripts: true` 时可显式请求 `report_console: true`（Flutter 的 `reportConsole`），成功运行后增加 `console_errors`，汇总各活动窗口的 console.error 和失败断言次数。未请求或脚本回退时省略此项，Flutter 返回 null。零表示已采集且未报错。计数不触发静态回退，诊断不含消息正文。
- script_errors 在静态加载时为 null，脚本准备失败至少计一次。外链脚本不可用可同时触发资源或权限计数和脚本错误。static_fallback 为 true 时宿主应停用脚本交互。

Flutter 预览的练习卡和词条在右上角展示加载诊断。Fushi 主应用开发模式仍待 H6 接入验证。

## 词典和练习卡交互端点（S3 原型）

`Endpoint::interactive(provider)` 在包资源范围内额外接受 load_interactive、activate 和 set_value。普通 load 始终关闭脚本。内联脚本和获准的外链脚本执行后将静止快照交给排版引擎。点击只传文档代号、修订号和视口内的 CSS 坐标，宿主按绘制顺序命中元素，复核脚本 DOM 路径、标签、ID 和链接。页面无法从命令指定任意选择器或执行代码。

交互、实时和开启脚本的容错加载可传 `script_preloads` 字符串数组（Dart 参数 `scriptPreloads`）。宿主从当前包清单挑选页面可能动态插入的脚本，使用与脚本元素 src 相同的原始字符串。每次加载重建映射。初始脚本和候选脚本按原始地址去重，按首次出现顺序从同一个提供方读取。登记不触发执行，实际执行仍由脚本类型和 DOM 插入决定。未登记、缺失或无法解码的源码在尝试执行时报告脚本错误。静态加载不接受非空清单。

### 交互子文档

静态宿主可在同一帧通过 `HitRegion::embedded_view` 取回已经绘制的本地同源子文档。几何、子视口、命中区域和源 DOM 取自同一轮排版。子页的旧绘制条目已转入父帧。未授权的地址、未加载或不可见的框架、静态的空白页、srcdoc、数据地址和缺少同源权限的沙箱不提供这条路径。普通对照转储不保留静态子页快照。交互文档仍由脚本宿主逐层验证导航代号和访问授权，不能用静态入口为跨域消息或无障碍树放行。

在 load_interactive、load_realtime 或 scripts 为 true 的 load_resilient 中传入 `frame_document`（Flutter 的 `frameDocument`）来启用。值为当前顶层文档在资源包里的规范键，例如 `dict/entry.html`。顶层 HTML 仍由宿主提供。该键确定相对资源的基准目录和自引用检查的起点。不能传绝对路径、空路径段、点段、反斜杠、查询或片段。省略时维持原有的单脚本会话。

子文档可使用 srcdoc、空白页、HTML 数据地址和包内 HTML。包回调须按 frame 用途检查条目。获准执行脚本的同源子文档按自身目录解析包内声明的外链脚本。外链必须另获 script 用途授权。子框架先于父窗口完成 load，再统一推进同源消息和计时器。脚本修改过的子文档参与首帧与后续事件绘制，重排沿用最近成功发布的快照。已移除的框架不占新画面的槽位。示例与上限见[脚本沙箱复核](script-sandbox.md)。

主文档及同源子文档的脚本同步布局和最终绘制在同一条宿主命令内按包内规范键缓存已读到的字体字节，最多 64 项且合计不超过 32 MiB。未缓存的字体仍走原有提供方。缓存随命令结束释放，换页、点击和重排重新读取。带子文档快照的重排也在该次绘制内共享字体。桌面桥每条命令的 128 MiB 传输上限不变。

包模式启用交互子文档后，activate 与 set_value 沿绘制时的变换和内容盒圆角进入嵌套子窗口，使用已发布快照的树序找到脚本上下文，再核对实际元素路径、标签、id 和 href。只允许同源且可执行脚本的子窗口接收输入。hit 只为可编辑控件返回 field，密码框不开放。子文档事件不授予主文档媒体或卡片动作权限。

同源窗口的语义节点在宿主元素的位置进入朗读顺序。路径以框架元素路径加 `/::document/` 为前缀，嵌套时逐级追加。每个字素先裁到子视口，再沿实际绘制变换和祖先裁剪映射到上层。隐藏、未加载及不透明源窗口不导出内容。主文档的查找、选区和 UTF-16 书签不拼入子文档文字。宿主不可把这些带前缀的路径当作主文档链接或脚本选择器。

脚本查询的子视口取视觉变换前的内容盒，按 CSS 像素对齐。四边的百分比内边距和外边距按包含块行内尺寸解析。弹性项目使用容器内容盒，网格项目使用所跨网格区域，绝对定位元素使用定位包含块。脚本、绘制、语义和点击沿用同一组使用值。读取几何前先更新各级父窗口的布局，同一任务内修改框架宽度后即可读取新尺寸。视口变化在结算或实时采样时派发 resize 和媒体查询变更。无布局盒时尺寸为零。

有效 srcdoc 优先于 src。修改有效来源、移除后重新插入元素都会建立新的导航。旧窗口的计时器、消息、外链和加载事件不再执行，快照只发布仍然在树中的窗口。sandbox 的新限制在后续导航生效。

成功点击后按本轮结果发布画面，同一文档的 revision 加一，旧输入失效。只有明确协商的整图复用可省略 PNG。一次回复至多含一个 action，kind 是 sound、entry 或卡面专用的 pycmd，target 由宿主再次校验。失败换页保留旧文档。点击后的脚本或绘制失败会丢弃已变更的脚本会话，保留旧画面，需要重新加载才能继续交互。

hit 对可编辑控件回复 field，取值为 text、multiline 或 select。set_value 按版本与 CSS 坐标重新命中控件，把 value 作为字符串提交，依次派发 input 和 change。输入、滚动都不取得点击权限。控件内部生成盒与伪元素的命中归属最近的源元素，保留原始裁剪与变换。宿主应在输入法提交时发送最终值，不发送预编辑状态。

交互文档的 scroll 使用当前帧滚动范围夹取绝对坐标，未移动时不分发事件。横向右起排版允许负坐标。移动时经页面脚本运行前保存的入口进入 CSSOM 事件调度。单窗口已有可平移的布局时直接使用已发布的范围和根元素的 scroll-behavior，页面读取或写入 CSSOM 仍按当前状态同步排版。

所有事件、计时器和动作检查完成后，宿主比较本次快照和上次发布的文档。仅剔除序列化器记录的视口属性字节区间，保留样式、动画、内层滚动、文本节点边界及全部页面内容。字节完全相同且最终位置等于目标时，按静态页相同的像素相位和版本规则投影并生成补片。监听器修改样式或正文、脚本重定向滚动、启用子窗口或布局不能整体平移时，使用完整快照。

### 主文档脚本的同步排版

交互加载、开启脚本的容错加载和实时时钟都使用 `EngineLayout::for_package`，并通过 `with_pointers`、`with_default_lang` 与 `with_host_matrix_css` 将当前视图的指针环境、文档级默认语种回退（`default_lang`）与零特指度宿主排版矩阵层（`kihon_hanmen`、`hanging_punctuation`、`harmonize_fonts`、`punctuation_style`）同步注入同步排版的 `DomTree`。`getComputedStyle` 已解析样式表同步序列化 `text-autospace`、`text-spacing-trim`、`ruby-overhang`、`line-snap`、`line-grid`、`hanging-punctuation`、`-fl-font-harmonize` 与 `-fl-punctuation-style`，确保主文档脚本读取元素矩形、计算样式、滚动几何和媒体查询时与最终渲染帧零漂移，且作者显式 CSS 仍按标准层叠优先覆盖。每条交互命令执行脚本前更新布局提供者并清空旧几何；重排使用目标视图，其余命令使用最近成功发布的视图。脚本任务内 DOM 和动画未变化时仍复用最近的布局。同源交互子窗口通过 `EngineLayout::package_child` 建立独立的资源基址、视口和几何缓存。主文档的默认语种和宿主矩阵样式不会泄漏到子窗口。

### 脚本快照中的文本节点边界

脚本可以向同一个元素连续追加多个文本节点，空文本也占一个 DOM 子节点位置。HTML 重解析会合并相邻文本并丢弃空节点。内部快照仅在需要恢复的位置记录直接子节点的 UTF-8 字节长度，用非文本节点分隔各组。记录沿用同进程保留名，在样式级联前移除，不写入页面脚本读取的 `innerHTML` 或 `outerHTML`。排版端先校验整个元素的子节点顺序、字节数和字符边界，遇到 HTML 纠错或换行规范化导致的长度不符时保留解析结果。

命中和光标仍返回原文路径、`node_index` 和节点内 UTF-16 偏移。空文本没有可见矩形，但会影响后续文本的节点编号。快照是进程内的排版输入，不适合跨进程传递或长期存档。

### 输入设备与媒体查询

协议 1 的 view 新增可选数组 `pointers`。值按主设备优先排序，允许 `fine`、`fine_hover`、`coarse`、`coarse_hover`。前半部分表示精度，带 hover 后缀表示支持悬停。只提交能力，不传设备标识、位置或按键。Rust 端可用 `Pointers::new(&[Pointer::Coarse, Pointer::FineHover])` 表示以触控为主、另接鼠标。此时 pointer 为 coarse，hover 为 none，any-pointer 同时匹配 coarse 与 fine，any-hover 为 hover。

省略或传空数组沿用锁定的无指针对照环境。每次 load 和 reflow 都传完整视图，重排时省略该字段会清除之前的设备能力。主指针或汇总能力变化会触发重新排版，已创建的媒体查询仅在匹配结果改变时收到 change。单独切换设备不派发窗口 resize，也不授予用户激活。未知枚举值或非数组输入拒绝执行。

主文档的 CSS、脚本同步布局、matchMedia、容器查询复算、子文档 CSS 和 picture / sizes 选图共用相同设置。设备能力不包含当前位置，不能据此判断元素是否正被悬停。每个获准执行脚本的同源子文档使用本窗口的布局提供者，沿用设备能力，按自己的内容盒求视口。宿主的语种回退和矩阵样式只注入主文档。

### 指针命中、平移和触摸反馈

`Snapshot::metadata` 的可选 `pointer` 字段和位图属于同一文档及布局版本。无指针样式、链接或其他可反馈目标时可省略。旧帧和没有该字段的帧沿用平台默认行为。坐标使用 CSS 视口像素，不能把设备像素或未扣除视图缩放的点直接传给 `FlRaster.pointerAt`。

- `areas` 按绘制顺序记录局部矩形、逆投影及裁剪。后画的普通盒可以挡住下层的链接。多片段行内盒不合并成大矩形。可选 `masks` 复用选区的圆角、路径与投影命令。命中和按压着色使用同一条裁剪链。
- `axes` 记录元素局部坐标中的 `touch-action` 及其父级索引。平移取从目标到最近滚动容器的交集，缩放另查到文档根。只有可访问子文档附带子层。进入子视口后在子文档内重新判断，边框与圆角外仍属于父窗口。元数据不携带链接目标、资源地址或内部节点号。
- 自绘宿主调用 `FlPointerHit.beginPan(起点, 初始位移)`，保留返回的 `FlPan`，后续位移及惯性用 `constrain` 投影。旋转、非等比缩放和镜像都会影响起始方向。`pan-left` 允许手指向局部右方起步，同一次手势可以反向。换帧后新手势重新命中，旧帧的点击、长按和拖放不能转交新帧。
- `FlView` 将标准 `cursor` 关键字映射到系统光标。图像光标仍报不支持。`-webkit-tap-highlight-color` 控制按压颜色，透明色保留命中。`-webkit-touch-callout:none` 只抑制触摸触发的默认长按菜单。`-webkit-user-drag` 和兼容别名 `user-drag` 与 HTML 的 `draggable` 一起决定是否通知 `onDrag`。拖放载荷、目标授权与跨程序传输由宿主处理。
- 双指缩放检查两个起点，触摸限制不改变文本选择、普通点击、无障碍激活和外部控制器设置。传入 `onScroll` 时，滚轮位移先换到局部视图，再换成 CSS 位移。

依据见 [Pointer Events 3 第 8 节](https://www.w3.org/TR/pointerevents3/#determining-supported-direct-manipulation-behavior)、[CSS UI 4 光标](https://www.w3.org/TR/css-ui-4/#cursor)、[Apple CSS 扩展](https://developer.apple.com/library/archive/documentation/AppleApplications/Reference/SafariCSSRef/Articles/StandardCSSProperties.html) 和 [MDN 触摸高亮](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Properties/-webkit-tap-highlight-color)。回归覆盖 `fl_host/tests/pointer.rs`、脚本侧 `script/pointer.rs` 和 Flutter 的 `test/pointer_test.dart`、`example/tool/pointer_test.dart`。

### 文档级默认语种（`default_lang`）

Rust 端 `View.default_lang: Option<String>` 与协议 1 JSON `view.default_lang` 提供可选的 BCP 47 默认语种标签（如 `"ja"`、`"zh-Hans"`、`"zh-Hant"`、`"ar"`），为未显式声明 `<html lang="...">` 的词典词条、SRS 卡片与章节片段提供 OpenType `locl` 字形、约物挤压、`text-autospace`、断行与自动连字符词典上下文。

- 仅当元素整条祖先链均未声明 `xml:lang` 或 `lang` 属性时回退至 `default_lang`；文档节点显式声明的 `xml:lang="..."` / `lang="..."`（含表示语言未知的空值 `xml:lang=""` / `lang=""`）始终优先，绝不被宿主默认值覆盖。
- 协议 1 校验 `view.default_lang`：拒绝超过 64 字节或包含任意控制字符的非法标签（返回 `Error::InvalidView`）；合法字符串自动去除首尾空白，空串、纯空白与省略/null 均归一为 `None`。
- `Session` 的连续排版与原生分页（`native_page` / `Deck`）均透传 `View.default_lang`；通过 `reflow` 变更 `default_lang` 会递增修订号并按新语种重新排版。引擎库另提供无破坏加法入口 `fl_engine::render_html_with_lang` 与命令行选项 `--lang <bcp47>`。

### 宿主多语种排版增强开关与层叠退回规则

Rust 端 `View`、协议 1 JSON `view`、Flutter `FlSettings` 与命令行 `fl-engine` 支持以下四项排版设置。缺省时不注入相应的宿主规则，正文可以使用引擎的语种默认值。

| Rust `View` / 协议 1 JSON | Flutter `FlSettings` | `fl-engine` CLI | 注入的零特指度矩阵规则 |
|---|---|---|---|
| `kihon_hanmen: bool` | `kihonHanmen` | `--kihon-hanmen` | `:where(body) { line-grid: create kihon-hanmen; line-snap: baseline; }` |
| `hanging_punctuation: Option<bool>` | `hangingPunctuation` | `--hanging-punctuation` | `:where(p, li, blockquote, dd) { hanging-punctuation: first allow-end; }` |
| `harmonize_fonts: bool` | `harmonizeFonts` | `--harmonize-fonts` | `:where(:root) { -fl-font-harmonize: auto; }` |
| `punctuation_style: Option<String>` | `punctuationStyle` | `--punctuation-style <normal\|kaiming\|fullwidth>` | `:where(:root) { -fl-punctuation-style: <mode>; }` |

- 协议 1 的 `hanging_punctuation` 缺省或为 null 时，中日韩正文按语言自动启用 `allow-end`。true 启用表中规则，false 在根元素上注入 `none`。Rust 的 `View::hanging_punctuation` 使用 `Option<bool>`，原来使用 true 的调用方改为 Some(true)，沿用语种默认用 None，显式关闭用 Some(false)。Flutter 的 `hangingPunctuation` 返回 `bool?`，保留同样的三态。该接口方案待 #144 定案。
- Flutter 的 `FlSettings(hangingPunctuation: false)` 会明确发送 false。`copyWith(hangingPunctuation: null)` 恢复按语种选择。读取时可用 `== true` 判断是否强制启用，用 `== null` 判断是否跟随语种。
- **默认尊重作者显式 CSS 退回**：上述规则全部以零特指度 `:where(...)` 注入到位于所有作者 `@layer` 与未分层样式表之前的最低优先级宿主矩阵级联层（`fl-matrix`）中。页面作者在 `<style>`、外链样式表、作者 `@layer` 或行内 `style="..."` 中显式声明的任何属性（例如 `p { hanging-punctuation: none; }`、`body { line-grid: match-parent; }` 或 `:root { -fl-punctuation-style: fullwidth; }`）都将按标准 CSS 层叠优先级无条件覆盖宿主默认值。
- **输入白名单校验**：协议 1 的 `view.punctuation_style` 去除首尾空白后仅接受 `"normal"`、`"kaiming"`、`"fullwidth"`（大小写不敏感归一为小写），空串、纯空白与省略/null 均归一为 `None`；含控制字符或其他任意字符串一律返回 `Error::InvalidView`，杜绝任何 CSS 注入风险。
- **会话一致性与跨层闭环**：`Session` 的连续视图、原生分页（`native_page` / `Deck`）与交互脚本同步排版（`EngineLayout`）均同步注入 `default_lang` 与 `host_matrix_css`；经 `reflow` 切换任意开关时自动递增修订号并触发重排，`fl_ffi` C ABI 端到端透传上述字段并对非法输入精确返回 `InvalidView`（`18`）。Flutter `FlSettings` 提供全字段 `copyWith`（省略可空字段 `defaultLang` / `punctuationStyle` 保留原值，显式传 `null` 清空）与 11 字段值相等比较（`operator ==` / `hashCode`，按序比对 `pointers`），`FlSpineReader` 据此在值相等的新实例间复用会话并在任意排版开关变化时精确重建重排；`FlSettings.toJson()` 仅在字段非默认/非空时才序列化对应 JSON 键，未开启时消息报文保持不变。

### 视口变化

`reflow` 校验版本和视图。相同设置返回原帧，不增加修订号。主文档启用交互脚本时，CSS 宽高改变会先派发窗口 resize。脚本能立即读取新布局。再按创建顺序派发匹配状态已改变的 MediaQueryList 的 change。支持 onchange、addListener、removeListener 和事件监听器。只改变 DPR 时不派发 resize，分辨率查询跨过阈值时仍派发 change。`MediaQueryList.media` 和事件的 `media` 返回同一份 [CSSOM 序列化](https://drafts.csswg.org/cssom/#serialize-a-media-query-list)。原始查询单独保留，不能用已舍入的字符串重新判断阈值。

媒体查询与样式级联共用 [Media Queries 4 条件语法](https://www.w3.org/TR/mediaqueries-4/#mq-syntax)。非法项逐项输出 `not all`，未知条件保留原文并按三值逻辑求值。比较视口尺寸和宽高比时，开区间直接比较，闭区间与等值采用参考端的一个 LayoutUnit 边界。宽高比按交叉乘积判断，数学函数作为第一个无量纲值时先按整数上下文处理，分母按非负数处理。这与参考端[解析顺序](https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/css/media_query_exp.cc)和[媒体特性比较](https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/renderer/core/css/media_query_evaluator.cc)一致，正文度量和容器查询不使用这条边界规则。

设置 `FL_CHROME` 后运行 `cargo test --release --locked -p fl_host --test viewport -- --include-ignored`。对照脚本读取当前浏览器的指针能力，逐项检查 [原始查询](../crates/fl_host/tests/media_queries.json) 的序列化和匹配结果。另测修改对象属性、监听器回收、跨阈值重排及事件顺序。

事件期间不授予用户激活。回调改写的内容与新视图一起发布，成功后同一文档修订号增加一次。监听器报错时保留上一帧和旧版本，停用已变更的脚本会话。实时模式沿用已推进的时间，返回新的下一次采样期限。改变书写方向时重置视口滚动，其他重排保留偏移并按新范围夹取。静态文档仍复用解析结果。

资源提供方可能在脚本工作线程接收请求，须保证有界响应。当前命令的读取权限被撤销后，工作线程无法再向包请求资源。原生读取已开始时，宿主会等它返回再关闭这次访问。外部 I/O 的超时仍由提供方负责。详见[调用边界](script-sandbox.md)。

`Endpoint::interactive_card` 由宿主预先登记该包允许的命令。空集合不暴露 pycmd。仅在宿主点击期间接受精确匹配，命令与词条、发音共享动作额度，调用方复核才执行。预览只登记 showAnswer，不接受复习评分，不写入 SRS。

详见[脚本边界与复测](script-sandbox.md)。

## 实时会话（H10）

交互端点接受 load_realtime。首帧的 timeline.elapsed_ms 为 0。后续 tick 携带当前文档与修订号、从首帧起算的绝对 elapsed_ms。用单调时钟，扣除主动暂停时间。回退时间、过期版本或普通静态会话上的 tick 会失败。重复同一毫秒只返回原帧，时间前进才发布下一修订。按最近一次采样时间处理交互，长时间空闲后如需精确的事件时刻，先推进时钟再按新帧命中。

timeline.next_ms 是下一次采样的最早时间。动画运行时可在下一个显示节拍采样；仅剩定时器时可等到它到期；null 表示空闲。事件处理器、结束微任务可能启动新动画，因此终点后允许再采样一帧。tick 不授予点击权限。实现仍完整重排和绘制每个采样帧。传入 frame_document 时，同源窗口共用一条时间线和每帧任务上限。到期任务按绝对时刻和全局排队次序执行，随后各窗口在同一时刻采样动画。performance.now() 相对每个文档的建立时刻计时。不透明源沿用独立时钟，不参与页面唤醒。

## 视口预取和图像预算

支持整像素平移的快照返回 `generation` 和 `preview_scroll: true`。收到标志后可请求 `preview_scroll`，传当前 version 和下一位置 x、y，使用 CSS px。坐标须在滚动范围内，与当前可视区域沿一个轴相交，CSS 和物理像素均须对齐。它只从原始排版绘制可能露出的补片，返回当前版本、generation、目标 scroll、dpr、`preview: true`、以当前视口为 0 号复用源的 reuse 和 PNG。失败不移动文档。交互文档只允许从已发布且可整体平移的快照预取。预取不会执行脚本、推进动画或发出滚动事件。正式滚动若改变正文或样式，重新排版产生新代号，先前的预取图失效。真正滚动仍须提交 `scroll` 获取新的版本和语义。普通滚动也从原始布局绝对定位，生成回复失败则恢复上一次位置、输入和快照。

普通文档可选用 `FlSession(transport, prefetchScroll: true)`，默认关闭。在队列空闲且预算能容纳三个视口时，沿刚完成的位移预测不超过半屏的区域。已有足够覆盖时停止预取。若两张图同轴、处于同一版面且完整覆盖目标，客户端按设备像素无滤镜覆盖拼图，再把实际持有的位置列入 `retained`。宿主仍然处理正式滚动，只有返回同一文档及版面代号的原位复用指令才能显示拼图。斜向、越界、相位不符或存在空隙时按常规请求补片或完整图。拼图后只保留前进方向的来源图和同版面的原点，其他图按预算淘汰。普通原点用于回滚，不能作为章节分页补片的依据。章节仍由阅读器安排预取。

Flutter 接受传输层提供的 Uint8List 和既有 Base64 PNG。连续视口和原生页共享会话预算，默认 16 MiB 且最多 8 张，按解码后宽 × 高 × 4 计。调用方显示句柄独立持有，预算不包括应用额外持有的句柄和瞬时绘制内存。换文档、换排版和关闭都会清空。连续阅读只预测最近位移的一步，对开按翻页方向预取一页。队列繁忙、越界、内存放不下当前页组及预取结果时不预取。压力下先释放尚未显示的预取图，再按最久未访问顺序淘汰。保留至多 8 个最近预取后未读即淘汰的页号，直到实际读取或失效前避免反复解码。预取失败不替换当前画面，下次正式请求照常报告错误。

## 文档内图片栅格复用

每次成功加载的文档拥有独立的 RasterCache。普通整帧、滚动补片、重排和实时脚本产生的新帧共享它，换文档不复用。匹配需要资源字符串和目标物理宽高全部相同，索引相同不能代替内容匹配。原尺寸位图继续走整数预乘混合，SVG 和缩放图片走原合成路径。只缓存 CPU 绘制端无额外变换的整图命令，包括画面中的渐变图片。缓存不替代布局，也不覆盖任意源矩形裁剪、图案平铺或系统 GPU 纹理。

上限为每篇文档 32 条、资源字符串与像素合计 16 MiB，按最近使用顺序淘汰。超大结果照常绘制但不保留，解析失败不缓存。预算不含分配器、条目管理、正在绘制的临时内存或 Flutter 的视口位图。释放最后一个缓存句柄才归还保留的图片。直接调用 fl_engine::rasterize 不复用跨帧缓存。

## CSS 点击与选择

pointer-events:none 与不可见的盒不进入命中区域。仍逐个检查后代，允许显式恢复 auto 或 visible。透明度为零本身不禁用点击。已实现的是 HTML 盒的 auto 和 none，不覆盖 SVG 图形内部按填充或描边判定的取值。

用户点选高亮遵循 user-select 和 -webkit-user-select。none 禁止点选该文本并从跨越它的高亮中排除相应片段，显式 text 或 auto 可恢复。all 将同组的连续字素作为整体。分开的高亮片段仍算一次点选。链接操作、全文查找、朗读、显式范围高亮和 DOM 偏移不依赖这项选择策略。本机对照见 [CSS 缺口](css-gaps.md)。

### 阿拉伯语连写与婆罗米系 Akshara 无损覆盖层高亮

Rust 宿主可调用 `Session::ink_highlighted_frame(version, layers)` 获取墨迹着色帧。每层使用原字素几何组成裁剪路径，在原有变换和裁剪下重放已有字形与描边。重叠选区使用非零绕数合并。该方法不改动快照，也不重新整形。矩形背景高亮仍使用下列接口。

`Session::overlay_commands` 与 `Session::highlighted_frame` 直接读取完整整形后生成的字素簇几何矩形并在正文帧之上追加独立的高亮图层。普通矩形使用 `Command::Box`，绘制端须保留随附的变换和裁剪分组。高亮无需改写或拆分 DOM。

- **阿拉伯语连写词与合字子簇**：对阿拉伯语词中连写字母以及 `لا` / `لإ` 等强制合字的前后两个逻辑字符，覆盖层按各自逻辑 UTF-16 区间分别生成独立不重合的正宽度选区矩形；`highlighted_frame` 中的正文字形绘制命令（`GlyphRun`）与原始 `snapshot.frame` 完全一致，绝不破坏阿拉伯语连写形态（`init` / `medi` / `fina`）。
- **婆罗米系正字法音节簇（Akshara）**：天城文等婆罗米系复合音节（如 `क्ष`、`त्रि`）作为不可拆分的原子字素簇整块高亮；传入落入 Akshara 内部的 UTF-16 偏移时返回 `Error::InvalidRange`。
