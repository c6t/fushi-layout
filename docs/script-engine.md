# 词典脚本引擎选型与 DOM 子集方案

本文档对应 Issue #18，记录 `crates/fl_script` 的 JS 引擎选型、Boa 与 QuickJS 的实测数据、词典用 DOM 子集实现清单及安全沙箱边界。文中数字都来自本仓库可复跑的基准（§2），不是引用值；没测的项明确标「未测」。

## 1. 引擎选型：QuickJS（`rquickjs 0.11` / QuickJS-ng）vs Boa（`boa_engine 0.20`）

### 选型结论（已裁定：QuickJS）

**裁定人：W1ght；日期：2026-12-11；记录：Issue #18。** `fl_script` 的 JS 引擎从 Boa 切换为 QuickJS（`rquickjs`，MIT）。

依据（PR #33 实测，复测见 §2）：

- Boa 0.20 有三处 `fl_script` 层补不上的沙箱缺口：深嵌套（解析器 / `JSON.stringify` / `String(嵌套数组)`）栈溢出直接让**整个进程中止**（release 约 7 000 层、debug 约 1 000 层）；JS 堆无上限；正则灾难回溯不可中断。
- QuickJS 对这三项都有原生防护，且都是「报错而不是崩溃」：`JS_SetMaxStackSize` 让深嵌套抛 `RangeError`；`JS_SetMemoryLimit` 让大分配抛 `out of memory`；正则回溯每 1000 步（内置补丁 P8，上游 1 万）轮询一次中断回调，可在墙钟上限内打断。
- QuickJS 加载 jQuery 3.7.1 约快 3 倍、峰值堆约为 1/3～1/5（§2.1）。
- 代价：需要各端 C 编译器（§5），引擎内部是 FFI。`fl_script` 只用 `rquickjs` 的安全 API，本 crate 仍是零 `unsafe`（workspace `unsafe_code = "deny"` 不放宽）。

`ScriptSession` 的对外接口基本不变，变化见 §6。Boa 只保留在 `tools/script-engine-bench` 里作为对照。

### 对比

| 评估维度 | QuickJS（`rquickjs 0.11`，内置 QuickJS-ng 0.11） | Boa（`boa_engine 0.20`） |
|---|---|---|
| 实现语言与构建 | C 引擎 + Rust 绑定，`rquickjs-sys` 用 `cc` 编译内置源码，需要各端 C 编译器（§5） | 纯 Rust，零 C 工具链 |
| `unsafe` 边界 | 绑定层内部是 FFI；`fl_script` 只用安全 API，全 crate 零 `unsafe` | 零 `unsafe` |
| 许可证（本仓 `MPL-2.0`） | `rquickjs` / `rquickjs-core` / `rquickjs-sys`：MIT；QuickJS-ng：MIT。均与 MPL-2.0 兼容 | `MIT OR Unlicense`，兼容 |
| Rust MSRV（本仓 `1.85`） | `0.11` 为 1.85，兼容；`0.12+` 需要 1.87 | `0.20` 为 1.82；`0.21+` 需 1.88 |
| 真实 jQuery 3.7.1 | **必跑测试**（读仓库内 `conformance/corpus/dict/mdx/vendor/jquery-3.7.1.min.js`）：`ready`、`.addClass/.attr/.css`、`.on('click')`、`.toggle()`、`.html('<script>…')`（DOMEval）、`.fadeIn(200)` 虚拟时钟动画全部通过（`real_jquery_3_7_1_runs_in_quickjs_dom_subset`） | PR #33 时实测可跑通同样操作（本基准的最小桥跑通 `ready` + `.toggle()`） |
| 冷启动 / 加载 jQuery / 内存 | 见 §2.1：加载 jQuery min **10.2 ms**，峰值堆 **1.4 MiB**（含全部沙箱开销） | 见 §2.1：加载 jQuery min **34.2 ms**，峰值堆 **4.9 MiB**（最小桥，不含沙箱开销） |
| 执行中断 | `JS_SetInterruptHandler`：函数调用、循环回跳、正则回溯中定期回调，中断异常不可 `catch` | 无中断回调（PR #33 用顶层让出 + `fuzz` 特性指令计数 + 宿主限时等待拼出来） |
| 内存上限 | `JS_SetMemoryLimit`：超限抛 `InternalError: out of memory` | **无** |
| 深嵌套防护 | `JS_SetMaxStackSize`：抛 `RangeError: Maximum call stack size exceeded` | **无**：解析器 / `String(嵌套数组)` 栈溢出、**进程中止**（§2.2） |
| 正则灾难回溯 | 可被中断回调打断（§2.2、回归 `q3_…`） | 不可中断，只能放弃线程、让它在后台跑完 |

## 2. 实测

本节数字是基准仍用 `boa_engine 0.20` 时测的；基准此后已升到 `0.21`（`tools/script-engine-bench/Cargo.toml`），未按 0.21 复测。

### 2.1 jQuery 3.7.1 加载与交互基准

方法：`tools/script-engine-bench`（独立 Cargo workspace，不进仓库默认构建）。它是**一次性选型基准**：只为复现本节数字保留，不随 `fl_script` 演进补测新功能，计时结果不作任何门槛；CI 的 `script-engine-bench` job 只跑 fmt / clippy 与一次两引擎 jQuery 冒烟，防止 `fl_script` 改桥 / 垫片后基准无法复现。Boa 与 `peak_alloc` 依赖只在这里，锁文件不随主工作区升级；不再需要复现时整个目录连同 CI job 一起删除（issue #70）。两个引擎跑**同一份** `crates/fl_script/src/dom_shim.js`、**同一个** Rust DOM（`fl_script::dom::ScriptDom`）、同一段 HTML 与操作：

- QuickJS：直接用生产实现 `fl_script::ScriptSession`，**含全部沙箱开销**（工作线程、通道往返、中断回调、内存 / 栈上限、私有原生桥的参数校验）。
- Boa：基准内的最小原生桥（线程局部状态 + 函数指针，同名 43 个原生函数），**不含**沙箱预算与工作线程，因此 Boa 一侧的数字偏乐观。
- 裸引擎冷启动：QuickJS `Runtime` + `Context::full`；Boa `Context::default()`。「引擎+DOM 垫片初始化」：QuickJS 为 `ScriptSession::new`；Boa 为建上下文 + 解析 HTML + 安装原生桥 + 执行垫片。
- 加载 jQuery：执行整个 jQuery 源码。ready：绑定 `$(document).ready` 处理器（`.addClass/.attr/.css/.on`）+ 派发 `DOMContentLoaded` / `load` + 结算定时器。点击：宿主点击 `#btn` 触发 `$('#panel').toggle()`，结束后校验 `#panel` 计算样式为 `block`。
- 内存：计数型全局分配器（`peak_alloc`）；`fl_script` 让 QuickJS 经 `RustAllocator` 走 Rust 分配器，两边口径一致。「峰值」为初始化到点击结束期间的峰值增量，「常驻」为点击结束时仍占用的增量。
- 每项 15 轮取中位数，先预热一轮。环境：Windows 11 x64，Intel i5-12600KF，32 GB，`--release`，rustc 1.96.0（MSVC）。

```sh
cargo run --release --manifest-path tools/script-engine-bench/Cargo.toml -- conformance/corpus/dict/mdx/vendor/jquery-3.7.1.min.js 15
cargo run --release --manifest-path tools/script-engine-bench/Cargo.toml -- --probe
```

`jquery-3.7.1.min.js`（87 533 B，sha256 `fc9a93dd…0b1a`，仓库内语料）：

| 引擎 | 裸引擎冷启动 ms | 引擎+DOM 垫片初始化 ms | 加载 jQuery ms | ready+生命周期 ms | 点击 `.toggle()` ms | 峰值堆 MiB | 常驻堆 MiB |
|---|---:|---:|---:|---:|---:|---:|---:|
| QuickJS（`fl_script` 会话，含沙箱） | 0.21 | 2.43 | 10.19 | 0.53 | 0.42 | 1.42 | 1.05 |
| Boa 0.20（最小原生桥） | 1.12 | 6.08 | 34.20 | 2.24 | 1.91 | 4.89 | 0.55 |

补充（同一基准输出）：

- QuickJS 跑完「垫片初始化 + 加载 jQuery min + ready + 点击」只消耗约 **2.2 万**执行步（§4 的计数口径，当时按 1 万步粒度二分；P8 起粒度为 1000 步；issue #70 起基准改为关闭墙钟后直接读 `ScriptSession::steps_used()`，并且 Rust 侧长操作也计入执行步，数字待重测）；默认会话预算 2 亿步约为其 9 000 倍。
- 2 亿步默认预算被 `function f(){for(…1e6…){}} for(;;) f()` 耗尽用时 **2.89 s**；被空循环 `for(;;){}` 耗尽用时 0.32 s（§2.2）。执行步数的是循环回跳 / 调用 / 正则回溯次数，不是字节码条数，所以不同负载的耗时不同；单次调用仍先受 2 s 墙钟约束。
- PR #33 时（Boa 跑完整 `fl_script` 沙箱、QuickJS 跑最小桥）测得 Boa 加载 30.0 ms / 峰值 6.5 MiB、QuickJS 9.6 ms / 1.3 MiB；本次对调后结论不变。slim / 未压缩版不在仓库语料里，本次未复测（PR #33 数据：slim Boa 24.8 / QuickJS 8.0 ms，未压缩 Boa 35.6 / QuickJS 11.2 ms）。
- 未测：移动端（iOS / Android）上的数字、两引擎在 Fushi 真实词典语料上的表现。

### 2.2 沙箱能力探针

每个探针在独立子进程里执行（进程崩溃也能记录）。QuickJS 为 `fl_script` 默认配置（墙钟 2 s、执行步预算 2 亿、JS 堆 64 MiB、JS 栈 1 MiB、16 MiB 工作线程栈）。Boa 按 PR #33 的 `fl_script` 配置：64 MiB 栈的专属线程、单循环迭代上限 500 万、递归上限 512；Boa 没有中断回调，宿主等 2.2 s 后放弃。

| 探针 | Boa 0.20 | QuickJS（`fl_script`） |
|---|---|---|
| `for(;;){}` | 单帧循环上限报错（0.08 s） | 执行步预算耗尽，会话作废（0.32 s） |
| 循环里反复调用含循环的函数 | **宿主 2.2 s 放弃，线程仍在后台运行** | 墙钟中断，会话作废（2.00 s） |
| `/^(a+)+$/.test('a'.repeat(30)+'b')` | **宿主 2.2 s 放弃，线程仍在后台回溯** | 正则回溯中被中断（执行步预算先到，1.85 s） |
| `'x'.repeat(2**28)` | **宿主 2.2 s 放弃，约 512 MiB 分配不受限** | `InternalError: out of memory`（0.01 s） |
| 源码数组嵌套 1 万层 | **进程崩溃：栈溢出** | `RangeError: Maximum call stack size exceeded`（0.01 s） |
| 源码数组嵌套 10 万层 | **进程崩溃：栈溢出** | `RangeError`（0.01 s） |
| `JSON.parse` 10 万层 | `SyntaxError: recursion limit exceeded`（Boa 的 JSON 解析器自带深度限制） | `RangeError`（0.01 s） |
| `JSON.stringify` 10 万层 | **宿主 2.2 s 放弃**（PR #33 在完整沙箱配置下为进程崩溃） | `RangeError`（0.06 s） |
| `String(嵌套数组)` 10 万层 | **进程崩溃：栈溢出** | `RangeError`（0.09 s） |

QuickJS 一列对应三条回归测试：`q1_deep_nesting_reports_error_instead_of_crashing`（数组字面量 / `JSON.parse` / `JSON.stringify` / `String` 10 万层报错、可捕获、会话可继续）、`q2_large_allocations_hit_memory_limit`（`'x'.repeat(2**28)` 与循环分配超 `memory_limit` 报 `out of memory`，释放后会话可继续）、`q3_catastrophic_regex_is_interrupted_inside_engine`（`/^(a+)+$/` 被 `try` 包住，仍在 500 ms 墙钟后约 0～200 ms 内由引擎内中断返回，走的是工作线程正常应答而不是宿主丢弃线程的兜底）。

**正则回溯与中断**：已核对内置 QuickJS-ng 0.11 源码——`libregexp.c` 的回溯循环每 `INTERRUPT_COUNTER_INIT`（上游 1 万，内置补丁 P8 降到 1000）步调用 `lre_check_timeout`，后者调用运行时的中断回调（`quickjs.c` `lre_check_timeout`）。因此正则回溯受墙钟、执行步预算与宿主取消三者约束，`q3` 回归实测通过。

## 3. 词典用 DOM 子集清单与实现顺序

### 第一阶段（已在 `crates/fl_script` 实现）

1. **HTML5 DOM 与节点身份**：`html5ever` 文档与片段（`innerHTML`）解析、`outerHTML` / 整页序列化（属性保留书写顺序）、`Node` / `Element` / `HTMLElement` / `Document` / `DocumentFragment` / `Text` / `Comment` 原型链与按 `NodeId` 缓存的包装对象身份一致性（支持 jQuery `expando` 数据挂载）。所有树遍历、序列化、克隆都是显式栈迭代。
2. **查询与选择器**：`getElementById`、`getElementsByTagName`、`getElementsByClassName`、`querySelector`、`querySelectorAll`、`matches`、`closest`、`compareDocumentPosition`；选择器由与样式系统共用的 `crates/fl_selectors` 解析（Selectors 4 全部结构 / 逻辑 / 语言 / 表单伪类、`:has()`、`:nth-child(An+B of S)`、属性 `i` / `s` 标志、伪元素），与 Chrome 158 一致：伪元素合法但不匹配，jQuery 扩展伪类（如 `:visible`、`:eq()`）与 `[a!=v]` 抛 `SyntaxError`，jQuery 据此回退到它自带的 JS 版 Sizzle（与 Chrome 的路径一致）；`fl_selectors` 只有标准 CSS 一种方言，不提供原生 Sizzle。
3. **节点与属性变更**：`createElement`、`createTextNode`、`createComment`、`createDocumentFragment`、`document.implementation.createHTMLDocument`、`appendChild`、`insertBefore`、`removeChild`、`replaceChild`、`remove`、`cloneNode`、`textContent`、`innerHTML`、`getAttribute`/`setAttribute`/`removeAttribute`/`hasAttribute`、`dataset`、`classList`、`style`（camelCase / kebab-case `Proxy` 同步到 `style="..."`）。插入按 DOM 规范做 pre-insert 校验：成环、非法父节点抛 `HierarchyRequestError`，参考节点不是子节点抛 `NotFoundError`（`DOMException`）。
4. **脚本执行**：文档 `<script>` 按序执行（经典脚本、非严格模式），单个脚本报错（含 `SyntaxError`）或 `src` 缺失只记入 `ScriptReport.errors`，不影响后续脚本与 `DOMContentLoaded` / `load` / 定时器；动态插入并连入文档的内联 `<script>` 同步执行（jQuery DOMEval 依赖此行为），外链脚本按异步脚本执行（load 前插入的在 `DOMContentLoaded` 之后、`load` 之前，之后插入的在下一次结算推进时钟之前），执行后派发 `load` / `error`；`innerHTML` 插入的脚本按规范永不执行。
5. **事件与生命周期**：`addEventListener` / `removeEventListener` / `dispatchEvent`（捕获 + 目标 + 冒泡、`stopPropagation`、`stopImmediatePropagation`、`preventDefault`）、`click()`、`DOMContentLoaded`、`load`、`document.readyState`。监听器 / 定时器回调抛错只上报（文本为 `String(e)` 加 QuickJS 调用栈，受错误列表配额约束，见 §4），不打断后续监听器。Promise 任务在每次宿主调用后排空。
6. **样式与几何查询**：`window.getComputedStyle`（UA 默认显示值 + 文档 `<style>` + 行内 `style`，按「普通 < 行内 < 样式表 `!important` < 行内 `!important`」分层、层内按选择器特异性再按书写顺序级联）、`getBoundingClientRect` / `getClientRects` / `offsetWidth` / `offsetHeight`（未挂树或祖先 `display: none` 返回 0×0，满足 jQuery `:visible` / `.toggle()`）。
7. **确定性**：`setTimeout` / `setInterval` / `requestAnimationFrame` 走虚拟时钟，由 `ScriptSession::settle_timers()` 推进、零真实睡眠。QuickJS 没有宿主时钟 / 时区钩子，垫片把全局 `Date` 换成包装构造器：`Date.now()` / `new Date()` / `Date()` 取 Rust 侧虚拟时钟（私有原生桥 `now`），`getHours` 等本地时间读写、`getTimezoneOffset`（恒为 0）、`toString` / `toLocale*String`、多参数构造、`setYear` 与不带时区的 `Date.parse` 一律按 UTC，结果与宿主机时区无关。`Date.parse` 在垫片里逐字移植 QuickJS-ng 的解析语法（ISO 与 `toString` / `toUTCString` 等格式、`PST` / `EST` / `CEST` 等时区缩写表），只把「不带时区」解释为 UTC，不调用读宿主时区的原生实现（Windows 上 QuickJS-ng 不认 `TZ` 环境变量）。不注册 QuickJS 的 `Performance` 内建（它读真实时钟），由垫片提供 `performance.now()`（虚拟时钟起点以来的毫秒数）与 `performance.timeOrigin`（虚拟起点）；`event.timeStamp`、`requestAnimationFrame` 回调参数都取它；`requestIdleCallback` 为 0 ms 一次性定时器（`timeRemaining()` 恒为 50）。`Math.random` 为固定种子（`ScriptConfig::random_seed`）的 mulberry32（纯 32 位整数运算加一次除以 2³²，各平台逐位相同）。动态外链脚本不计入 `settle_max_steps`（与 Chrome 一致），单次结算最多执行 `settle_max_scripts`（默认 256）个，超出记错误并停止本次结算；解析期间与 `DOMContentLoaded` 里插入的外链脚本在 `DOMContentLoaded` 之后、`load` 之前执行，执行后派发 `load` / `error`。`requestAnimationFrame` / `requestIdleCallback` 的回调不是函数时抛 `TypeError`。参考端用同一时间模型（`conformance/reference/script_clock.mjs`，见 [interaction-steps.md](interaction-steps.md#脚本时间模型)），改这里的结算语义或上限要同步改它。 Web Animations（`element.animate()`、`Animation` / `KeyframeEffect`、`getAnimations()`）、CSS 动画与脚本触发的 CSS 过渡由 `anim_shim.js` 与 `anim.rs` 提供：时间线是同一个虚拟时钟，每次结算的定时器跑完后进入静止阶段（有限动画 `finish()`、派发动画事件，页面有变化再结算一轮，最多 8 轮，与参考端 `rest` 同语义），快照把仍有效果的动画写进快照标记 `<meta name="fushi-layout-animations-<后缀>">` 交给排版引擎取样（后缀见下文「滚动偏移」的保留名说明）。

8. **Web API 补全**（`crates/fl_script/src/web_shim.js`，在 `dom_shim.js` 末尾、任何词典脚本运行前由 `installWebApis` 安装；对照能力 `dict-mdx/dom-api`）：
   - **同步布局（布局代 + 脏标记）**：垫片包装所有改树的原生调用，只在影响已连入文档的节点时置脏（改游离子树、模板内容、`DOMParser` 文档和普通属性的同值写入均不置脏，行内过渡还需核对实时列表）；几何 / 计算样式读取时若脏，代加一并清脏，所以一次任务里「改多处、读多次」只推进一次代。读取时垫片还带上当前动画状态（`anim_shim.js` 导出的 JSON，与渲染快照的动画标记是同一份；代变了先做一次样式变更事件，CSS 动画 / 过渡在此建立，对应 Blink 读布局前的样式重算），排版快照与渲染快照同一形式（`anim::document_with_marker`），引擎在级联时把动画效果算进计算样式，`getComputedStyle` 与几何读取因此反映当前时刻的动画值。Rust 侧（`runtime/web_api.rs`、`layout_bridge.rs`）`LayoutCache` 代与动画状态都不变就复用；代变了先序列化排版快照，与上次相同（加了又删的类名）也复用，否则交给 `ScriptConfig::layout_provider`（`fl_script::LayoutProvider`）重排。排版是不经 QuickJS 轮询点的原生代码：每次宿主调用（一个脚本任务，以工作线程的单调任务序号区分，墙钟关闭时同样逐任务重新计数）里真正排版的次数以 `ScriptConfig::max_sync_layouts`（默认 64）为上限，超出后读取沿用最近一次布局并记一条错误（确定、与墙钟无关），排完一次立即复查墙钟截止。`fl_engine` 的实现是 `script_layout::EngineLayout`：按渲染同一套矩阵参数排版（含书写模式、主题、界面缩放三个矩阵轴——参考端的矩阵注入先于页面脚本——以及构造线程的字形度量后端），按 `fl-tree/2` 元素路径对回脚本 DOM。没有提供者时保持第一阶段的近似几何（渲染中 100×20、否则 0×0，视口 360×640）。
   - **几何**：`getBoundingClientRect` / `getClientRects`（`DOMRect`，含视觉变换后的包围盒；`offset*` / `client*` / `scroll*` 与已解析的 `width` / `height` 取变换前的布局盒，`ElementLayout::layout_box`，同 Blink：变换不影响布局）、`offsetParent` / `offset*`（布局位置，不扣途经滚动容器与 offsetParent 自身的滚动偏移，同 Blink `AdjustedPositionRelativeTo`；整数取整：`round(位置+尺寸) − round(位置)`）、`client*`（行内盒为 0，根元素返回视口）、`scroll*`、`scrollTop` / `scrollLeft`（见下条）、`scrollTo` / `scrollBy` / `scrollIntoView`、`innerWidth` / `innerHeight` / `devicePixelRatio`（宿主给出的渲染设备像素比 `ScriptConfig::device_pixel_ratio`，对照里取矩阵的 dpr）/ `screen`、`matchMedia`（`MediaQueryList.matches` 交给布局提供者的 `LayoutProvider::match_media`：`fl_engine` 用样式级联同一份 `style::media` 与同一个 `MediaEnv` 求值，垫片里不再另有一份求值；`LayoutProvider::media_text` 返回 CSSOM 规范化查询，`change` 事件复用该值。实际匹配读取独立保存的原始输入，覆盖对象属性或舍入显示值不改变触发条件。无布局提供者时保留字符串且一律不命中，未自定义序列化的旧提供者沿用原字符串）。
   - **逐行片段**：`getClientRects` 对折行的行内盒按行盒片段各给一个矩形（引擎 `ScriptGeometry::fragments`，与绘制行内背景用的是同一组片段；跨列的块每列一个），`getBoundingClientRect` 是它们的并集。
   - **滚动偏移**：`scrollTop` / `scrollLeft` 写入时按可滚动范围夹取，存进 `ScriptDom` 的节点状态（`node_state.rs`，不在属性里）。序列化排版快照时，滚动容器带保留属性 `data-fl-scroll-offset-<后缀>="x y"`（脚本可见的 `innerHTML` / `outerHTML` 不带）。保留属性与动画标记的实际名字都带进程级随机后缀（`fl_script::reserved_name`），只出现在交给引擎的快照字符串里：页面脚本读不到它，页面自写的同名属性不进快照，引擎也只认带后缀的名字，所以页面与无脚本的静态页都伪造不了滚动位置与动画状态。引擎侧的接入点是 `crates/fl_engine/src/scroll_offset.rs`：`layout_scene` 在 `position_descendants` 之后、视觉变换之前调用 `apply_scroll_offsets`。它先按 Blink `ClampScrollOffsetAfterLayout` 再夹取一次，再把包含块链经过该容器的后代（盒、行内片段、文本、显示项）平移 `(−x, −y)`，`fixed` 与包含块在容器外的绝对定位后代不动。之后沿用已有的 overflow 裁剪。所以同步布局读到的几何与最终画面一致，读取 `scrollTop` 取引擎夹取后的值。元素被移除或移动时偏移归零（同 Blink 重建布局盒）。
   - **滚动原点**（Blink `ScrollOrigin`）：偏移是 CSSOM 的滚动位置，取值区间由引擎按书写模式给出（`ScriptGeometry::scroll_ranges` → `ElementLayout::scroll_range`）。横排 RTL 与 `vertical-rl` 的块流 / 行内起点在右侧，`scrollLeft` 取 `[−溢出, 0]`；竖排且 `direction: rtl` 时行内方向自下而上，`scrollTop` 取 `[−溢出, 0]`；其余取 `[0, 溢出]`。排版本来就把这类容器的溢出放在起始边之外，所以平移量一律是 `(−x, −y)`。可滚动溢出在「末端」（与原点相对的一侧）补容器内边距，流内直接子盒在末端带外边距；`scrollWidth` / `scrollHeight` = 滚动视口 + 区间跨度，与夹取同一口径。根元素与（根元素 `overflow: visible` 时的）`<body>` 把 `overflow` 传给视口，自身不是滚动容器。
   - **视口滚动**：`window.scrollTo` / `scroll` / `scrollBy`、`scrollX` / `scrollY` / `pageXOffset` / `pageYOffset`，以及 `document.scrollingElement`（标准模式为根元素；`compatMode` 为 `BackCompat` 时为不可滚动的 `<body>`）的 `scrollTop` / `scrollLeft` / `scrollWidth` / `scrollHeight` 共用一份视口滚动位置。它存在 `ScriptDom` 里（以文档节点为键），序列化时写在根元素的保留属性 `data-fl-viewport-scroll-<后缀>="x y"` 上；引擎（`scroll_offset.rs`）先于元素容器处理视口：范围是根元素（带末端外边距）及其非 `fixed` 后代超出视口的部分，原点取排版用的视口书写模式与 `<body>` 的方向，然后把除 `fixed` 子树外的全部内容（含根元素自身的盒）平移。所以 `getBoundingClientRect` 是视口坐标、`offsetTop` 等加回视口滚动后是文档坐标，画面是滚动后的视口。`ScrollToOptions` 缺省的轴保持原值，非有限值按 0；单个非对象参数抛 `TypeError`（同 Chromium 的重载解析）。
   - **`scroll` 事件**（HTML「更新渲染」的 run the scroll steps）：滚动位置真正改变时把目标记进待派发列表（同一目标只记一次），下一帧在 `requestAnimationFrame` 回调之前派发：元素上的 `scroll` 不冒泡，视口滚动派发在 `Document` 上并冒泡到 window。虚拟时钟里「下一帧」是最早到期的 rAF 回调（`dom_shim.js` 的 `invokeTimer` 在触发 rAF 回调前调用 `runScrollSteps`）；没有待触发的 rAF 时由 16 ms 后的一次帧任务派发。派发前先取出整张列表，监听器里再滚动的事件留到再下一帧。有布局的会话按目标和事件类型分别合并 `scroll`、`scrollend`。未发生位移时不派发。仅因重排夹取旧偏移时未派发事件。
   - **滚动到目标**按 [CSSOM View](https://drafts.csswg.org/cssom-view/#dom-element-scrollintoview) 和 [CSS Scroll Snap](https://drafts.csswg.org/css-scroll-snap/#scroll-margin) 使用最新布局，支持布尔参数、`block`、`inline`、`container` 及 `behavior`。各滚动口独立解析滚动内边距、外边距、边框和滚动条。兼容旧 WebView 脚本时，以目标书写方向解析对齐参数，按 CSS 像素写入位置。规范草案按各滚动口方向计算，静态阅读锚点采用后者并保留子像素精度。此差异不影响字形度量或断行。运行 `FL_CHROME=… cargo test --release -p fl_host --test scroll_into_view -- --include-ignored`，可在横排、两种竖排、两种行内方向和两个像素密度下复核 420 组位置与客户矩形。
   - **时序**遵循 [CSSOM View 的滚动步骤](https://drafts.csswg.org/cssom-view/#perform-a-scroll)。有布局时，`scrollTo`、`scrollBy`、`scroll` 和 `scrollIntoView` 返回含 `interrupted` 的完成结果。显式 `instant` 优先于样式，`auto` 与属性赋值尊重各层的 `scroll-behavior`。平滑滚动使用会话虚拟时钟，在 240 ms 内以平滑曲线过渡，末帧写入准确终点。滚动口销毁或同一滚动口开始新操作时，旧动画停止。多层定位须等待每一层完成。没有布局提供者的纯脚本会话沿用原有近似几何，不加载动画入口。
   - **样式**：活的只读 `getComputedStyle`。引擎已解析的长属性覆盖简化级联（写入抛 `NoModificationAllowedError`），来源见下条。简写（`margin` / `padding` / `inset` / `border*` / `border-radius` / `overflow` / `gap` / `flex` / `flex-flow` / `font` / `list-style` / `text-decoration` / `background` / `background-position` / `outline`）不单独保存，按 Blink `ComputedStyleUtils` 的规则由长属性现拼（`shorthand.rs`）：四边值按 `CSSQuadValue` 折叠，四边不同的 `border` 为空串，`font` 省略初始值，行高用 ` / ` 连接；`background` 每层是「[颜色] 图像 平铺 附着 x y / 尺寸 origin clip」，颜色只在最后一层（排在最前），层数由 `background-image` 决定、其余列表循环取值，位置关键字计算成百分比；`outline` 是「颜色 样式 宽度」，宽度不随样式 `none` 归零（CfT 158 实测：初始读回 `3px`）；渐变色标按计算值写成 `rgb()` / `rgba()`。简化级联按层叠顺序把声明里的简写展开成长属性。
   - **计算样式来源**：引擎真实级联（继承、`var()` 代入、`!important`、层叠层、UA 样式表、`font` 简写展开，`script_layout.rs` 的 `resolved_style`）给出：`display`、`position`、`float`、`clear`、`box-sizing`、`color`、`background-color`、`font-family` / `font-size` / `font-weight` / `font-style`、`line-height`、`text-align`、`text-indent`、`text-transform`、`white-space`、`word-break`、`overflow-wrap`（旧式 `word-break: break-word` 时除外）、`line-break`、`hyphens`、`direction`、`writing-mode`、`opacity`、`transform`（已解析值按 Blink `ResolvedTransform`：有盒时以参照盒解析百分比，写成 `matrix()` / `matrix3d()`，不含 `transform-origin` 与独立的 `translate` / `rotate` / `scale`；无盒为 `none`）、`overflow-x` / `overflow-y`、四边 `padding` / `margin`（非 `auto`）/ `border-*-width` / `border-*-style` / `border-*-color` / inset、四角 `border-*-radius`、`flex-*`、`order`、非零的 `row-gap` / `column-gap`、`list-style-type` / `list-style-position`、`z-index`、`width` / `height`（有盒时取使用值）、`min-*` / `max-*` 尺寸与自定义属性。`border-*-style` 与 `font-style` 的关键字由引擎与绘制用的派生量（是否可见 / inset 明暗、合成倾斜）同时写入（`fl_engine` 的 `style_keywords.rs`）。仍依赖简化级联（不继承、不代入 `var()`、不认层叠层）的：`visibility`、`background-*`（颜色除外）、`outline-*`、`text-decoration-*`、`list-style-image`、`font-variant-*` / `font-stretch`、`letter-spacing` / `word-spacing`、`justify-content` / `align-items` / `align-self`（引擎的初始值与显式 `flex-start` / `stretch` 不可区分）、`vertical-align`、`cursor` 与其余引擎不解析的属性；`margin: auto` 的边、值为 0 的间距同样回退。`length` / `item` 只枚举长属性。行内 `style` 为 `CSSStyleDeclaration`（`cssText`、`setProperty` 优先级、`length` / `item`、厂商前缀与 `cssFloat`，按 Chromium 序列化成 `name: value;`）；`classList` 为有序集合（`SyntaxError` / `InvalidCharacterError` 校验、`replace`、`value`、迭代）；`dataset` 按 HTML 规范的名字转换（`data-float` 不再被当成 `cssFloat`）。
   - **事件**：window 监听器参与元素事件的捕获 / 冒泡（修正：此前路径上压入的是 `global` 而监听器登记在内部对象上）；`passive`、`signal`（`AbortController` / `AbortSignal.timeout` 走虚拟时钟）、派发中移除的监听器不再被调用；`composedPath`、`cancelBubble`、`returnValue`、`initEvent`、`document.createEvent`；`UIEvent` / `MouseEvent` / `PointerEvent` / `KeyboardEvent` / `FocusEvent` / `InputEvent` 等子类；`on*` 内容属性与 IDL 处理器（`return false` 取消，`<body onload>` 反射到 window）；`click()` 合成 `PointerEvent` 并执行激活行为（复选框 / 单选组切换并派发 `input` / `change`、取消时还原，`<summary>` 切换 `<details>`，`<label>` 转发给控件，禁用控件不派发）。
   - **其余**：内存版 `localStorage` / `sessionStorage`（5 MiB 配额、按插入顺序）、`MutationObserver`（childList / attributes / characterData / subtree / oldValue / attributeFilter，微任务投递）、`DOMParser`（`text/html`，XML 类型同样按 HTML 解析）、`XMLSerializer`、`template.content`（独立的 `DocumentFragment`：解析器直接把模板标记放进它，选择器查不到、不连入文档、不参与布局；`innerHTML` / `outerHTML` 序列化模板内容，写模板的 `innerHTML` 以 template 为上下文写进内容，`MutationObserver` 记录的 `target` 是模板内容片段而不是模板（观察模板本身收不到），深克隆复制内容）、`insertAdjacent*`、`append` / `prepend` / `before` / `after` / `replaceWith` / `replaceChildren`、属性反射、表单控件 `value` / `checked` / `selectedIndex`、`TextEncoder` / `TextDecoder`（UTF-8 / UTF-16）、`atob` / `btoa`、`Intl` 子集（`NumberFormat`、`DateTimeFormat`（UTC 与固定偏移时区）、`Collator`、`PluralRules`、`RelativeTimeFormat`、`ListFormat`，以及 `toLocaleString` / `localeCompare`），全部纯 JS、与宿主区域设置无关。

### 第二阶段（与排版引擎联调）

1. 已覆盖同步布局、逐行片段、横竖排滚动、视口滚动、嵌套定位和平滑滚动。文档模式由 DOCTYPE 保留，几何在怪异模式下的分支仍需按具体属性核对。
2. ~~扩展 `getComputedStyle`~~（边框样式关键字、`font-style` 已进引擎；`background` / `outline` 简写已序列化）；剩余见上面「计算样式来源」里仍依赖简化级联的属性。
3. 补齐 `<select>` 的用户选择步骤与文本输入的编辑语义。

## 4. 安全边界（与实现一一对应）

- **严格无网络**：全局环境不暴露 `fetch`、`XMLHttpRequest`、`WebSocket`、`EventSource`、`importScripts`；不启用 `rquickjs` 的模块加载器。
- **本地脚本路径**：`<script src>` 先做纯字符串校验，**在访问文件系统之前**拒绝任何协议（`http:`、`file:`、`data:` 等）、`//` 与 `\\` 开头（UNC / 网络路径）、盘符与带 `:` 的路径（含 NTFS 备用流）、绝对路径、Windows 设备名（`CON`、`NUL`、`COM1` 等）、以 `.` 或空格结尾的段，以及越出根目录的 `..`；通过后才访问文件系统，并且**先打开、再校验打开的句柄**（issue #70 TOCTOU：原先先 `canonicalize` 校验路径、再按路径读文件，两步之间把目录换成符号链接就能读到根目录外的文件）。根目录以下任何一段是符号链接 / 重解析点（Windows 目录联接等）一律拒绝，即使指回根目录之内，两个平台对同一份词典加载同一组脚本。Windows 从根目录起逐段以「不跟随重解析点、不共享删除权限」打开并持有句柄，整条路径在打开文件时不能被改名或替换；Unix 逐段拒绝符号链接后打开文件，再比对句柄与「此刻根目录内该路径」上文件的设备号 + inode，不一致即拒绝。文件类型与大小都从同一个句柄读取。查询串 / 片段会被去掉；文件大小受 `max_script_bytes` 限制（读取时再按上限截断）。
- **原生桥私有**：`dom_shim.js` 求值得到一个初始化函数，Rust 以 `(globalThis, 原生桥, 选项)` 调用一次；原生桥是普通对象，只存在于垫片闭包内，脚本取不到（不存在 `__fl_dom` / `__fl_internal` 全局）。垫片只接受自己创建的节点包装：包装对象在创建时登记进垫片私有的 `WeakMap`，识别时只查这张表（不读脚本可伪造的 `_id`），无论作参数还是作原型方法 / 访问器的 `this`（`Node.prototype.appendChild.call({ _id: 1 }, …)`、Proxy 包一层），非包装对象一律抛 `TypeError`；`classList` 所属元素同样存在私有表里。
- **节点句柄带代际**：交给垫片的节点标识是句柄 `代际 << 32 | 槽位`（不超过 2^53，JS 数值精确表示）。槽位被回收时代际加一，原生桥对每个句柄参数校验「槽位未越界、未回收、代际一致」，过期或伪造的句柄抛 `DOMException`（`InvalidStateError`），即使槽位已被新节点复用也不会指向新节点；代际用完的槽位退役不再复用。因此不会出现「一个槽位两个身份」、子节点表与父指针不一致或字节记账失配（成环检测沿父链进行，前提正是父子关系一致）。
- **垫片不受内建改写影响**：词典脚本可以改写全局绑定与内建方法（`JSON.parse`、`Array.prototype.map`、`Map.prototype.get`、`Array.prototype[Symbol.iterator]`、`Function.prototype.call`、`Reflect.apply`、`Object.prototype` 上的访问器等）。垫片在任何词典脚本运行前一次性捕获所用的构造函数与方法，运行时只经捕获的引用调用（方法以 `Function.prototype.call` 的绑定函数形式调用，不再查找属性）；内部数组 / `Map` 不用 `for…of`、展开与数组解构（迭代器协议可改写），内部列表、属性描述符、Proxy handler 与内部记录对象都不带原型，原生桥对象的原型也置空。脚本因此截获不到垫片的内部数据与闭包（例如 `wrapNode` 回调），也无法让垫片包装原生桥没有返回过的句柄；事件路径沿 Rust 侧的真实父链构建，不调用脚本可改写的 `parentNode`。
- **宿主入口不可篡改**：生命周期事件、点击、定时器的入口是垫片返回给 Rust 的函数引用（Rust 以 `Persistent<Function>` 持有），不挂在任何全局对象上，并只使用初始化时捕获的原始 `dispatchEvent`。`ScriptSession::click` 的选择器匹配在 Rust 侧完成，脚本改写原型不影响「是否命中」的结果。
- **调用栈不泄漏垫片函数**：QuickJS-ng 支持 V8 风格的 `Error.prepareStackTrace`，其 `CallSite.getFunction()` 能拿到帧上的函数本身（包括 `fireLoad`、`invokeTimer`、`invokeTargetListeners`、`dispatchEvent` 等垫片内部函数）。这个访问器是设置 CallSite 回调的唯一途径，垫片在任何词典脚本运行前删除它；之后脚本赋值 `Error.prepareStackTrace` 只是普通属性，引擎不再调用。`Error.captureStackTrace` 保留（只产生字符串 `stack`）；`Function.prototype.caller` / `arguments` 在 QuickJS 中对所有函数抛 `TypeError`。
- **宿主协议只来自用户点击**：`entry://` / `sound://`（协议名大小写不敏感，去首尾空白与内部制表 / 换行）只在 `ScriptSession::click` 驱动的点击派发期间、事件未被 `preventDefault()` 时记录为 `HostAction`；每次点击最多 1 个，总量受 `max_host_actions` 限制。脚本加载期的 `location.href = 'entry://…'`、脚本自己调用的 `el.click()` 都被忽略。
- **执行时间（QuickJS 原生中断）**：每个主框架 `ScriptSession` 拥有一个专属工作线程（同页 iframe 子框架的 realm 共用它，见 §6）（栈 `worker_stack_size`，默认 16 MiB），QuickJS `Runtime` / `Context` 与 DOM 都在其中。`JS_SetInterruptHandler` 注册的回调由引擎在函数调用、循环回跳、Promise 任务与正则回溯中每 1000 个轮询点调用一次（上游 1 万，内置补丁 P8 降到 1000，见下），回调：
  - 检查本次宿主调用的墙钟截止（`call_time_limit`，默认 2 s）；
  - 扣减会话执行步预算 `instruction_budget`（默认 2 亿步，按 1000 步粒度；同步 / 异步、回调内外都计数，会话生命周期内的硬上限）；
  - 检查宿主取消标志。
  任一触发即返回 `true`，引擎抛出**不可被 `catch` 的**中断异常并正常展开，工作线程报告致命错误，会话作废。原生桥调用前也检查墙钟 / 取消。
- 主框架内建脚本安装后，页面从全新的轮询区间开始计费，首次轮询立即检查。不同宿主配置的安装余量不会转入页面。脚本调用之间连续计数，子框架安装与执行仍共用页面预算（内置 QuickJS 补丁 P17）。
- **BigInt（内置 QuickJS 补丁，`third_party/rquickjs-sys/PATCHES.md`）**：QuickJS 的 BigInt 全是教科书算法，乘、除 / 取模、幂、非 2 的幂进制 `toString`、十进制字符串转 BigInt 都是 O(n²)，而轮询点只按「次」计数，上游每轮只做一次大运算的循环要 1 万轮（上游间隔）才询问一次中断（原 1M 位上限下单次 0.1～0.6 s，宿主丢弃后线程空转数十分钟）。仓库内置了打过补丁的 `rquickjs-sys 0.11.0`（根 `Cargo.toml` 的 `[patch.crates-io]`）：
  - **按代价扣中断计数**：每 64 次 limb（32 位字）运算折算 1 个轮询点，从同一个计数器扣减，扣到 0 时照常调用中断回调；乘法按行分块、除法按商位、`toString` / 字符串解析按每步、线性运算按结果长度计费，大运算内部每约 4096 次 limb 运算结算一次。两次回调之间的 BigInt 工作量因此不超过约 6.4 万次 limb 运算（P8 间隔 1000）加一个块，与操作数大小无关；「一次回调 = 间隔个执行步」的口径不变，BigInt 计算同样消耗执行步预算（1 步 ≈ 64 次 limb 运算）。比较运算（`<`、`==` 等）里字符串转 BigInt 的异常不再被当作「非法字符串」吞掉，中断异常照常传播。
  - **上限 64K 位**：`JS_BIGINT_MAX_SIZE` 由 1M 位降为 64K 位，超出时抛可捕获的 `RangeError`（QuickJS 原有错误）。该上限下最慢的单次运算是 65000 位数的十进制 `toString`，实测 9.7 ms；乘法（32767 位 × 32767 位）0.73 ms、除法（65000 位 ÷ 32500 位）0.75 ms、十进制解析（19400 位数字）1.6 ms（Windows x64 MSVC release）。
  - **实测上界**：`for(;;) y = x*x`（32000 位）、`for(;;) x.toString()`（65000 位）、`for(;;) s < 1n`（19000 位数字串）三种循环在 2 s 墙钟到期后 0.4～1.6 ms 内由引擎内中断返回，工作线程随即退出（修复前：宿主 2.2 s 丢弃线程，丢弃后 5 s 仍满载一个核；`2n ** 520000n` 现在直接抛 `RangeError`）。理论上界按最慢的除法步（约 4.5 ns / limb）约 3 ms。回归测试：`bigint_heavy_loops_are_interrupted_in_engine_and_worker_exits`（11 种 BigInt 循环在 500 ms 墙钟内由引擎内中断、drop 后 1 s 内线程退出）、`bigint_over_64k_bits_throws_range_error`、`small_bigint_arithmetic_unchanged`。
- **与输入长度成正比的原生操作（PATCHES.md P5）**：数字串解析（`+s`、`parseFloat`、字符串转 BigInt）、字符串拼接 / 比较 / 相等 / 转 C 字符串、新属性键的哈希、正则编译、类型化数组复制构造、取属性名（`Object.keys` / `Reflect.ownKeys` / `for…in`）、BigInt 2 的幂进制 `toString` 原先各只算一个轮询点，单次几毫秒到上百毫秒的操作要 1 万次才询问一次中断（实测最坏 20～33 分钟）。补丁按处理的字节 / 字符 / 元素数从同一个计数器扣减（64 字节的复制 / 比较工作 = 1 个轮询点，解析、哈希、正则编译按权重加倍）。这些函数大多不能失败，所以只扣计数、不在原地抛中断，下一个普通轮询点立即询问；可失败且循环里没有轮询点的逐元素复制按块即时询问。词法分析的每个词法单元也成为轮询点，`eval` / `Function` / `<script>` 编译巨大源码时同样受墙钟约束。两次询问之间的间隔不超过「一次这样的操作」加一个中断间隔（P8 起 1000 个，原 1 万个）的普通轮询点；默认 64 MiB 堆下最慢的单次操作是约 3000 万位数字串的 `+s`（约 130～170 ms）。release 实测（墙钟 1.5 s 的 `for (;;)` 循环，每项 3 次取最大）：全部由引擎内中断返回，超时量最大 `+s` 167 ms、`BigInt(s)` 87 ms、`s < 1n` 74 ms、`new Uint8Array(…)` 60 ms、`parseFloat` 49 ms、`Reflect.ownKeys` 48 ms、`new RegExp` 21 ms、`eval` 18 ms、`o[s + 'z']` 11 ms，其余 ≤ 6 ms；修复前除模板字符串与已有属性键外全部要宿主丢弃线程（复审端到端：`BigInt(3000 万位)` 循环丢弃 180 s 后线程仍在跑，现在 2.006 s 引擎内中断、5 ms 内退出）。微基准开销在 ±5.5% 噪声内。回归测试 `linear_native_operations_are_interrupted_in_engine`（16 种操作）。
- **没有轮询点的原生循环（PATCHES.md P6）**：URI 编解码（`encodeURI*` / `decodeURI*`）、`escape` / `unescape`、`RegExp.escape`、`re.source` 的转义、用空串替换全局正则（`replace` / `replaceAll` 的 `JS_RegExpDelete` 快路径：`lre_exec` 每个匹配都把自己的中断计数复位）、`String.raw`、展开快数组（`[...a]`、`f(...a)`）、`TypedArray#set(类数组)` 在 C 循环里逐字符 / 逐元素工作，整个调用只算一个轮询点（复审实测最坏 12～88 分钟才询问一次，`replace` / `String.raw` / `t.set` 单次就超过 1 s）。这些函数都能失败（或补上了与原有清理一致的失败出口），所以在循环里每 4096 次迭代即时结算一次，被中断时走原有失败出口：单次调用再长，中断延迟也只有一块的工作量。`String.raw` 另修了上游缺陷：拼接失败（堆耗尽）时忽略返回值继续循环，`raw.length` 为 2^40 时永不返回，现在抛可捕获的 `out of memory`。`Symbol(长描述)`（绕过 P5 的原子复制）、`JS_NewStringLen`（`Function#toString` 等）改为延后计费（`apply` 等的参数个数计费后移到 P7 的调用入口）。release 实测（64 MiB 堆，墙钟 1.5 s 的 `for (;;)` 循环，每项 3 次取最大）：全部由引擎内中断返回，超时量最大 `[...a]` 5.5 ms、`String.raw` 2.5 ms，其余 ≤ 2.2 ms，drop 后线程 5 ms 内退出；修复前复审端到端 18 项中 17 项要宿主丢弃线程，13 项 drop 后 8 s 仍在空转。回归测试 `string_transcoding_loops_are_interrupted_in_engine`、`regexp_global_delete_is_interrupted_in_engine`、`element_loops_are_interrupted_in_engine`、`string_copies_are_interrupted_in_engine`、`string_raw_out_of_memory_throws`。
- **正则步数、直线代码、复制方法与排序（PATCHES.md P7）**：`lre_exec` 每次调用都把自己的中断计数复位，每个匹配回溯不到 1 万步就永不询问，一次全局 `replace` / `match` 里上万次匹配合起来是秒级；补丁让 `lre_exec` 返回前把未询问过的步数报给同一个计数器（1 步 = 1 个轮询点），一次覆盖 `exec` / `test` / `match` / `replace` / `split`。直线代码（巨大的函数体、对象 / 数组字面量、字面量多参数调用）没有回跳：字节码长度 ≥ 4096 字节的函数在入口按长度计费，参数个数 ≥ 64 的调用按参数个数计费（普通函数与调用只多一次比较）。`toReversed` / `with` / `toSpliced`、取属性名（含快数组元素）延后计费；`Object.getOwnPropertyDescriptors`、`JSON.stringify`、类型化数组无比较器排序（8 / 16 位改为可分块的计数排序，其余类型的快排在区间之间回调计费、被中断即停止）按块即时询问。`[...a]` 被中断时不再调用用户的 `return()`。release 实测（64 MiB 堆，墙钟 1.5 s，每项 3 次）：全部由引擎内中断返回，超时量最大 `getOwnPropertyDescriptors(3e5)` 42 ms、`toSpliced(2^20)` 17 ms，其余 ≤ 8 ms（正则全局替换 / 匹配 ≤ 3.3 ms），drop 后线程 ≤ 41 ms 退出；复审端到端 44 项修复后无一需要宿主丢弃线程（修复前 11 项）。回归测试 `regexp_steps_are_charged_across_matches`、`array_copy_methods_are_interrupted_in_engine`、`straight_line_code_is_interrupted_in_engine`、`typed_array_sort_and_json_are_interrupted_in_engine`、`p7_charged_paths_results_unchanged`。
- **中断间隔与第三轮补漏（PATCHES.md P8）**：上游每 1 万个轮询点才调用一次中断回调，所有「每个轮询点做 O(n) 工作而没有单独计费」的路径都被放大 1 万倍。fl_script 的回调只做几次 `Cell` 读写和一次读时钟，所以 P8 把 `JS_INTERRUPT_COUNTER_INIT` 与 libregexp 的间隔一起降到 1000（`STEPS_PER_INTERRUPT_POLL` 同步），残留路径的最坏间隔整体缩小 10 倍；普通代码（调用、`fib`、空循环、DOM 建节点 / 选择器、`map` / `filter`、正则、生成器）的开销在噪声内（−5%～+4.6%）。间隔 100 时普通代码同样在噪声内，但正则回溯每 100 步回调一次会明显变慢，而两边间隔必须一致才能让执行步对正则与普通代码口径相同，所以取 1000。间隔是按类缓解，单次就很长的操作仍要按路径计费，P8 同时补上：原生构造器（`Reflect.construct(Array, a)`、`new Boolean(...a)`）在构造入口按参数个数计费；被执行的回跳偏移 ≥ 4096 字节时按偏移计费（巨大循环体），生成器 / async 函数每次恢复按字节码长度计费；一次属性查找 / `in` / `instanceof` / 设置原型的环检查超过 32 层原型后每层计 1 个轮询点；正则编译按字符类处理的区间端点数即时计费、可中断（字符类逐个并区间是平方级，`\p{L}` 加 `iu` 的大小写折叠单个字符类就要几十微秒）；错误栈每个栈帧扫描行号表按表长计费。P7 的 8 / 16 位计数排序改为只用于足够长的数组、写回阶段按写出的元素数计费（原先按非空桶计费，大量小数组排序 38～170 ms 就耗尽预算），快排结束时余数也计费。release 实测（64 MiB 堆，墙钟 1.5 s，每项 3 次）：全部由引擎内中断返回，超时量最大是 64 层大函数里循环抛错 45 ms，1e5 层原型链 ≤ 9 ms，其余 ≤ 5.5 ms；复审端到端 39 项全部由墙钟在引擎内中断（修复前 16 项宿主丢弃），排序循环不再先耗尽预算。回归测试 `many_small_typed_array_sorts_do_not_exhaust_budget`、`native_constructor_arguments_are_interrupted_in_engine`、`long_loop_bodies_and_generators_are_interrupted_in_engine`、`deep_prototype_chains_are_interrupted_in_engine`、`regexp_compilation_is_interrupted_in_engine`、`error_stack_construction_is_interrupted_in_engine`、`p8_charged_paths_results_unchanged`；排序、调用计费（含 P7 的 `typed_array_sort_and_json_…`、`straight_line_code_…`）、构造器、长循环与原型链这几类断言「墙钟先到」，防止计费过量被预算耗尽掩盖。
- **`JSON.parse`（PATCHES.md P15，issue #70）**：JSON 用另一套词法分析器，P5 的「词法单元即轮询点」没有覆盖它，整次解析只在调用入口算一个轮询点，`for (;;) JSON.parse(大输入)` 的中断延迟是一整次解析（64 MiB 堆下可以喂进几千万个词法单元）。P15 让每个 JSON 词法单元成为轮询点，长字符串字面量（按 `JS_CHARGE_W_CHAR`）与词法单元之间的空白（按字节）每 4096 字节即时计费，数字按 `js_atof` 的权重延后计费。中断延迟由此不超过一个词法单元加一个计费块。回归测试 `json_parse_is_interrupted_in_engine`（不执行墙钟、只给 20 万步预算，一次 `JSON.parse` 内部就耗尽预算——补丁前预算只在调用入口扣一次，三种输入都会解析完）、`p15_json_parse_results_unchanged`。
- 主框架安装只复用内置 DOM 和动画源码的编译结果（[P18](../third_party/rquickjs-sys/PATCHES.md)）。编译器在堆上限 16 MiB 的独立运行时里生成进程内程序。固定表只按内置源码的全部字节匹配，最多 14 份，源码和程序各限 384 KiB。Rust 按模块组合缓存内置源码。页面、文档句柄、卡片命令名、设备参数和 JS 运行时都不进入表。每次安装在当前窗口堆上还原函数，仍消耗独立安装额度并逐次检查取消。子框架安装继续由页面付费。二进制程序没有输入接口，页面脚本一律按源码编译。
- **垫片不保留源码（PATCHES.md P16）**：垫片以保留文件名 `<host-native>` 编译（`runtime.rs` 的 `SHIM_FILENAME`），QuickJS 对其中全部函数不保留源码与行号表。页面经 `WeakRef` / `FinalizationRegistry` 观察到的 GC 时机与内存上限的触顶点因此与垫片的注释、空白、排版无关（此前改一行注释就会移动 `p14_*` 的观察值）；垫片函数的 `toString()` 给 `[native code]`、调用栈里显示为 `at 名 (native)`，不再把垫片源码与行号交给页面。回归测试 `gc_schedule_does_not_depend_on_shim_source_text`（向垫片注入大段注释与空白，断言观察值逐字不变）。
- **Promise 任务出错（PATCHES.md P4）**：rquickjs-core 0.11 把 `JS_ExecutePendingJob` 出错时借出的上下文当作自有引用释放，每个失败的任务（Promise 回调被中断、`queueMicrotask` 回调抛错）都多释放一次上下文，进程以 `Assertion failed: p->ref_count > 0` 中止。补丁让 QuickJS 在出错时返回一份自有引用（0.14 起 rquickjs 自己修了，升级时须删除本补丁）。回归测试 `interrupted_promise_job_does_not_corrupt_context`、`throwing_promise_jobs_are_reported_and_session_survives`。
- **不经过轮询点的长操作**（审查实测：修复前宿主丢弃后线程仍空转）：
  - *Rust 侧*：选择器匹配、HTML 解析（初始文档与 `innerHTML`，含解析期的深度追踪）、样式级联、子树遍历（`getElementsBy*`、`querySelector*`、`textContent`、脚本收集）、序列化（`innerHTML` / `outerHTML` 读取）、深克隆与片段导入、回收前的可达性检查都经 `crate::interrupt` 每 1024 步询问一次同一个墙钟 / 取消检查，超时即中止，原生桥返回后会话作废。选择器匹配按 (选择器部分, 节点, 位置) 记忆失败结果，后代 / 兄弟组合子不再指数回溯（200 层链上 `q div×25 p` 由约 3.5 s CPU 降到毫秒级）；`innerHTML` 按 1 KiB 分块喂给 html5ever，节点数、嵌套深度、文本 / 属性字节在解析途中超限即停（不先建出整棵树）。
  - *QuickJS C 内建*：逐个核对 QuickJS-ng 0.11 源码，按 `length` 做纯 C 循环、空洞不触发任何调用的数组方法（`indexOf` / `lastIndexOf` / `includes` / `join` / `toLocaleString` / `reverse` / `copyWithin` / `fill` / `shift` / `unshift` / `slice` / `splice` / `sort` / `toSorted` / `every` / `some` / `forEach` / `map` / `filter` / `reduce` / `reduceRight` / `concat` / `flat` / `flatMap`），以及朴素 O(n·m) 子串搜索的 `String.prototype.indexOf` / `lastIndexOf` / `includes` / `split` / `replace` / `replaceAll`，由垫片包装：长度不超过 2^20 的真数组直接用 C 实现；否则经转发 Proxy 调用同一 C 实现（每次元素访问进一次 JS trap，C 循环随之逐元素经过轮询点）；`concat` 参数与 `flat` / `flatMap` 的嵌套子数组改用规范算法的 JS 实现；估算代价超预算的无比较器排序改用等价 JS 比较器；字符串搜索的最坏代价超过 2^24 时改用 KMP（线性、可中断）。其余单次耗时与数据量成正比、数据量受 JS 堆约束的内建（类型化数组方法、字符串转换、`JSON`、`Array.from` 等）调用前过一次检查点。`find*` 每个下标都调用回调、`Atomics.wait` 抛 `TypeError`，无需处理。
- **宿主侧兜底**：宿主按 `call_time_limit + 200 ms` 限时等待应答，超时即置取消标志并丢弃工作线程，会话作废，宿主立即拿回控制权；被丢弃的线程在下一个检查点因取消标志退出（`ScriptSession::worker_monitor()` 可观察）。同时存在的被丢弃线程最多 `MAX_ABANDONED_WORKERS`（4）个，达到时 `ScriptSession::new` 拒绝新建会话并报错（`abandoned_worker_count()` 可查），失控脚本无法在后台无限堆积 CPU 与内存。名额在丢弃线程的那一刻原子预占（计数未满才加一），并发新建、并发超时都不会越过上限；名额已满时宿主先等该线程按取消标志自行退出（至多 1 s，正常情况下毫秒级），退出了就不占名额，仍未退出才超额计入（此后一直拒绝新建，直到计数回落）。不在 `new` 里预占：那样会把同时初始化的会话数也限制为 4。
- **降级策略（issue #70）**：被丢弃的线程只可能来自「单次很长、中途不询问」的原生路径；P1、P5～P8、P15 把已知的这类路径逐条改成可中断，剩下的单次操作都受堆上限约束（见「已知限制」），被丢弃的线程会在下一个检查点因取消标志自行退出，名额随之归还。宿主按下面的约定降级，而不是让「无法新建会话」变成渲染失败：
  - `ScriptSession::try_new` 返回 `SessionError`：`Saturated { abandoned }` 表示本进程被丢弃线程已达上限（进程级、暂时的状态），`Failed(..)` 是其余的会话级失败；`ScriptSession::new` 保持返回 `String`（文本相同）。`scripts_available()` 可在排版前预先查询。
  - 两种失败宿主都**按无脚本渲染**：直接排版原始 HTML（等同浏览器禁用 JavaScript，词典内容照常显示，只是脚本驱动的折叠 / 动画不生效），并把这次渲染标记为降级；`Saturated` 时不需要重启进程，名额归还后新建会话自动恢复。会话运行中途作废（墙钟 / 预算 / 取消）时同理，用作废前最后一次成功取得的 DOM 或原始 HTML 渲染。
  - 仓库内的对照路径（`fl_engine` 的 `--scripts` / `--step`，只用于离线词典对照）不降级：会话失败即报错，避免对照结果在不同机器上悄悄变成无脚本版本。
- **确定性模式（issue #70）**：墙钟是唯一与机器快慢有关的约束，同一脚本在慢机器 / 高负载下可能超时作废、在快机器上跑完。`ScriptConfig::enforce_call_time_limit = false` 关闭墙钟：宿主不限时等待、不丢弃线程，会话只受执行步预算与宿主取消约束，结果只取决于输入。为此 Rust 侧的长操作也计入同一预算（HTML 解析每字节 1 步，选择器匹配、树遍历、序列化、克隆等每次迭代 1 步，按 1024 步粒度结算），关闭墙钟的会话不会无界运行。`ScriptSession::steps_used()` 返回会话已消耗的执行步。`fl_script` 测配额、结果或工作量的测试都用这个模式（原先靠放宽墙钟避免 debug / 高负载下误报），「解析途中截停」「选择器匹配是多项式」改用执行步断言而不是耗时断言；只有测墙钟本身的用例仍用墙钟。
- **资源上限**：JS 堆 `memory_limit`（默认 64 MiB，`JS_SetMemoryLimit`，超限抛 `InternalError: out of memory`，`ArrayBuffer` 同受此限）；JS 栈 `max_stack_size`（默认 1 MiB，`JS_SetMaxStackSize`，深递归 / 深嵌套抛 `RangeError`）；`:not()` 嵌套最多 32 层。`memory_limit` 只管 JS 堆，原生桥复制进 Rust 的数据另有配额，超限抛脚本可捕获的 `QuotaExceededError`（`DOMException`）：
  - DOM 节点总数 `max_dom_nodes`（默认 20 万，含初始文档）、脚本插入后的嵌套深度 `max_dom_depth`（默认 512，按插入点的实际深度计）；
  - DOM 中属性名 / 值与文本 / 注释的 UTF-8 字节总量 `max_dom_string_bytes`（默认 32 MiB）、属性总条数 `max_dom_attributes`（默认 20 万），覆盖写按增量记账，移除 / 回收时退还；
  - 待触发定时器个数 `max_timers`（默认 1 万）；宿主协议 URL 长度 `max_host_action_bytes`（默认 4096，超长的不记录）。
  - 上面三项 DOM 配额是**整个页面**的上限：主框架与全部子框架（`ScriptSession::open_frame`）的文档共用一份记账（`dom::DomPool`），子框架文档只能用其余框架剩下的额度，解析放不下时 `open_frame` 失败；子框架的配置不能放宽主框架的上限。子框架垫片安装的实际执行步从页面的 `instruction_budget` 扣除（主框架的垫片是会话固定开销，不计），所以框架数也受执行步预算约束，整页执行步总量不超过 `instruction_budget` 加一次垫片安装；
  - 排队待投递的 `postMessage` 消息（结构化克隆的序列化串与来源串）的字节总量 `max_message_bytes`（默认 32 MiB，整页共用），投递或随框架销毁后归还；超限时 `postMessage` 抛 `DataCloneError`（与 Chrome 的 V8 序列化器分配失败同一异常与措辞），不改变已排队消息的投递顺序。
  - 错误列表：最多 `max_errors`（默认 256）条、`max_error_bytes`（默认 1 MiB）字节；垫片先按该长度截断异常文本再交给 Rust，超额部分截断或只计数，`take_script_errors` / 报告末尾附「另有 N 条已丢弃」，取走后额度重置。这里**不抛异常**：错误来自监听器 / 定时器回调，抛给谁都会打断后续监听器。
  - 被替换的子树（`textContent` / `innerHTML` 覆写、节点移除后不可达）在脚本从未拿到其中任何节点的包装对象时立即回收，槽位复用（代际加一，旧句柄失效），不再计入 `max_dom_nodes`；拿到过包装的节点保留（旧引用仍可用）。`with_dom` 克隆一份 DOM 交给宿主，大小同样受上述配额约束（宿主侧最多再多一倍）。

### 已知限制

- **内存 / 栈上限异常可被捕获**：`out of memory` 与 `RangeError` 是普通异常，脚本可以 `catch` 后继续；它们不让会话作废（与浏览器一致），持续占满堆的脚本会在后续分配中继续失败，最终仍受墙钟 / 执行步预算约束。
- **执行步不是指令条数**：按 QuickJS 的中断轮询点计数（1000 粒度），空循环与正则回溯每步极便宜、函数体里的循环每步较贵，同一预算对应的 CPU 时间随负载在约 0.3～3 s 之间变化（§2.1）。
- **残留的单次操作延迟**：P1 / P5～P8 之后，延后计费的路径上中断间隔的下限是「一次不含询问点的原生操作」本身的耗时，受 JS 堆上限约束：最慢的是约 3000 万位数字串的数字解析（约 130～170 ms，`JSON.parse` 里的超长数字同理）、千万字节级的正则编译（约 0.2 s）；`JSON.parse` 巨大输入由 P15 按词法单元细分；P6 即时计费的循环不受单次耗时影响。`Array#indexOf` / `Map` 查找等 C 循环内部的字符串比较不计费，由垫片的「C 内建长循环防护」负责。宿主侧丢弃线程的兜底与被丢弃线程数上限保留。
- **防护包装的代价**：超长 / 稀疏数组经 Proxy 逐元素访问、长字符串的 KMP 与 JS 比较器排序都比 C 实现慢一到两个数量级（例如 2^18 长度串上的 KMP 约 0.1 s），只在超过阈值时启用；转发 Proxy 路径上回调的第三个参数是 Proxy 而不是原对象。
- **`Intl` 是 CLDR 的小子集**：只内置 en / ja / zh / ko / de / fr 等少数区域的数字分隔符、日期模式与复数规则，未知区域回退 `en-US`；`DateTimeFormat` 只接受 UTC 与固定偏移的东亚时区，其余 `timeZone` 抛 `RangeError`。`Collator` 是近似的 UCA（去重音比较 + 大小写次级），不是完整排序表。
- **`TextDecoder` 不支持 `stream`**，编码只有 UTF-8 / UTF-16LE / UTF-16BE。
- **`Date` 只认 UTC**：不带时区的日期时间串按 UTC 解释（不是宿主本地时间），与 §3 第 7 条的确定性设计一致。

## 5. 构建与许可证

- `rquickjs-sys` 内置 QuickJS-ng 源码，构建时用 `cc` 调本机 C 编译器编译，并使用 crate 自带的预生成绑定（不需要 libclang）。本仓经 `[patch.crates-io]` 使用 `third_party/rquickjs-sys`（`rquickjs-sys 0.11.0` 原样副本 + BigInt / 原生操作中断计费、Promise 任务上下文等补丁，逐条见其 `PATCHES.md`；工作区 `exclude` 该目录）。补丁只改 `quickjs.c` 的可移植 C 代码和 `build.rs` 的 `rerun-if-changed`，不碰 `build.rs` 的平台分支（MSVC 编译参数、WASI SDK）与 `quickjs.h`，预生成绑定继续有效，各目标的构建条件与上游相同。
- 已验证：Windows x64 MSVC 本地（rustc 1.96.0）`cargo build` / `cargo test` / `cargo clippy --all-targets -- -D warnings` 通过；CI（ubuntu-latest，rustc 1.100.1，系统 gcc）`fmt` / `clippy -D warnings` / `test` 全绿；macOS arm64（Apple clang 21，rustc 1.99.1）在临时目录 clone 分支后离线（`cargo vendor` 依赖）`cargo test -p fl_script` 23 项全部通过；审查修复后（a9239a8）同法离线构建，debug 与 release 下 37 项（集成 36 + 单元 1）全部通过。
- **iOS / Android 未测**：`rquickjs-sys 0.11` 自带的预生成绑定只覆盖 Linux / macOS / Windows / wasm 等目标，不含 `*-apple-ios` 与 `*-linux-android`；这两端需要开启 `rquickjs` 的 `bindgen` 特性（构建机需 libclang）或等上游补绑定，接入移动端时再定。
- 许可证：`rquickjs`、`rquickjs-core`、`rquickjs-sys` 为 MIT；内置的 QuickJS-ng 为 MIT（版权归 Fabrice Bellard、Charlie Gordon、Ben Noordhuis、Saúl Ibarra Corretgé）。MIT 与本仓 `MPL-2.0` 兼容，分发时保留其版权与许可声明。

## 6. 迁移带来的接口变化（相对 PR #33 的 Boa 版）

- `ScriptSession` 的方法与签名不变：`new`、`run_document_scripts`（返回 `ScriptReport` 错误报告）、`eval_script`、`click`、`settle_timers`、`serialize_html` / `with_dom` / `host_actions` / `take_host_actions` / `take_script_errors`（均为 `&mut self` 且返回 `Result`）、`is_dead`；`HostAction`、`ScriptReport`、`parse_host_href` 不变。
- `ScriptConfig`：
  - 删除 `loop_iteration_limit`、`recursion_limit`（Boa `RuntimeLimits`），由墙钟中断与 `max_stack_size` 取代；
  - 删除 `max_array_buffer_bytes`（Boa `HostHooks`），`ArrayBuffer` 改受 `memory_limit` 约束；
  - 新增 `memory_limit`（默认 64 MiB）、`max_stack_size`（默认 1 MiB）；
  - `instruction_budget` 保留，口径改为 QuickJS 执行步（§4），默认 2 亿；
  - `worker_stack_size` 默认由 64 MiB 降为 16 MiB（JS 递归已受 `max_stack_size` 约束）。
- 审查修复新增：`ScriptConfig` 的 `max_dom_string_bytes`、`max_dom_attributes`、`max_errors`、`max_error_bytes`、`max_timers`、`max_host_action_bytes`；`runtime::MAX_ABANDONED_WORKERS`、`runtime::abandoned_worker_count()`、`ScriptSession::worker_monitor()`；`ScriptDom::set_attr` 返回 `Result<(), DomError>`，`DomError` 增加 `StringLimit` / `AttributeLimit` / `Interrupted`，新增 `ScriptDom::parse_document_limited` / `set_dom_limits` / `string_bytes` / `attribute_count` / `live_nodes`。
- 沙箱突破修复新增：`dom::NodeHandle`、`dom::HANDLE_SLOT_BITS`、`ScriptDom::handle_of` / `resolve`；`ScriptDom::check_id` 对已回收槽位也返回 `InvalidNode`。脚本侧 `_id` 的值改为句柄（新槽位代际为 0 时与槽位号相同）。伪造对象作原型方法的 `this` 现在统一抛 `TypeError`（以前视情况为 `InvalidNodeTypeError` 或 `RangeError`）。
- 行为变化：
  - 朴素死循环 `while (true) {}` 以前被 Boa 单帧循环上限打断、会话可继续；现在由墙钟 / 执行步预算中断，会话作废（与「失控脚本作废会话」的其余路径一致）。
  - 脚本语法错误以 `SyntaxError` 异常文本上报（不再有「JS 语法错误」前缀）；大 `ArrayBuffer` 报 `InternalError: out of memory`（以前是 `RangeError`）。
  - 错误文本为 `String(e)` 加 QuickJS 调用栈。
  - BigInt 上限由 QuickJS-ng 默认的 1M 位降为 64K 位，超出抛 `RangeError`；超长数字串与 BigInt 比较（如 `'9'.repeat(20000) < 1n`）由返回 `false` 改为抛 `RangeError`（§4）。
- issue #70 新增：`ScriptConfig::enforce_call_time_limit`（默认 `true`）、`ScriptSession::steps_used()`、`ScriptSession::try_new` / `SessionError`、`runtime::scripts_available()`（§4「降级策略」「确定性模式」）。行为变化：Rust 侧长操作计入 `instruction_budget`；本地 `<script src>` 的路径中根目录以下有符号链接 / 重解析点时拒绝加载（以前解析后仍在根目录内就放行）。
- 去掉了 Boa 的 `fuzz` 特性借用（PR #33 用它做指令计数）。
- iframe 子框架（多 realm）新增：`ScriptSession::open_frame(owner, html, config, origin)` 在主框架的工作线程与 QuickJS `Runtime` 里为子框架开一个新 realm（新 `Context`、独立 DOM 与垫片），返回共享该线程的子会话句柄；`OriginPolicy`（`Inherit` / `File` / `Opaque`）决定 realm 的源。同一页的全部 realm 共用一个中断守卫，每次宿主调用按目标 realm 的 `call_time_limit` 设截止；子句柄析构只放下自己的发送端，主句柄析构关闭整个线程（先释放各 realm 登记的 `Persistent`，再从后往前销毁 realm）。`ScriptConfig::scripting`（默认 `true`）为假时文档按「脚本禁用」解析（`<noscript>` 内容是标记，序列化时其文本按普通文本转义）、`<script>` 不执行、内联事件处理器不编译。`FrameElement` 增加 `loading`。跨 realm 的原生桥（`frameRealm` / `parentRealm` / `topRealm` / `childRealmsJson` / `realmWindow` / `realmOrigin` / `frameElement` / `postMessage`）只在私有 native 对象上，参数校验同其余桥。语义见 [interaction-steps.md](interaction-steps.md) 子框架一节。
- `ScriptDom` 序列化按 HTML 片段序列化算法：`script` / `style` / `xmp` / `iframe` / `noembed` / `noframes` / `plaintext` 的文本子节点原样输出，`noscript` 只在文档启用脚本时原样输出；新增 `ScriptDom::parse_document_limited_scripting`。

## 文档遍历、样式和命中

- [DOM §6](https://dom.spec.whatwg.org/#traversal) 的 `TreeWalker` 和 `NodeIterator` 按原生节点身份沿实时的父子、兄弟边移动。`whatToShow` 先于过滤器。遍历器遇到拒绝时仍检查后代，树遍历器跳过整个被拒子树。过滤器可以改树或抛错，递归过滤报 `InvalidStateError`。节点移除前为迭代器的公开位置和当前候选位置分别计算新指针，只有操作成功才提交。登记表只保留弱引用。
- [HTML style 元素](https://html.spec.whatwg.org/multipage/semantics.html#the-style-element) 的 `disabled` 操作关联的 CSS 样式表。未连接或类型不是 CSS 时没有样式表。禁用状态随快照传递，移除或重建样式表时清除，不写进 `innerHTML`，也不触发属性观察器。外链禁用在加载资源前处理。
- [CSSOM View §5](https://drafts.csswg.org/cssom-view/#dom-document-elementfrompoint) 的 `elementFromPoint` 与 `elementsFromPoint` 以本窗口的 CSS 像素查询。布局提供者通过 `layout_for_view` 一并返回几何和绘制命中表。逆变换、裁剪、堆叠和指针穿透与宿主输入共用实现。按本次布局的源路径返回活动元素，禁止把旧路径重新绑定到新节点。无视口的文档、越界和无有效快照时返回空结果。没有绘制信息的第三方布局提供者可继续只实现原来的 `layout`。
- [Console](https://console.spec.whatwg.org/) 的参数转换留在脚本预算内。计数器、组和虚拟计时器按窗口独立。宿主取得固定类别的消息次数、最大组深度和最大耗时。标签、字符串、对象及调用栈不写入宿主日志。页面主动调用 `console.error` 或断言失败不会冒充未捕获异常。
- 新增的常驻类和闭包改变了 QuickJS 启动后的存活堆。`script_tests.rs` 的 P14 用原脚本逐个锁定五种分配的 GC 时机、终结回调和六种分配在 16 MiB 上限下的触顶点与异常类型。P16 的填充构建和产品构建先组合完全相同的模块，确保加注释和空白不改变任何一项计费。

## 宿主输入、滚动和卡片命令

`ScriptSession::set_value` 经现有控件入口写入最终值，派发 input 和 change。未装同步排版提供者时，宿主用 sync_viewport 更新上次发布的尺寸、可滚范围和位置，再用 scroll_to 发起移动。脚本自己覆盖 window.scrollTo 不会替换宿主持有的函数。默认脚本对照仍通过原有布局提供者得到实际几何。

`ScriptConfig.card_commands` 非空时才安装 pycmd。脚本只能申请已登记的命令，不能修改白名单。宿主通过 HostAction::CardCommand 取得请求，本层不实现评分、数据写入或任意代码执行。见[交互端点](host-api.md)和[限制](script-sandbox.md)。

### 用户滚动与边界声明

[CSS Overscroll Behavior 1](https://www.w3.org/TR/css-overscroll-1/) 的简写及 `-x`、`-y`、`-inline`、`-block` 长属性按最终书写模式竞争同一物理轴。层回退、继承、变量代入和重要声明保留原始级联顺序。CSSOM 覆盖或删除简写的一部分后，尚待变量代入的另一轴即使在 `cssText` 中序列化为空也继续生效。克隆节点保留该状态。

滚动链由宿主根据已授权的当前画面计算。先验证全部目标的元素路径和身份，再按窗口批量提交。用户滚轮中断平滑动画，同一窗口的各滚动口更新后才派发事件。页面改写的 `scrollTo` 不会接管宿主输入。边界声明不拦截脚本主动定位或滚动到目标的请求。

行内简写共用的声明表改变了常驻字节码。P14 仍逐个锁定五组弱引用回收点、最终回调和六类分配的首次失败位置。16 MiB 窗口里字符串与类型数组两组还能分配错误对象，另外四组抛出 `null`。验证使用相同内存上限。

## 宿主可选的离线媒体请求（S2）

设置 `ScriptConfig.media_requests` 才安装媒体元素接口和内部桥。默认会话保留既有接口和分配序列，原有 P14 内存计费和 GC 时机断言继续生效。卡面复测与独立 HTML 探针启用该能力，仓库词典对照保持原配置。

`new Audio(src)` 创建普通音频元素。音频与视频的 `play()` 返回 Promise。只在宿主点击期间，音频元素的 src 或直接 source 子元素提供了非空 sound:// 目标时，允许申请 `HostAction::PlaySound`。和 entry://、sound:// 链接共享单次点击额度、动作队列与长度限制。宿主仍须核验目标归属，不能把目标直接当作地址或路径。空来源、视频、外部地址和无激活的请求均拒绝并返回 NotAllowedError。页面加载、计时器与合成点击不能自行获得播放权限。

Promise 成功只表示请求进入宿主队列。当前没有媒体解码、进度、暂停或结束事件反馈。媒体对象本身保持未加载状态。`ScriptReport.media_denied` 记录文档脚本执行阶段被拒绝的播放次数。本机工具的 mediaDenied 统计涉及的卡面或文档数，单列在脚本异常之外。拒绝仍使运行时复测返回 1。

## 实时采样与对照终态

独立文档设置 ScriptConfig.realtime 后，加载与交互不再自动进入 rest。调用 advance_frame 只执行截止该毫秒的到期任务。任务按到期时间、排队顺序运行，再按宿主时刻处理当前动画和结束通知，派发排队的 CSS 与播放事件。定时器与动态脚本的单帧上限沿用原有预算，积压超限会中止该会话，宿主保留此前发布的画面。跳过显示节拍时只取当前状态，跨越多轮迭代不会重放每一帧。

默认会话继续结算至静止状态，实时入口仅对独立时钟安装。启用实时入口本身不改变默认会话的分配序列。运行 cargo test --locked -p fl_script -p fl_host --test realtime 检查定时、动画、版本和像素。

## 脚本触发的 CSS 过渡

`<style>` 和行内声明共用过渡语法。绑定排版提供者时，`media`、`@media` 和 `@supports` 使用该窗口的媒体环境和引擎能力。替换视口提供者会使上次样式摘要失效，即使元素没变也会重新求值。单独使用 `fl_script` 且没有提供者时没有引擎的条件查询环境。自定义提供者通过 `LayoutProvider::supports_condition` 和 `transition_value` 接入条件判断和中途插值，旧实现仍可编译。

- 按 [CSS Transitions 1 §2](https://www.w3.org/TR/css-transitions-1/#transitions) 依次展开简写和长属性。属性列表决定行数，持续时间、延迟、缓动和行为列表各自重复或截断。对同一长属性采用最后的匹配，包括简写、`all` 和时长为零的覆盖项。负持续时间使普通声明无效，负延迟计入组合时长。数学函数的时间按 [CSS Values 4 §10](https://www.w3.org/TR/css-values-4/#calc-notation) 在计算值阶段处理范围。
- 行内声明保留指定单位与独立列表长度。读取简写、写回其他属性、克隆节点都不会把补齐过的序列化文本当作原列表。保留的长属性与可见属性共用 DOM 字节配额。按 [CSS Variables 1 §2.3](https://www.w3.org/TR/css-variables-1/#cycles) 把备用分支纳入依赖图，整组循环引用失效，祖先声明在声明处代入。语法无效和代入后才失效分别处理。
- [CSS Transitions 1 §3](https://www.w3.org/TR/css-transitions-1/#starting) 要求比较变更前后的样式。属性中途改向时，使用当前窗口报告的实际进度，经[同一缓动函数](https://www.w3.org/TR/css-easing-2/#easing-functions)取值。回到原目标时累计反转缩短因子，并同步缩短负延迟。移除某个匹配项只取消它负责的过渡。按 [Level 2 §2.5](https://www.w3.org/TR/css-transitions-2/#transition-behavior-property) 处理显式的 `allow-discrete`，未注册的自定义属性需要按名称列出。
- 静态文档仍按静止状态输出。脚本侧比较的是当前文档的样式块和行内声明，不能据此推断外部导入样式表、伪元素、注册自定义属性或 `@starting-style` 的动画已通过全量浏览器验收。

行内外观和触屏字号的标准名、别名、优先级与删除共用一个槽位。语法由布局提供者同步检查，拒绝无效更新，不为此触发排版。别名判断和写入前检查增加了垫片的常驻字节码。P14 的五组弱引用回收点、最终回调排队位置和六类分配的首次失败次数均以精确值断言，内存上限与异常类型不变。

用 `cargo test --locked -p fl_script --test transitions` 复验列表、CSSOM 和中断行为，用 `cargo test --locked -p fl_engine --test script_scroll_style -- sheet::` 核对条件、禁用和视口变化。内建桥增加常驻函数后，两个 P14 测试仍分别锁定每个回收点和每次触顶的异常类型。
