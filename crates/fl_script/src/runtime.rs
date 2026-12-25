//! 沙箱 QuickJS（`rquickjs`）运行时：独立工作线程、引擎内中断（墙钟 / 执行步预算）、
//! JS 堆与栈上限、零 `unsafe` 私有原生 DOM 桥、虚拟时钟与只在用户点击时生效的宿主协议拦截。
//!
//! 结构：[`ScriptSession`] 是宿主侧句柄，真正的 QuickJS `Runtime` / `Context` 与 DOM 住在会话专属的
//! 工作线程里，每次宿主调用通过通道发请求并按 [`ScriptConfig::call_time_limit`] 限时等待。
//!
//! 执行预算全部走 QuickJS 原生机制：
//! - `JS_SetInterruptHandler`：引擎在函数调用、循环回跳与正则回溯中定期回调，回调检查墙钟截止、
//!   宿主取消与会话执行步预算，超限时引擎抛出不可被 `catch` 的中断异常并正常展开；
//! - `JS_SetMemoryLimit`：JS 堆上限，超限抛 `InternalError: out of memory`；
//! - `JS_SetMaxStackSize`：JS 栈上限，深嵌套（解析器、`JSON`、`toString` 等）抛
//!   `RangeError: Maximum call stack size exceeded` 而不是让进程栈溢出。
//!
//! 墙钟超时或预算耗尽时会话作废。
//!
//! 不经过 JS 轮询点的长操作另行约束：
//! - Rust 原生桥：每次调用先查墙钟 / 取消；选择器匹配、HTML 解析、样式级联等长循环经
//!   [`crate::interrupt`] 定期询问同一检查，超时即中止并让会话作废；
//! - QuickJS C 内建里按 `length` 做纯 C 循环的数组 / 字符串方法由垫片包装（见 `dom_shim.js`
//!   「C 内建长循环防护」）。
//!
//! QuickJS 每扣满 1000 个轮询点调用一次中断回调（内置补丁把上游的 1 万降到 1000）。BigInt 运算的耗时随操作数长度超线性增长，
//! 内置的 `rquickjs-sys`（`third_party/rquickjs-sys`，见其 `PATCHES.md`）按代价折算轮询点
//! （64 次 limb 运算 = 1 点，大运算内部按块扣减），并把 BigInt 上限降到 64K 位，任意 BigInt
//! 运算从中断请求到返回的延迟有上界；与输入长度成正比的字符串 / 数字解析 / 正则编译 / 类型化
//! 数组复制等原生操作同样按处理量扣减，词法单元也是轮询点；URI 编解码、`String.raw`、展开等
//! 没有轮询点的 C 循环按块即时询问（`docs/script-engine.md` §4）。
//! 宿主侧仍保留「限时等待 + 丢弃工作线程」兜底：被丢弃的线程在下一个检查点因取消标志退出，
//! 同时存在的被丢弃线程数有上限（[`MAX_ABANDONED_WORKERS`]），名额经原子预占，达到时拒绝新建会话
//! （[`SessionError::Saturated`]，宿主按无脚本渲染降级，见 [`ScriptSession::try_new`]）。
//!
//! 墙钟上限可以关闭（[`ScriptConfig::enforce_call_time_limit`]）：此时会话只受确定性的执行步
//! 预算与宿主取消约束（Rust 侧长操作同样计入预算，见 [`crate::interrupt`]），同一输入在任何
//! 机器上得到同样的结果，供需要逐字节可复现的场景（对照、测试）使用。

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rquickjs::allocator::RustAllocator;
use rquickjs::context::intrinsic;
use rquickjs::context::EvalOptions;
use rquickjs::function::Rest;
use rquickjs::{
    Coerced, Context, Ctx, Exception, FromJs, Function, Object, Persistent, Runtime, Value,
};
use serde::Serialize;

use crate::dom::{DomError, DomLimits, DomPool, NodeHandle, NodeId, ScriptDom};
use crate::interrupt;
use crate::steps::Step;

#[cfg(feature = "script-engine-bench")]
pub mod engine_bench;

// 与排版引擎联动的几何 / 计算样式与 DOMParser（原生桥扩展，见 web_api.rs 与 web_shim.js）。
mod web_api;

// 以函数表达式求值，初始化函数的名字不会写入词典脚本的全局作用域。`web_shim.js` 定义的
// `installWebApis` 与垫片初始化函数处在同一个外层闭包里，只有垫片能调用它。
const DOM_SHIM_JS: &str = concat!(
    "(function () {\n",
    include_str!("web_shim.js"),
    "\nreturn (",
    include_str!("dom_shim.js"),
    "\n);\n})()"
);
/// 垫片求值用的保留文件名（内置 QuickJS 补丁 PATCHES.md P16 的 `JS_STRIP_FILENAME`，两处必须一致）。
/// 以此文件名求值的代码及其中的全部嵌套函数都不保留源码与行号表：垫片占用的堆、进而经
/// `WeakRef` / `FinalizationRegistry` 可观察的自动 GC 时机，与垫片的注释、空白与排版无关；垫片函数的
/// `toString()` 也像 Chrome 的内建函数一样给出 `[native code]`，不再泄露垫片源码。页面脚本用默认
/// 文件名求值，`eval` / `Function` 用 `<input>`，都照常保留源码。
const SHIM_FILENAME: &str = "<host-native>";
/// 仅允许主框架安装编译时内置的垫片时使用。见内置 QuickJS 补丁 P18。
const PREPARED_FILENAME: &str = "<host-prepared>";
/// Web Animations / CSS 动画与过渡垫片（见 `anim_shim.js` 与 [`crate::anim`]），在 DOM 垫片之后安装。
const ANIM_SHIM_JS: &str = concat!("(", include_str!("anim_shim.js"), "\n)");
const VIRTUAL_EPOCH_MS: u64 = 1_700_000_000_000;
/// 保证时间原点加上帧时间仍能在 JavaScript 中精确表示。
pub const MAX_FRAME_MS: u64 = MAX_SAFE_INTEGER as u64 - VIRTUAL_EPOCH_MS;
/// QuickJS 每经过这么多个轮询点（函数调用、循环回跳、正则回溯步）调用一次中断回调
/// （`JS_INTERRUPT_COUNTER_INIT` / libregexp `INTERRUPT_COUNTER_INIT`，内置补丁 P8 从上游的 1 万
/// 降到 1000，必须与这两个 C 常量一致），执行步预算按此粒度扣减。内置补丁把 BigInt 运算等原生
/// 工作按代价折算成轮询点，计数器扣到 0 时同样回调一次，所以「一次回调 = 1000 执行步」的口径
/// 不变；单次计费超过一个间隔的只按一个间隔扣预算。回调本身只做几次 `Cell` 读写和一次读时钟，
/// 间隔降到 1000 后普通代码的开销仍在噪声内（`docs/script-engine.md` §4）。
const STEPS_PER_INTERRUPT_POLL: u64 = 1_000;
/// 垫片（dom_shim.js + web_shim.js）编译与安装的固定执行步上限。垫片是与输入无关的宿主自身
/// 代码，不计入页面的 [`ScriptConfig::instruction_budget`]（安装期间换用这个独立额度，装完恢复
/// 页面预算原值），但安装本身仍有界：超出即中断、会话作废，另受宿主取消约束。实测一次安装消耗
/// 201 000 执行步（JS 轮询点与 Rust 侧计费合计，与平台、构建配置无关；dec63d0 上空文档的会话
/// 初始化由 201 026 步降到 26 步），上限取约 10 倍，给垫片后续增长留余量，又远小于默认页面
/// 预算（2 亿步）。
const SHIM_INSTALL_STEP_LIMIT: u64 = 2_000_000;
/// 宿主等待工作线程时在墙钟上限之外多给的宽限（让工作线程先在引擎内自行中断并报超时）。
const HOST_WAIT_GRACE: Duration = Duration::from_millis(200);

/// 进程内同时存在的「已被宿主丢弃、仍在运行」的工作线程上限；达到时 [`ScriptSession::new`]
/// 拒绝新建会话，避免失控脚本把 CPU 与内存堆积在后台线程里。
pub const MAX_ABANDONED_WORKERS: usize = 4;

/// 丢弃名额已满时，宿主等工作线程按取消标志自行退出的最长时间；退出了就不占名额。
const FULL_SLOTS_EXIT_WAIT: Duration = Duration::from_secs(1);

/// 当前已被丢弃、尚未退出的工作线程数。
static ABANDONED_WORKERS: AtomicUsize = AtomicUsize::new(0);

/// 原子预占一个「被丢弃线程」名额（计数未达上限时加一）；名额已满返回 `false`。
/// 名额由工作线程退出时的 [`WorkerExitGuard`] 归还。
fn try_reserve_abandon_slot() -> bool {
    // 手写 CAS 循环：`fetch_update` 在新版 std 里已弃用（改名 `try_update`），而旧工具链还没有后者。
    let mut n = ABANDONED_WORKERS.load(Ordering::SeqCst);
    while n < MAX_ABANDONED_WORKERS {
        match ABANDONED_WORKERS.compare_exchange_weak(n, n + 1, Ordering::SeqCst, Ordering::SeqCst)
        {
            Ok(_) => return true,
            Err(current) => n = current,
        }
    }
    false
}

/// 等工作线程退出至多 `wait`：退出了就 join 并返回 `true`，否则放手（detach）返回 `false`。
fn wait_for_worker_exit(handle: thread::JoinHandle<()>, wait: Duration) -> bool {
    let start = Instant::now();
    while !handle.is_finished() {
        if start.elapsed() >= wait {
            return false;
        }
        thread::sleep(Duration::from_millis(1));
    }
    let _ = handle.join();
    true
}

/// 当前进程里已被宿主丢弃（超时未应答）且仍在运行的脚本工作线程数。
pub fn abandoned_worker_count() -> usize {
    ABANDONED_WORKERS.load(Ordering::SeqCst)
}

const WORKER_RUNNING: u8 = 0;
const WORKER_ABANDONED: u8 = 1;
const WORKER_FINISHED: u8 = 2;

/// 工作线程生命周期的只读观察句柄（宿主诊断 / 测试用）。
#[derive(Debug, Clone)]
pub struct WorkerMonitor(Arc<AtomicU8>);

impl WorkerMonitor {
    /// 工作线程是否已经退出（`Runtime` / DOM 均已释放）。
    pub fn is_finished(&self) -> bool {
        self.0.load(Ordering::SeqCst) == WORKER_FINISHED
    }
}

/// 工作线程退出时（含 panic 展开）置「已结束」；若它此前被宿主丢弃，同时归还丢弃计数。
struct WorkerExitGuard(Arc<AtomicU8>);

impl Drop for WorkerExitGuard {
    fn drop(&mut self) {
        if self.0.swap(WORKER_FINISHED, Ordering::SeqCst) == WORKER_ABANDONED {
            ABANDONED_WORKERS.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// 词典脚本向宿主（Fushi）发出的受控协议请求（非网络）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum HostAction {
    /// 点击或跳转 `entry://...` 内部词条链接。
    OpenEntry(String),
    /// 点击或跳转 `sound://...` 词典发音资源。
    PlaySound(String),
    /// 由宿主预先登记的卡面命令。仅传回请求，不执行命令。
    CardCommand(String),
}

/// 沙箱脚本执行配置。
#[derive(Debug, Clone)]
pub struct ScriptConfig {
    /// 文档所在目录，用于解析相对路径的 `<script src="...">`。
    pub base_dir: Option<PathBuf>,
    /// 设置后只按原始 src 精确匹配预加载脚本，不访问文件系统，也不回退到 base_dir。
    pub script_sources: Option<BTreeMap<String, String>>,
    /// 允许读取本地脚本的根目录上界（默认同 `base_dir`，防路径穿越）。
    pub allowed_script_root: Option<PathBuf>,
    /// 每次宿主调用（执行脚本、点击、结算定时器等）的墙钟上限；由 QuickJS 中断回调在引擎内执行，
    /// 超时后会话作废。只在 [`Self::enforce_call_time_limit`] 为 `true` 时生效。
    pub call_time_limit: Duration,
    /// 是否执行墙钟上限（默认 `true`）。墙钟是唯一与机器快慢有关的约束：同一脚本在慢机器 / 高负载
    /// 下可能超时作废，在快机器上跑完，结果因机器而异。设为 `false` 时会话只受确定性的
    /// [`Self::instruction_budget`]（JS 轮询点与 Rust 侧长循环共用）与宿主取消约束，宿主不限时
    /// 等待应答、也不会丢弃工作线程；结果只取决于输入。
    pub enforce_call_time_limit: bool,
    /// 整个会话生命周期内可执行的 QuickJS 执行步总数：引擎轮询中断的计数点（函数调用、循环回跳、
    /// 正则回溯步），同步 / 异步、回调内外都计数，按 1000 步粒度扣减；Rust 侧长操作（HTML 解析按
    /// 字节、选择器匹配与树遍历按迭代）按 1024 步粒度计入同一预算。耗尽后会话作废。
    /// 主框架 DOM 子集垫片的编译与安装不计入（另受固定上限 `SHIM_INSTALL_STEP_LIMIT` 约束）；
    /// 子框架（[`ScriptSession::open_frame`]）的垫片安装实际消耗从本预算扣除，所以框架数也受它约束。
    /// 预算对整个页面（全部框架）共用。
    pub instruction_budget: u64,
    /// JS 堆上限（字节，`JS_SetMemoryLimit`）；超限抛 `InternalError: out of memory`。
    pub memory_limit: usize,
    /// 原生栈兜底上限（字节，`JS_SetMaxStackSize`），须明显小于 `worker_stack_size`。
    ///
    /// 递归深度由确定性预算决定（`rquickjs-sys` PATCHES.md P13）：每层递归（JS 调用、解析器、
    /// JSON、正则、Proxy 等）按与平台无关的规范字节数计费，累计超过本值的 1/8 时抛 `RangeError`，
    /// 所以同一脚本在所有目标上于同一层抛错；按栈指针的检查只在某个构建的实际栈帧超过规范值
    /// 8 倍时才会先触发，作为兜底。
    pub max_stack_size: usize,
    /// DOM 存活节点总数上限（含解析出的初始文档；脚本创建节点超限时抛 `QuotaExceededError`）。
    /// 本项与 `max_dom_string_bytes`、`max_dom_attributes` 都是整个页面（主框架与全部子框架的文档合计）
    /// 的上限。被 `textContent` / `innerHTML` 替换掉、脚本已无法触及的节点会回收。
    pub max_dom_nodes: usize,
    /// 脚本插入节点后允许的最大 DOM 嵌套深度。
    pub max_dom_depth: usize,
    /// DOM 中标签名、属性名与值、文本 / 注释数据的 UTF-8 字节总量上限（含初始文档；
    /// 超限抛 `QuotaExceededError`）。这部分内存在 Rust 侧，不受 `memory_limit` 约束。
    pub max_dom_string_bytes: usize,
    /// DOM 属性总条数上限（含初始文档；超限抛 `QuotaExceededError`）。
    pub max_dom_attributes: usize,
    /// 错误列表（[`ScriptReport::errors`] / [`ScriptSession::take_script_errors`]）最多保留的条数；
    /// 之后的错误只计数，读取时追加一条「另有 N 条被丢弃」。
    pub max_errors: usize,
    /// 错误列表的 UTF-8 字节总量上限；单条超出剩余额度时截断。读取（take）后额度恢复。
    pub max_error_bytes: usize,
    /// 待触发定时器（`setTimeout` / `setInterval` / `requestAnimationFrame`）个数上限；
    /// 超限时这些函数抛 `QuotaExceededError`。
    pub max_timers: usize,
    /// 整个页面（全部框架）排队待投递的 `postMessage` 消息（结构化克隆的序列化结果与来源串）UTF-8
    /// 字节总量上限：消息投递（或随框架销毁丢弃）后额度归还。超限时 `postMessage` 与 Chrome 的
    /// 序列化器分配失败一样抛 `DataCloneError`（HTML §9.3.3 的 StructuredSerialize 失败）。
    /// 这部分内存在 Rust 侧，不受 `memory_limit` 约束。
    pub max_message_bytes: usize,
    /// 单个宿主动作链接（`entry://` / `sound://`）的最大字节数，超过的链接不记录。
    pub max_host_action_bytes: usize,
    /// 单个本地脚本文件的最大字节数。
    pub max_script_bytes: u64,
    /// 宿主动作队列上限（每次用户点击最多产生 1 个宿主动作）。
    pub max_host_actions: usize,
    /// 工作线程栈大小（字节）。所有 DOM 遍历都是迭代的；JS 侧递归受 `max_stack_size` 约束，
    /// 余量留给原生桥与 HTML 解析的 Rust 栈帧。只是保留地址空间，按需提交。
    pub worker_stack_size: usize,
    /// 虚拟时钟单次结算最大推进毫秒数（用于 jQuery 动画等定时器收尾）。
    pub settle_max_ms: u64,
    /// 虚拟时钟单次结算最大触发回调次数。
    pub settle_max_steps: usize,
    /// 单次结算（以及 load 前那一轮）最多执行的动态外链脚本数。外链脚本不计入 `settle_max_steps`，
    /// 互相插入的脚本链靠它确定地截停（超出即记一条错误并停止本次结算），不依赖墙钟。
    pub settle_max_scripts: usize,
    /// `Math.random` 的固定种子（确定性）。加入共享时钟（[`Self::clock`]）时不使用，序列取自时钟。
    pub random_seed: u32,
    /// 与同一页面里其它同源框架共用的虚拟时钟（同一条定时器队列、同一个 `Math.random` 序列）。
    /// `None` 时会话自带一个以 `random_seed` 为种子的时钟。`performance.now()` 从会话创建时
    /// 的时钟读数算起（子框架的文档创建时刻）。
    pub clock: Option<SharedClock>,
    /// 由宿主驱动 `load` 与结算（嵌套浏览上下文）：[`ScriptSession::run_document_scripts`] 只执行
    /// 文档脚本、`DOMContentLoaded` 与之前插入的外链脚本，交互步骤也不自行结算；`load` 由宿主在
    /// 子框架加载完之后经 [`ScriptSession::fire_load`] 派发，定时器由 [`settle_frames`] 在共用时钟的
    /// 全部框架之间统一结算。
    pub host_driven: bool,
    /// 由宿主按单调时钟推进，不自动结算。多文档一起调用 [`advance_frames`]到终态。
    pub realtime: bool,
    /// 文档是否启用脚本（HTML「scripting flag」）。不带 `allow-scripts` 的沙箱子框架为假：文档照常
    /// 建 DOM 与垫片（同源的父框架仍可经 `contentDocument` 访问、在其上监听事件），但文档里的
    /// `<script>` 不执行、内联事件处理器不编译，`<noscript>` 的内容按标记解析。
    pub scripting: bool,
    /// 仅允许在宿主激活期间请求离线音频。默认不安装媒体接口，保持现有对照环境。
    pub media_requests: bool,
    /// 主文档可以在保留脚本会话的同时更新设备像素比。
    pub live_viewport: bool,
    /// 每个会话独立的 pycmd 精确白名单。空集不安装入口。
    pub card_commands: std::collections::BTreeSet<String>,
    /// 同步布局提供者（排版引擎）：设置后 `getBoundingClientRect` / `offset*` / `client*` /
    /// `scroll*` / `getComputedStyle` 读引擎的真实排版结果（DOM 变过才重排），见
    /// [`crate::layout_bridge`]；`None` 时退回近似几何与简化级联。
    pub layout_provider: Option<Arc<dyn crate::layout_bridge::LayoutProvider>>,
    /// 同一次宿主调用（一个脚本任务）里同步布局真正排版的次数上限。排版是不经 QuickJS 轮询点的
    /// 原生代码，「改一次读一次」的循环每次都要整页重排；到上限后几何读取沿用最近一次布局并记一条
    /// 错误，结果仍然确定（与墙钟无关），墙钟预算也不会耗在反复重排上。
    pub max_sync_layouts: usize,
    /// 设备像素比（`window.devicePixelRatio`），由宿主按当前渲染的设备像素比传入（对照里是矩阵的
    /// `device_pixel_ratio`，即参考端 Chromium `Emulation.setDeviceMetricsOverride` 的
    /// `deviceScaleFactor`）。非有限值或不是正数时按 1。
    pub device_pixel_ratio: f64,
    /// 仅测试构建：注入 DOM 垫片的注释 / 空白填充量（字符数，0 为不注入），见 [`dom_shim_source`]。
    #[cfg(test)]
    pub shim_padding: usize,
}

impl ScriptConfig {
    fn media_environment(&self) -> bool {
        self.live_viewport || self.layout_provider.is_some()
    }
}

impl Default for ScriptConfig {
    fn default() -> Self {
        Self {
            base_dir: None,
            script_sources: None,
            allowed_script_root: None,
            call_time_limit: Duration::from_secs(2),
            enforce_call_time_limit: true,
            instruction_budget: 200_000_000,
            memory_limit: 64 * 1024 * 1024,
            max_stack_size: 32 * 1024 * 1024,
            max_dom_nodes: 200_000,
            max_dom_depth: 512,
            max_dom_string_bytes: 32 * 1024 * 1024,
            max_dom_attributes: 200_000,
            max_errors: 256,
            max_error_bytes: 1024 * 1024,
            max_timers: 10_000,
            max_message_bytes: 32 * 1024 * 1024,
            max_host_action_bytes: 4096,
            max_script_bytes: 4 * 1024 * 1024,
            max_host_actions: 64,
            worker_stack_size: 48 * 1024 * 1024,
            settle_max_ms: 2_000,
            settle_max_steps: 256,
            settle_max_scripts: 256,
            random_seed: 0x5eed_f1a5,
            clock: None,
            host_driven: false,
            realtime: false,
            scripting: true,
            media_requests: false,
            live_viewport: false,
            card_commands: Default::default(),
            layout_provider: None,
            max_sync_layouts: 64,
            device_pixel_ratio: 1.0,
            #[cfg(test)]
            shim_padding: 0,
        }
    }
}

/// 虚拟时钟（见 `docs/interaction-steps.md`「脚本时间模型」）：当前时刻、定时器注册序号与
/// `Math.random` 状态。同一页面里同源的各框架共用一个（HTML 事件循环：同源框架共用一个事件循环），
/// 定时器按（到期时刻, 全局排队序号）在这些框架之间交错触发。
#[derive(Debug, Clone)]
pub struct SharedClock(Arc<Mutex<ClockState>>);

#[derive(Debug)]
struct ClockState {
    /// 当前虚拟时刻（毫秒，`Date.now()` 的取值）。
    now_ms: u64,
    /// 下一个脚本可见的定时器 id（`setTimeout` / `setInterval` 的返回值，只由定时器消耗）。
    next_timer_id: u64,
    /// 下一个任务的全局排队序号（定时器注册与 `postMessage` 发送都消耗；同刻任务按它排先后）。
    /// 与定时器 id 分开计数：发送消息不改变页面看到的定时器 id（参考端在发送时刻无从同步得知
    /// 一次调用，只能从目标窗口消息队列里的先后还原排队顺序，见「脚本时间模型」postMessage）。
    next_seq: u64,
    /// mulberry32 状态。
    random_state: u32,
}

impl SharedClock {
    /// 从虚拟起点开始的新时钟；`Math.random` 以 `random_seed` 为种子。
    pub fn new(random_seed: u32) -> Self {
        Self(Arc::new(Mutex::new(ClockState {
            now_ms: VIRTUAL_EPOCH_MS,
            next_timer_id: 1,
            next_seq: 1,
            random_state: random_seed,
        })))
    }

    fn with<R>(&self, f: impl FnOnce(&mut ClockState) -> R) -> R {
        // 持锁期间不调用脚本，不会因脚本异常而中毒；中毒也只可能来自宿主自身的 panic。
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut state)
    }

    /// 当前虚拟时刻（毫秒）。
    pub fn now_ms(&self) -> u64 {
        self.with(|c| c.now_ms)
    }

    /// 时钟只前进不后退。
    fn advance_to(&self, ms: u64) {
        self.with(|c| c.now_ms = c.now_ms.max(ms));
    }

    /// 注册一个定时器：取（脚本可见的定时器 id, 全局排队序号）。
    fn take_timer_id(&self) -> (u64, u64) {
        self.with(|c| {
            let id = c.next_timer_id;
            c.next_timer_id += 1;
            let seq = c.next_seq;
            c.next_seq += 1;
            (id, seq)
        })
    }

    /// 排一个非定时器任务（`postMessage` 的消息任务）：只取全局排队序号。
    fn take_seq(&self) -> u64 {
        self.with(|c| {
            let seq = c.next_seq;
            c.next_seq += 1;
            seq
        })
    }

    /// mulberry32（纯 32 位整数运算加一次除以 2³²，各平台逐位相同）。
    fn next_random(&self) -> f64 {
        self.with(|c| {
            c.random_state = c.random_state.wrapping_add(0x6d2b_79f5);
            let mut t = c.random_state;
            t = (t ^ (t >> 15)).wrapping_mul(t | 1);
            t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
            f64::from(t ^ (t >> 14)) / 4_294_967_296.0
        })
    }
}

/// 文档里一个连入文档的 `<iframe>` 元素（按树序列出，供宿主创建子框架）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameElement {
    /// 节点句柄（[`ScriptSession::dispatch_load`] 用它在元素上派发 `load`）。
    pub handle: u64,
    pub srcdoc: Option<String>,
    pub src: Option<String>,
    pub sandbox: Option<String>,
    /// `loading` 属性（延迟加载，见 `fl_engine::subframe::lazy_load_deferred`）。
    pub loading: Option<String>,
}

/// [`ScriptSession::run_pending_external`] 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingScript {
    /// 没有排队的动态外链脚本。
    None,
    /// 执行了一个。
    Ran,
    /// 有排队的脚本，但本次结算的外链脚本数已到上限：记一条错误，结算停止。
    Blocked,
}

/// 共用一个时钟的一组框架（[`settle_frames`] 的宿主）。
pub trait FrameSet {
    /// 框架数（结算过程中可以增加：定时器回调插入的子框架加载后加入）。
    fn len(&self) -> usize;
    /// 是否没有框架。
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// 第 `index` 个框架的会话。
    fn session(&mut self, index: usize) -> &mut ScriptSession;
    /// 第 `index` 个框架执行完一个任务（定时器回调或外链脚本）之后调用：宿主据此加载新插入的子框架。
    fn after_task(&mut self, index: usize) -> Result<(), String>;
}

/// 在共用 `clock` 的全部框架之间结算一次，语义与单个会话的 `settle_timers` 相同（同一个 [`settle`]，
/// `docs/interaction-steps.md`「结算」）：先执行各框架排队的动态外链脚本；再按（到期时刻, 全局排队序号）
/// 逐个触发到期时刻不晚于「本次结算起点 + `settle_max_ms`」的定时器，时钟跳到该时刻；没有这样的定时器、
/// 或已触发 `settle_max_steps` 个即进入静止阶段。上限对整组框架、整次结算的各轮累计。返回触发的回调数。
pub fn settle_frames(
    frames: &mut dyn FrameSet,
    clock: &SharedClock,
    config: &ScriptConfig,
) -> Result<usize, String> {
    let deadline = clock.now_ms().saturating_add(config.settle_max_ms);
    settle(
        &mut FrameTasks { frames, clock },
        deadline,
        SettleLimits::of(config),
    )
}

fn frame_clock(config: &ScriptConfig) -> Result<Option<SharedClock>, String> {
    if !config.realtime {
        return Ok(None);
    }
    if config.host_driven != config.clock.is_some() {
        return Err("多文档实时会话需要宿主提供共用时钟".into());
    }
    Ok(config.clock.clone())
}

fn frame_deadline(clock: &SharedClock, elapsed: u64) -> Result<u64, String> {
    let deadline = VIRTUAL_EPOCH_MS.saturating_add(elapsed);
    if deadline < clock.now_ms() || elapsed > MAX_FRAME_MS {
        return Err("帧时间越界或回退".into());
    }
    Ok(deadline)
}

fn wakeup(elapsed: u64, active: bool, timer: Option<(u64, u64)>) -> Option<u64> {
    if active {
        Some(elapsed + 1)
    } else {
        timer.map(|(at, _)| at.saturating_sub(VIRTUAL_EPOCH_MS).max(elapsed + 1))
    }
}

/// 在同一时间轴上推进同源框架。共享整帧的任务预算，先跨窗口按排队顺序处理到期任务，
/// 再在同一时刻采样动画。导航可能替换上下文，最后统一查询仍然活跃的文档。
pub fn advance_frames(
    frames: &mut dyn FrameSet,
    clock: &SharedClock,
    config: &ScriptConfig,
    elapsed: u64,
) -> Result<Option<u64>, String> {
    let deadline = frame_deadline(clock, elapsed)?;
    let mut host = FrameTasks { frames, clock };
    host.check_clocks(0)?;
    let mut counts = SettleCounts::default();
    if fire_due_timers(&mut host, deadline, SettleLimits::of(config), &mut counts)? {
        return Err("单帧脚本超过预算".into());
    }
    for i in 0..host.frame_count() {
        if host.next_timer(i, deadline)?.is_some() {
            return Err("单帧任务超过预算".into());
        }
    }
    clock.advance_to(deadline);
    let mut active = false;
    let mut i = 0;
    while i < host.frame_count() {
        active |= host.frames.session(i).frame_flag(Request::SampleFrame)?;
        host.after_task(i)?;
        i += 1;
    }
    let mut timer = None;
    for i in 0..host.frame_count() {
        active |= host.frames.session(i).frame_flag(Request::PendingFrame)?;
        if let Some(due) = host.next_timer(i, u64::MAX)? {
            timer = Some(timer.map_or(due, |prev| due.min(prev)));
        }
    }
    Ok(wakeup(elapsed, active, timer))
}

/// 一次结算的次数上限（取自 [`ScriptConfig`]）。
#[derive(Debug, Clone, Copy)]
struct SettleLimits {
    /// `settle_max_steps`：定时器回调数。
    max_steps: usize,
    /// `settle_max_scripts`：动态外链脚本数。
    max_scripts: usize,
}

impl SettleLimits {
    fn of(config: &ScriptConfig) -> Self {
        Self {
            max_steps: config.settle_max_steps,
            max_scripts: config.settle_max_scripts,
        }
    }
}

/// 一次结算里已触发的定时器回调数与已执行的动态外链脚本数（分别对照 `settle_max_steps` /
/// `settle_max_scripts`）。
#[derive(Debug, Default, Clone, Copy)]
struct SettleCounts {
    fired: usize,
    scripts: usize,
}

/// 结算时执行任务的一方：单个会话的工作线程（[`Worker`]，`ScriptSession::settle_timers`）或共用时钟的
/// 一组框架（[`settle_frames`]）。两者走同一个 [`fire_due_timers`]，只在「怎样执行一个任务」上不同。
/// `index` 是框架下标；单个会话只有下标 0。
trait TaskHost {
    /// 框架数（结算中可以增加）。
    fn frame_count(&self) -> usize;
    /// 会话是否已作废（墙钟 / 执行步耗尽）；作废时返回致命错误。
    fn check_live(&self) -> Result<(), String>;
    /// 执行第 `index` 个框架排队的一个动态外链脚本（`allowed` 为假时只记错误、不执行）。
    fn run_pending_external(
        &mut self,
        index: usize,
        allowed: bool,
    ) -> Result<PendingScript, String>;
    /// 第 `index` 个框架里到期时刻不晚于 `deadline` 的最早定时器（到期时刻, 全局排队序号）。
    fn next_timer(&mut self, index: usize, deadline: u64) -> Result<Option<(u64, u64)>, String>;
    /// 把时钟推进到 `at` 并触发第 `index` 个框架的定时器 `id`。
    fn fire_timer(&mut self, index: usize, at: u64, id: u64) -> Result<(), String>;
    /// 第 `index` 个框架执行完一个任务之后（宿主据此加载新插入的子框架）。
    fn after_task(&mut self, index: usize) -> Result<(), String>;
    /// 第 `index` 个框架的静止阶段（[`ScriptSession::rest`]）：返回这期间页面是否有变化。
    fn rest(&mut self, index: usize) -> Result<bool, String>;
    /// 结算失败（静止阶段轮数用尽）记一条脚本错误，记在主框架上。
    fn report(&mut self, message: String) -> Result<(), String>;
}

/// [`settle_frames`] 的 [`TaskHost`]：每个框架经自己的会话执行任务，时钟由宿主推进。
struct FrameTasks<'a> {
    frames: &'a mut dyn FrameSet,
    clock: &'a SharedClock,
}

impl FrameTasks<'_> {
    fn check_clocks(&mut self, start: usize) -> Result<(), String> {
        for i in start..self.frames.len() {
            if !self
                .frames
                .session(i)
                .frame_clock
                .as_ref()
                .is_some_and(|c| Arc::ptr_eq(&c.0, &self.clock.0))
            {
                return Err("文档未加入同一实时帧时钟".into());
            }
        }
        Ok(())
    }
}

impl TaskHost for FrameTasks<'_> {
    fn frame_count(&self) -> usize {
        self.frames.len()
    }

    fn check_live(&self) -> Result<(), String> {
        // 每个会话调用自己检查工作线程是否作废（`ScriptSession::call`）。
        Ok(())
    }

    fn run_pending_external(
        &mut self,
        index: usize,
        allowed: bool,
    ) -> Result<PendingScript, String> {
        self.frames.session(index).run_pending_external(allowed)
    }

    fn next_timer(&mut self, index: usize, deadline: u64) -> Result<Option<(u64, u64)>, String> {
        self.frames.session(index).next_timer(deadline)
    }

    fn fire_timer(&mut self, index: usize, at: u64, id: u64) -> Result<(), String> {
        self.clock.advance_to(at);
        self.frames.session(index).fire_timer(id)
    }

    fn after_task(&mut self, index: usize) -> Result<(), String> {
        let before = self.frames.len();
        let live = self.frames.session(index).frame_clock.is_some();
        self.frames.after_task(index)?;
        if live {
            self.check_clocks(before)?;
        }
        Ok(())
    }

    fn rest(&mut self, index: usize) -> Result<bool, String> {
        self.frames.session(index).rest()
    }

    fn report(&mut self, message: String) -> Result<(), String> {
        self.frames.session(0).report_error(message)
    }
}

/// 一次结算（引擎与参考端 `settleScriptClock` 的共同语义，`docs/interaction-steps.md`「结算」）：
/// 每一轮先 [`fire_due_timers`]，再进入静止阶段——各框架播完有限动画、派发动画事件（[`TaskHost::rest`]）；
/// 静止阶段里页面有变化（DOM 变动、新动画、新的外链脚本、未达次数上限时截止前仍有到期的定时器），就再来
/// 一轮，最多 [`crate::anim::REST_MAX_ROUNDS`] 轮，仍未静止记一条错误（参考端判失败）。截止时刻与次数上限
/// 在各轮间共用。外链脚本超过上限时直接结束（错误已记，与参考端判失败一致）。返回触发的回调数。
fn settle(host: &mut dyn TaskHost, deadline: u64, limits: SettleLimits) -> Result<usize, String> {
    let mut counts = SettleCounts::default();
    for _ in 0..crate::anim::REST_MAX_ROUNDS {
        if fire_due_timers(host, deadline, limits, &mut counts)? {
            return Ok(counts.fired);
        }
        let capped = counts.fired >= limits.max_steps;
        if !rest_phase(host, deadline, capped)? {
            return Ok(counts.fired);
        }
    }
    host.report(format!(
        "结算后页面在 {} 轮内仍未静止（动画结束事件等持续改动页面）",
        crate::anim::REST_MAX_ROUNDS
    ))?;
    Ok(counts.fired)
}

/// 结算的静止阶段：逐个框架做 [`TaskHost::rest`]（之后照常加载新插入的子框架），再看截止前是否还有到期的
/// 定时器（`capped` 时不算：已达次数上限，就地取样）。返回页面是否有变化（要不要再来一轮）。
fn rest_phase(host: &mut dyn TaskHost, deadline: u64, capped: bool) -> Result<bool, String> {
    let mut changed = false;
    let mut index = 0;
    while index < host.frame_count() {
        changed |= host.rest(index)?;
        host.after_task(index)?;
        index += 1;
    }
    if !capped {
        for index in 0..host.frame_count() {
            changed |= host.next_timer(index, deadline)?.is_some();
        }
    }
    Ok(changed)
}

/// 按（到期时刻, 全局排队序号）触发截止前到期的定时器，直到没有到期的或达到次数上限。
/// 动态插入的外链脚本按「异步脚本」语义在下一个任务执行，先于推进虚拟时钟；与浏览器一致，脚本加载执行
/// 不是定时器回调，不计入 `settle_max_steps`，达到上限后也照常执行。互相插入的脚本链由
/// `settle_max_scripts` 确定地截停：超出即记错误并返回 `true`（本次结算终止）。
fn fire_due_timers(
    host: &mut dyn TaskHost,
    deadline: u64,
    limits: SettleLimits,
    counts: &mut SettleCounts,
) -> Result<bool, String> {
    'settle: loop {
        host.check_live()?;
        for index in 0..host.frame_count() {
            let allowed = counts.scripts < limits.max_scripts;
            match host.run_pending_external(index, allowed)? {
                PendingScript::None => {}
                PendingScript::Ran => {
                    counts.scripts += 1;
                    host.after_task(index)?;
                    continue 'settle;
                }
                PendingScript::Blocked => return Ok(true),
            }
        }
        if counts.fired >= limits.max_steps {
            return Ok(false);
        }
        let mut earliest: Option<(u64, u64, usize)> = None;
        for index in 0..host.frame_count() {
            if let Some((at, id)) = host.next_timer(index, deadline)? {
                if earliest.is_none_or(|(a, i, _)| (at, id) < (a, i)) {
                    earliest = Some((at, id, index));
                }
            }
        }
        let Some((at, id, index)) = earliest else {
            return Ok(false);
        };
        host.fire_timer(index, at, id)?;
        counts.fired += 1;
        host.after_task(index)?;
    }
}

/// 当前窗口的 Console 汇总。宿主仅能得到固定名称、计数、层级及虚拟计时，
/// 页面输出的文字、对象和标签留在沙箱内。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConsoleReport {
    pub messages: BTreeMap<&'static str, usize>,
    pub max_group_depth: usize,
    pub max_timer_ms: u64,
}

/// 一次文档脚本运行的结果：脚本 / 监听器 / 定时器报出的错误（不中断后续脚本，与浏览器一致）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptReport {
    /// 顶层脚本异常中能按调用点定位的候选缺口。键限内置 API 名，无法识别的异常仍保留在 errors。
    pub dom_gaps: BTreeMap<&'static str, usize>,
    /// 脚本加载期间，未获宿主激活或来源不支持的媒体播放请求数。
    pub media_denied: usize,
    /// 按发生顺序记录的错误文本。
    pub errors: Vec<String>,
}

/// 新建会话失败的原因。宿主据此降级（`docs/script-engine.md` §4「降级策略」）：
/// 两种失败都按**无脚本**渲染原始 HTML（等同浏览器禁用 JavaScript），并把这次渲染标记为降级；
/// 区别只在于 [`Self::Saturated`] 是进程级的暂时状态，名额归还后新建会话自动恢复，不需要重启进程。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    /// 进程内被丢弃且仍在运行的工作线程达到 [`MAX_ABANDONED_WORKERS`]：本进程暂不运行新脚本。
    /// 被丢弃的线程退出时（下一个检查点看到取消标志）名额归还，[`scripts_available`] 随之恢复。
    Saturated {
        /// 拒绝时被丢弃且仍在运行的线程数。
        abandoned: usize,
    },
    /// 会话级失败：文档超出配额、初始化超时或耗尽预算、工作线程无法启动等。
    Failed(String),
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Saturated { abandoned } => write!(
                f,
                "已有 {abandoned} 个被丢弃的脚本工作线程仍在运行（上限 {MAX_ABANDONED_WORKERS}），拒绝新建会话"
            ),
            Self::Failed(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for SessionError {}

impl From<SessionError> for String {
    fn from(e: SessionError) -> Self {
        e.to_string()
    }
}

/// 当前进程能否新建脚本会话（被丢弃线程未达上限）。宿主可在排版前先查，名额已满时直接走无脚本渲染。
pub fn scripts_available() -> bool {
    abandoned_worker_count() < MAX_ABANDONED_WORKERS
}

/// 宿主等待工作线程应答：执行墙钟时按上限加宽限限时等待；不执行墙钟时一直等到应答或线程退出
/// （工作线程此时只受确定性的执行步预算约束，必然返回）。
fn wait_reply<T>(
    rx: &mpsc::Receiver<T>,
    limit: Option<Duration>,
) -> Result<T, mpsc::RecvTimeoutError> {
    match limit {
        Some(limit) => rx.recv_timeout(limit + HOST_WAIT_GRACE),
        None => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
    }
}

/// 绑定单篇词典 HTML 文档的沙箱脚本执行会话（宿主侧句柄，可跨线程移动）。
pub struct ScriptSession {
    // 仅由宿主按整页推进的实时会话持有，用于验证一组会话共用同一条时间线。
    frame_clock: Option<SharedClock>,
    requests: Option<mpsc::Sender<Envelope>>,
    /// 只有主框架（[`Self::new`] 建立的会话）持有工作线程；子框架会话（[`Self::open_frame`]）
    /// 与它共用同一个线程与 QuickJS `Runtime`。
    worker: Option<thread::JoinHandle<()>>,
    cancel: Arc<AtomicBool>,
    life: Arc<AtomicU8>,
    dead: Option<String>,
    /// 执行墙钟时的每次调用上限；`None` 表示不执行墙钟（不限时等待）。
    call_time_limit: Option<Duration>,
    /// 本会话在工作线程里的 realm 编号（主框架为 0）。
    realm: usize,
}

impl Drop for ScriptSession {
    fn drop(&mut self) {
        let Some(requests) = self.requests.take() else {
            return;
        };
        if self.worker.is_none() {
            // 子框架句柄：只放下自己的发送端，线程由主框架会话关闭。
            return;
        }
        self.cancel.store(true, Ordering::Relaxed);
        // 子框架会话可能还持有发送端，通道不会因主框架放手而断开：显式请求线程退出。
        let (reply, _) = mpsc::channel();
        let _ = requests.send((self.realm, Request::Shutdown, reply));
        drop(requests);
        // 已超时作废的线程不等待（detach）。
        if self.dead.is_none() && self.life.load(Ordering::SeqCst) != WORKER_ABANDONED {
            if let Some(handle) = self.worker.take() {
                let _ = handle.join();
            }
        }
    }
}

impl ScriptSession {
    /// 解析 HTML5 文档并在专属工作线程中初始化沙箱 QuickJS 运行时与 DOM 子集。
    ///
    /// 已被丢弃且仍在运行的工作线程达到 [`MAX_ABANDONED_WORKERS`] 时拒绝新建会话。
    /// 错误文本同 [`Self::try_new`]；需要区分降级原因的宿主用 `try_new`。
    pub fn new(html: &str, config: ScriptConfig) -> Result<Self, String> {
        Self::try_new(html, config).map_err(String::from)
    }

    /// 同 [`Self::new`]，失败时给出可供宿主选择降级方式的 [`SessionError`]。
    ///
    /// 名额已满返回 [`SessionError::Saturated`]（这里只是准入检查；名额在真正丢弃线程时原子预占，
    /// 见 [`Self::abandon`]，所以并发新建、并发超时都不会让计数越过上限）。
    pub fn try_new(html: &str, config: ScriptConfig) -> Result<Self, SessionError> {
        let frame_clock = frame_clock(&config).map_err(SessionError::Failed)?;
        let abandoned = abandoned_worker_count();
        if abandoned >= MAX_ABANDONED_WORKERS {
            return Err(SessionError::Saturated { abandoned });
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let life = Arc::new(AtomicU8::new(WORKER_RUNNING));
        let worker_life = Arc::clone(&life);
        let (req_tx, req_rx) = mpsc::channel::<Envelope>();
        let (init_tx, init_rx) = mpsc::channel::<Result<(), String>>();
        let html_owned = html.to_owned();
        let worker_cancel = Arc::clone(&cancel);
        let worker_config = config.clone();
        let handle = thread::Builder::new()
            .name("fl_script-worker".to_owned())
            .stack_size(config.worker_stack_size)
            .spawn(move || {
                let _exit = WorkerExitGuard(worker_life);
                worker_main(html_owned, worker_config, worker_cancel, init_tx, req_rx);
            })
            .map_err(|e| SessionError::Failed(format!("无法启动脚本工作线程：{e}")))?;

        let mut session = Self {
            requests: Some(req_tx),
            frame_clock,
            worker: Some(handle),
            cancel,
            life,
            dead: None,
            call_time_limit: config
                .enforce_call_time_limit
                .then_some(config.call_time_limit),
            realm: 0,
        };
        match wait_reply(&init_rx, session.call_time_limit) {
            Ok(Ok(())) => Ok(session),
            Ok(Err(e)) => {
                session.dead = Some(e.clone());
                Err(SessionError::Failed(e))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let msg = session.abandon("初始化");
                Err(SessionError::Failed(msg))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                session.dead = Some("脚本工作线程异常退出".to_owned());
                Err(SessionError::Failed("脚本工作线程异常退出".to_owned()))
            }
        }
    }

    /// 在本会话的工作线程（同一个 QuickJS `Runtime`）里为 `owner` 元素（本文档里的 `<iframe>`，
    /// 见 [`FrameElement::handle`]）建立嵌套浏览上下文：新的 realm 有自己的全局对象、DOM 与垫片，
    /// 同源的框架之间经 `contentWindow` / `parent` 直接交换对象，跨源只能经跨源窗口代理与
    /// `postMessage`（HTML「类源窗口代理集群」：同一页面的框架共用一个 JS 堆）。`config` 的执行
    /// 预算与堆上限以主框架为准（共用同一个运行时）。
    pub fn open_frame(
        &mut self,
        owner: u64,
        html: &str,
        config: ScriptConfig,
        origin: OriginPolicy,
    ) -> Result<ScriptSession, String> {
        let call_time_limit = config
            .enforce_call_time_limit
            .then_some(config.call_time_limit);
        let frame_clock = frame_clock(&config)?;
        let request = Request::OpenRealm {
            owner,
            html: html.to_owned(),
            config: Box::new(config),
            origin,
        };
        let realm = match self.call(request)? {
            Reply::Realm(result) => result?,
            _ => return Err("脚本工作线程返回了意外结果".to_owned()),
        };
        Ok(ScriptSession {
            requests: self.requests.clone(),
            frame_clock,
            worker: None,
            cancel: Arc::clone(&self.cancel),
            life: Arc::clone(&self.life),
            dead: None,
            call_time_limit,
            realm,
        })
    }

    /// 按文档顺序执行所有 `<script>`（含本地沙箱 `<script src>`），随后派发
    /// `DOMContentLoaded`、`load` 并结算虚拟定时器。
    ///
    /// 单个脚本报错 / 找不到 `src` 不会中断后续脚本与生命周期事件，错误收集在返回的
    /// [`ScriptReport`] 里；只有会话级失败（超时、执行步预算耗尽）才返回 `Err`。
    pub fn run_document_scripts(&mut self) -> Result<ScriptReport, String> {
        match self.call(Request::RunDocumentScripts)? {
            Reply::Report(r) => Ok(r),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 在沙箱内执行一段 JS 代码，返回结果的字符串形式；JS 异常以 `Err` 返回。
    pub fn eval_script(&mut self, code: &str) -> Result<String, String> {
        match self.call(Request::Eval(code.to_owned()))? {
            Reply::Text(Ok(s)) => Ok(s),
            Reply::Text(Err(e)) => Err(e),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 模拟用户点击匹配 CSS 选择器的首个元素（匹配在 Rust 侧完成，脚本无法篡改），
    /// 并结算点击触发的异步回调 / 动画定时器。只有这条路径能产生 [`HostAction`]。
    pub fn click(&mut self, selector: &str) -> Result<bool, String> {
        match self.call(Request::Click(selector.to_owned()))? {
            Reply::Bool(Ok(b)) => Ok(b),
            Reply::Bool(Err(e)) => Err(e),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 提交控件最终值，派发 input 和 change。输入不授予用户点击权限。
    pub fn set_value(&mut self, selector: &str, value: &str) -> Result<bool, String> {
        match self.call(Request::SetValue(selector.to_owned(), value.to_owned()))? {
            Reply::Bool(result) => result,
            _ => Err("脚本会话协议错误".into()),
        }
    }

    /// 在下次脚本任务前更新宿主布局环境，避免纯视口变化复用旧 DOM 代的几何。
    pub fn sync_layout(
        &mut self,
        provider: Arc<dyn crate::layout_bridge::LayoutProvider>,
        dpr: f64,
    ) -> Result<(), String> {
        if !dpr.is_finite() || dpr <= 0. {
            return Err("像素比无效".into());
        }
        match self.call(Request::SyncLayout(provider, dpr))? {
            Reply::Count(_) => Ok(()),
            _ => Err("脚本会话协议错误".into()),
        }
    }

    /// 同步已绘制视口。供没有同步排版提供者的宿主使用，不产生滚动事件。
    pub fn sync_viewport(
        &mut self,
        size: [f64; 2],
        range: [[f64; 2]; 2],
        offset: [f64; 2],
    ) -> Result<(), String> {
        if !size.iter().all(|s| s.is_finite() && *s > 0.)
            || !range
                .iter()
                .zip(offset)
                .all(|([min, max], v)| min.is_finite() && max.is_finite() && *min <= v && v <= *max)
        {
            return Err("视口参数无效".into());
        }
        match self.call(Request::SyncViewport {
            size,
            range,
            offset,
        })? {
            Reply::Count(_) => Ok(()),
            _ => Err("脚本会话协议错误".into()),
        }
    }

    /// 由宿主驱动视口滚动。复用 CSSOM 的夹取、失效与滚动事件调度。
    pub fn scroll_to(&mut self, offset: [f64; 2]) -> Result<(), String> {
        if !offset.iter().all(|v| v.is_finite()) {
            return Err("滚动坐标无效".into());
        }
        match self.call(Request::ScrollTo(offset, None))? {
            Reply::Count(_) => Ok(()),
            _ => Err("脚本会话协议错误".into()),
        }
    }

    /// 已发布画面收到宿主滚动输入。调用方须刚用 sync_viewport 同步同一版本，
    /// 并从该版本的根元素取得 scroll-behavior。回调、计时器和脚本读取均照常执行。
    pub fn scroll_rendered(&mut self, offset: [f64; 2], smooth: bool) -> Result<(), String> {
        if !offset.iter().all(|v| v.is_finite()) {
            return Err("滚动坐标无效".into());
        }
        match self.call(Request::ScrollTo(offset, Some(smooth)))? {
            Reply::Count(_) => Ok(()),
            _ => Err("脚本会话协议错误".into()),
        }
    }

    /// 宿主先按当前帧命中、授权并计算滚动链。同一窗口的目标在执行前统一验证。
    pub fn scroll_input(
        &mut self,
        changes: Vec<crate::scroll_view::UserScroll>,
    ) -> Result<(), String> {
        match self.call(Request::ScrollInput(changes))? {
            Reply::Count(_) => Ok(()),
            _ => Err("脚本会话协议错误".into()),
        }
    }

    /// 读取并验证加载后 DOM 里的交互声明。使用同一解析器计算预期步数和回放动作。
    pub fn step_count(&mut self) -> Result<usize, String> {
        match self.call(Request::StepCount)? {
            Reply::StepCount(result) => result,
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 回放语料中声明的前 count 步。共享一次调用的预算，声明点击不能触发宿主协议。
    pub fn run_steps(&mut self, count: usize) -> Result<(), String> {
        match self.call(Request::Steps(count))? {
            Reply::Bool(result) => result.map(|_| ()),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 执行第 `index` 步（从 0 起）声明的交互，不结算（[`ScriptConfig::host_driven`]）。
    /// 选择器未命中、元素类型不符等步骤错误以内层 `Err` 返回。
    pub fn run_step(&mut self, index: usize) -> Result<Result<(), String>, String> {
        match self.call(Request::Step(index))? {
            Reply::Bool(result) => Ok(result.map(|_| ())),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 派发 window 的 `load`（[`ScriptConfig::host_driven`]：子框架都加载完之后由宿主调用）。
    pub fn fire_load(&mut self) -> Result<(), String> {
        match self.call(Request::FireLoad)? {
            Reply::Count(_) => Ok(()),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 更新布局提供者之后派发视口事件，不取得用户激活。
    pub fn fire_viewport(&mut self, resized: bool) -> Result<(), String> {
        match self.call(Request::ViewportChange(resized))? {
            Reply::Count(_) => Ok(()),
            _ => Err("脚本会话协议错误".into()),
        }
    }

    /// 按树序列出连入文档的 `<iframe>` 元素。
    pub fn frame_elements(&mut self) -> Result<Vec<FrameElement>, String> {
        Ok(self
            .frame_navigations()?
            .into_iter()
            .map(|(el, _)| el)
            .collect())
    }

    /// 元素及其当前导航序号。句柄标识 DOM 节点，序号标识它本次承载的文档。
    /// 序号仅在本会话内比较，不得跨会话传递或用作权限凭证。
    pub fn frame_navigations(&mut self) -> Result<Vec<(FrameElement, u64)>, String> {
        match self.call(Request::Frames)? {
            Reply::Frames(frames) => Ok(frames),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 在句柄所指的元素上派发不冒泡的 `load`（子框架加载完成）。句柄已失效时什么都不做。
    pub fn dispatch_load(&mut self, handle: u64) -> Result<(), String> {
        self.frame_load(handle, None)
    }

    /// 导航期间子脚本可能再次改写父文档。仅让本次导航的承载元素收到 load。
    pub fn dispatch_frame_load(&mut self, handle: u64, revision: u64) -> Result<(), String> {
        self.frame_load(handle, Some(revision))
    }

    fn frame_load(&mut self, handle: u64, revision: Option<u64>) -> Result<(), String> {
        match self.call(Request::DispatchLoad(handle, revision))? {
            Reply::Count(_) => Ok(()),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 到期时刻不晚于 `deadline_ms` 的最早定时器（到期时刻, 全局排队序号）。
    pub fn next_timer(&mut self, deadline_ms: u64) -> Result<Option<(u64, u64)>, String> {
        match self.call(Request::NextTimer(deadline_ms))? {
            Reply::Timer(t) => Ok(t),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 触发一个定时器（时钟已由宿主推进到它的到期时刻）：一次性的移出队列，周期性的按当前时刻重排。
    pub fn fire_timer(&mut self, id: u64) -> Result<(), String> {
        match self.call(Request::FireTimer(id))? {
            Reply::Count(_) => Ok(()),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 执行一个排队的动态外链脚本；`allowed` 为假（本次结算已达上限）且有排队脚本时记错误并返回
    /// [`PendingScript::Blocked`]。
    pub fn run_pending_external(&mut self, allowed: bool) -> Result<PendingScript, String> {
        match self.call(Request::PendingExternal(allowed))? {
            Reply::Pending(p) => Ok(p),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 结算的静止阶段（[`settle_frames`] 对每个框架调用）：做一次样式变更事件，把有限动画播完
    /// （`finish()`，兑现 `finished`），再派发排队的动画事件。返回这期间页面是否有变化：DOM 变动、
    /// 出现了新动画，或有新排队的动态外链脚本。
    pub fn rest(&mut self) -> Result<bool, String> {
        match self.call(Request::Rest)? {
            Reply::Bool(Ok(changed)) => Ok(changed),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 记一条脚本错误（宿主驱动的结算失败时由 [`settle_frames`] 记在主框架上）。
    pub fn report_error(&mut self, message: String) -> Result<(), String> {
        match self.call(Request::ReportError(message))? {
            Reply::Count(_) => Ok(()),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 推进虚拟时钟以确定性结算待执行的 `setTimeout` / `requestAnimationFrame` / 动画。
    pub fn settle_timers(&mut self) -> Result<usize, String> {
        match self.call(Request::Settle)? {
            Reply::Count(n) => Ok(n),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    fn frame_flag(&mut self, request: Request) -> Result<bool, String> {
        match self.call(request)? {
            Reply::Bool(result) => result,
            _ => Err("脚本会话协议错误".into()),
        }
    }

    /// 推进到加载后的绝对毫秒数，返回下一次需唤醒的毫秒数。空闲返回 None。
    pub fn advance_frame(&mut self, elapsed_ms: u64) -> Result<Option<u64>, String> {
        if self.frame_clock.is_some() {
            return Err("共享时钟必须整页推进".into());
        }
        match self.call(Request::AdvanceFrame(elapsed_ms))? {
            Reply::NextFrame(result) => result,
            _ => Err("脚本会话协议错误".into()),
        }
    }

    /// 导出脚本执行后的完整 HTML 文档字符串。
    pub fn serialize_html(&mut self) -> Result<String, String> {
        self.serialize_snapshot()
            .map(crate::dom::SerializedDocument::into_html)
    }

    /// 与 serialize_html 使用同一次快照，可逐字节检验是否仅视口位置改变。
    pub fn serialize_snapshot(&mut self) -> Result<crate::dom::SerializedDocument, String> {
        match self.call(Request::Serialize)? {
            Reply::Html(s) => Ok(s),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 取当前 DOM 树快照做只读检查。
    pub fn with_dom<R>(&mut self, f: impl FnOnce(&ScriptDom) -> R) -> Result<R, String> {
        match self.call(Request::Snapshot)? {
            Reply::Dom(dom) => Ok(f(&dom)),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 读取用户点击期间捕获的宿主协议动作（`entry://`、`sound://`）。
    pub fn host_actions(&mut self) -> Result<Vec<HostAction>, String> {
        match self.call(Request::HostActions { take: false })? {
            Reply::Actions(a) => Ok(a),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 清空并返回已记录的宿主协议动作。
    pub fn take_host_actions(&mut self) -> Result<Vec<HostAction>, String> {
        match self.call(Request::HostActions { take: true })? {
            Reply::Actions(a) => Ok(a),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 清空并返回自上次读取以来脚本 / 监听器 / 定时器报出的错误。
    pub fn take_script_errors(&mut self) -> Result<Vec<String>, String> {
        match self.call(Request::TakeErrors)? {
            Reply::Errors(e) => Ok(e),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 取走本窗口自上次读取以来的 Console 汇总。记录日志不会将会话判为脚本失败。
    pub fn take_console_report(&mut self) -> Result<ConsoleReport, String> {
        match self.call(Request::TakeConsole)? {
            Reply::Console(report) => Ok(report),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 会话是否已因超时 / 执行步预算耗尽 / 工作线程退出而作废。
    pub fn is_dead(&self) -> bool {
        self.dead.is_some()
    }

    /// 观察工作线程是否已退出（会话被丢弃 / 作废之后仍可查询）。
    pub fn worker_monitor(&self) -> WorkerMonitor {
        WorkerMonitor(Arc::clone(&self.life))
    }

    /// 会话至今已消耗的执行步（[`ScriptConfig::instruction_budget`] 减去剩余）。只取决于输入，
    /// 与机器快慢无关：宿主可据此观察脚本的开销，测试用它代替墙钟断言「工作量有界」。
    /// JS 侧按中断回调粒度（1000 步）结算，Rust 侧按 1024 步粒度结算。
    pub fn steps_used(&mut self) -> Result<u64, String> {
        match self.call(Request::StepsUsed)? {
            Reply::Steps(n) => Ok(n),
            _ => Err("脚本会话协议错误".to_owned()),
        }
    }

    fn call(&mut self, request: Request) -> Result<Reply, String> {
        if let Some(reason) = &self.dead {
            return Err(format!("脚本会话已作废：{reason}"));
        }
        if self.life.load(Ordering::SeqCst) == WORKER_ABANDONED {
            // 同一线程上的另一个框架会话已超时丢弃了线程。
            self.dead = Some("同一页面的脚本工作线程已被丢弃".to_owned());
            return Err("脚本会话已作废：同一页面的脚本工作线程已被丢弃".to_owned());
        }
        let Some(requests) = &self.requests else {
            return Err("脚本会话已关闭".to_owned());
        };
        let (reply_tx, reply_rx) = mpsc::channel();
        if requests.send((self.realm, request, reply_tx)).is_err() {
            self.dead = Some("脚本工作线程已退出".to_owned());
            return Err("脚本工作线程已退出".to_owned());
        }
        match wait_reply(&reply_rx, self.call_time_limit) {
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(fatal)) => {
                self.dead = Some(fatal.clone());
                Err(fatal)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => Err(self.abandon("调用")),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.dead = Some("脚本工作线程异常退出".to_owned());
                Err("脚本工作线程异常退出".to_owned())
            }
        }
    }

    /// 宿主侧超时：通知工作线程取消并丢弃它（不 join），会话作废。
    ///
    /// 丢弃前原子预占一个名额（[`try_reserve_abandon_slot`]）。名额已满时先等工作线程按取消标志
    /// 自行退出（至多 [`FULL_SLOTS_EXIT_WAIT`]；BigInt 等引擎内运算的中断延迟已有上界，正常情况
    /// 下毫秒级退出），退出了就不占名额；仍未退出（卡在不检查取消的路径里）才超额计入，此后
    /// [`Self::new`] 一直拒绝，直到计数回落。
    fn abandon(&mut self, what: &str) -> String {
        self.cancel.store(true, Ordering::Relaxed);
        self.requests.take();
        let handle = self.worker.take();
        let counted = if try_reserve_abandon_slot() {
            true
        } else if handle.is_some_and(|h| wait_for_worker_exit(h, FULL_SLOTS_EXIT_WAIT)) {
            false
        } else {
            ABANDONED_WORKERS.fetch_add(1, Ordering::SeqCst);
            true
        };
        // 线程仍在运行时计入「被丢弃」，它退出时（WorkerExitGuard）归还。先计数后标记，
        // 保证退出方看到「已丢弃」时计数已经加上；线程恰好已结束则撤销。
        if counted
            && self
                .life
                .compare_exchange(
                    WORKER_RUNNING,
                    WORKER_ABANDONED,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                )
                .is_err()
        {
            ABANDONED_WORKERS.fetch_sub(1, Ordering::SeqCst);
        }
        let msg = format!(
            "脚本{what}超过墙钟上限 {} ms，会话已作废",
            self.call_time_limit.map_or(0, |d| d.as_millis())
        );
        self.dead = Some(msg.clone());
        msg
    }
}

enum Request {
    Eval(String),
    RunDocumentScripts,
    Click(String),
    SetValue(String, String),
    SyncLayout(Arc<dyn crate::layout_bridge::LayoutProvider>, f64),
    SyncViewport {
        size: [f64; 2],
        range: [[f64; 2]; 2],
        offset: [f64; 2],
    },
    ScrollInput(Vec<crate::scroll_view::UserScroll>),
    ScrollTo([f64; 2], Option<bool>),
    Steps(usize),
    Step(usize),
    StepCount,
    Settle,
    AdvanceFrame(u64),
    SampleFrame,
    PendingFrame,
    FireLoad,
    ViewportChange(bool),
    Frames,
    DispatchLoad(u64, Option<u64>),
    NextTimer(u64),
    FireTimer(u64),
    PendingExternal(bool),
    /// 结算的静止阶段（[`ScriptSession::rest`]）。
    Rest,
    /// 记一条脚本错误（[`ScriptSession::report_error`]）。
    ReportError(String),
    /// 在同一运行时里为子框架建立新的 realm（[`ScriptSession::open_frame`]）。
    OpenRealm {
        owner: u64,
        html: String,
        config: Box<ScriptConfig>,
        origin: OriginPolicy,
    },
    /// 主框架会话析构：线程退出。
    Shutdown,
    Serialize,
    Snapshot,
    HostActions {
        take: bool,
    },
    TakeErrors,
    TakeConsole,
    StepsUsed,
    /// 测试用：本 realm 垫片安装消耗的执行步。
    #[cfg(test)]
    ShimSteps,
    /// 测试用：工作线程按 [`Stall`] 卡住，模拟卡在原生路径里。
    #[cfg(test)]
    Stall(Stall),
}

/// 测试用的卡住方式。两种都只由事件（放行 / 取消标志）结束，不依赖睡眠时长，
/// 测试结果与机器快慢无关。
#[cfg(test)]
enum Stall {
    /// 不检查取消，直到测试经通道放行（或丢弃发送端）：模拟卡在不经过检查点的原生路径里。
    UntilReleased(mpsc::Receiver<()>),
    /// 只等宿主的取消标志：模拟在下一个检查点因取消而退出的线程。
    UntilCancelled,
}

enum Reply {
    NextFrame(Result<Option<u64>, String>),
    Text(Result<String, String>),
    Report(ScriptReport),
    Bool(Result<bool, String>),
    Count(usize),
    StepCount(Result<usize, String>),
    Html(crate::dom::SerializedDocument),
    Dom(Box<ScriptDom>),
    Actions(Vec<HostAction>),
    Errors(Vec<String>),
    Console(ConsoleReport),
    Frames(Vec<(FrameElement, u64)>),
    Timer(Option<(u64, u64)>),
    Pending(PendingScript),
    Steps(u64),
    /// 新 realm 的编号；内层 `Err` 是普通失败（如文档超出配额），不让线程作废。
    Realm(Result<usize, String>),
}

/// 目标 realm、请求与其应答通道；应答 `Err` 表示会话级致命错误（工作线程随即退出）。
type Envelope = (usize, Request, mpsc::Sender<Result<Reply, String>>);

#[derive(Debug, Clone)]
struct TimerEntry {
    /// 脚本可见的定时器 id（消息任务为 0，`clearTimeout` 取消不到）。
    handle: u64,
    fire_at_ms: u64,
    interval_ms: u64,
    repeat: bool,
    /// `postMessage` 排进目标窗口事件循环的消息任务（不是定时器回调）：与定时器同一条队列，
    /// 按（到期时刻, 全局排队序号）交错，到期时刻是发送那一刻的虚拟时间。
    message: Option<MessageTask>,
}

/// 一条待投递的 `message` 事件（HTML `window.postMessage` 的「排队一个全局任务」）。
#[derive(Debug, Clone)]
struct MessageTask {
    /// 结构化克隆的序列化结果（垫片的 `serializeMessage`，跨 realm 由目标垫片反序列化）。
    data: String,
    /// 来源窗口的源（序列化后：本地文件同源组为 `file://`，不透明源为 `null`）。
    origin: String,
    /// 来源窗口的 realm。
    source: usize,
    /// 占用的页面消息额度（[`ScriptConfig::max_message_bytes`]）：最后一份引用释放时归还。
    _quota: Rc<MessageQuota>,
}

/// 一条排队消息占用的页面消息额度；析构（投递完毕、被取消或随框架销毁）时归还。
#[derive(Debug)]
struct MessageQuota {
    bytes: usize,
    pool: Rc<Cell<usize>>,
}

impl Drop for MessageQuota {
    fn drop(&mut self) {
        self.pool.set(self.pool.get().saturating_sub(self.bytes));
    }
}

/// 子框架文档的源（[`ScriptSession::open_frame`]）。参考端 Chromium 带
/// `--allow-file-access-from-files`，本地文件文档彼此同源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OriginPolicy {
    /// 继承父文档的源（iframe srcdoc 文档与 `about:blank`）。
    Inherit,
    /// 本地文件（与主文档同源）。
    File,
    /// 新的不透明源（`data:` URL，或不带 `allow-same-origin` 的沙箱）。
    Opaque,
}

/// realm 的源：`Tuple` 是本地文件同源组，`Opaque(n)` 是第 n 个不透明源（各不相同）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameOrigin {
    Tuple,
    Opaque(u32),
}

impl FrameOrigin {
    /// HTML「源的序列化」：不透明源为 `null`；Chromium 的本地文件源序列化为 `file://`。
    fn serialize(self) -> &'static str {
        match self {
            Self::Tuple => "file://",
            Self::Opaque(_) => "null",
        }
    }
}

/// 同一页面（同一工作线程、同一 QuickJS `Runtime`）里全部浏览上下文的登记表。
struct AgentState {
    realms: RefCell<Vec<RealmLink>>,
    /// 当前宿主请求所在的 realm：`postMessage` 的来源窗口（近似 HTML 的 incumbent settings object：
    /// 宿主一次请求只驱动一个框架的任务，任务里的脚本调用谁的 `postMessage`，来源都是这个框架）。
    current: Cell<usize>,
    next_opaque: Cell<u32>,
    /// 全部框架里排队待投递的消息占用的字节数（[`MessageQuota`]）。
    message_bytes: Rc<Cell<usize>>,
    /// [`ScriptConfig::max_message_bytes`]（取主框架的配置）。
    max_message_bytes: usize,
    /// 全部框架的 DOM 共用的配额记账：`max_dom_nodes` / `max_dom_string_bytes` / `max_dom_attributes`
    /// 是整个页面的上限，子框架不各拿一整份。
    dom_pool: Arc<DomPool>,
    /// 整个页面的 DOM 上限（取主框架的配置）。
    page_dom_limits: DomLimits,
}

/// 一个 realm 的登记项。
struct RealmLink {
    shared: Weak<Shared>,
    /// realm 的全局对象（WindowProxy）；线程退出前清空（持久引用须先于运行时释放）。
    global: Option<Persistent<Object<'static>>>,
    /// 垫片的 `wrapNode`（把本 realm 的节点句柄包装成本 realm 的节点对象，供 `frameElement`）。
    wrap_node: Option<Persistent<Function<'static>>>,
    parent: Option<usize>,
    /// 父文档里承载本框架的 `<iframe>` 元素。
    owner: Option<(NodeId, u64)>,
    origin: FrameOrigin,
}

impl AgentState {
    fn origin(&self, realm: usize) -> Option<FrameOrigin> {
        self.realms.borrow().get(realm).map(|r| r.origin)
    }

    fn same_origin(&self, a: usize, b: usize) -> bool {
        matches!((self.origin(a), self.origin(b)), (Some(x), Some(y)) if x == y)
    }

    fn parent(&self, realm: usize) -> Option<usize> {
        self.realms.borrow().get(realm).and_then(|r| r.parent)
    }

    fn top(&self, mut realm: usize) -> usize {
        while let Some(p) = self.parent(realm) {
            realm = p;
        }
        realm
    }

    /// 框架的文档是否完全活跃（HTML「fully active」）：顶层框架总是；子框架要求承载它的 iframe 仍在
    /// 父文档里，且父框架完全活跃。父文档状态正被借用（重入）时按活跃处理。
    fn fully_active(&self, mut realm: usize) -> bool {
        loop {
            let (parent, owner) = {
                let realms = self.realms.borrow();
                match realms.get(realm) {
                    Some(link) => (link.parent, link.owner),
                    None => return false,
                }
            };
            let Some(parent) = parent else {
                return true;
            };
            let Some((owner, revision)) = owner else {
                return false;
            };
            let Some(parent_shared) = self.shared(parent) else {
                return false;
            };
            if let Ok(inner) = parent_shared.state.try_borrow() {
                if inner.dom.frame_revisions.get(&owner) != Some(&revision)
                    || !inner.dom.is_connected(owner)
                {
                    return false;
                }
            }
            realm = parent;
        }
    }

    fn shared(&self, realm: usize) -> Option<Rc<Shared>> {
        self.realms
            .borrow()
            .get(realm)
            .and_then(|r| r.shared.upgrade())
    }

    /// `owner` 元素（`parent` 文档里）承载的子框架。
    fn child_by_owner(&self, parent: usize, owner: NodeId) -> Option<usize> {
        let child = self.realms.borrow().iter().rposition(|r| {
            r.parent == Some(parent) && r.owner.is_some_and(|(id, _)| id == owner)
        })?;
        self.fully_active(child).then_some(child)
    }

    /// 子框架按承载元素的树序排列（HTML「文档树子可导航对象」，`window[i]` / `frames.length`）。
    fn children_in_tree_order(&self, realm: usize) -> Vec<usize> {
        let Some(shared) = self.shared(realm) else {
            return Vec::new();
        };
        let Ok(inner) = shared.state.try_borrow() else {
            return Vec::new();
        };
        let dom = &inner.dom;
        dom.get_elements_by_tag_name(dom.document, "iframe")
            .into_iter()
            .filter_map(|id| self.child_by_owner(realm, id))
            .collect()
    }

    /// 清空全部持久引用（运行时释放前）。
    fn release(&self) {
        for link in self.realms.borrow_mut().iter_mut() {
            link.global = None;
            link.wrap_node = None;
        }
    }
}

/// 工作线程内的宿主状态（只在该线程内访问）。
struct HostInner {
    dom: ScriptDom,
    config: ScriptConfig,
    host_actions: Vec<HostAction>,
    errors: Vec<String>,
    console: ConsoleReport,
    /// `errors` 里文本的 UTF-8 字节总量（受 `max_error_bytes` 约束）。
    error_bytes: usize,
    /// 因 `max_errors` / `max_error_bytes` 被丢弃、尚未报告的错误条数。
    errors_dropped: usize,
    clock: SharedClock,
    /// 待执行任务，按全局排队序号索引。
    timers: BTreeMap<u64, TimerEntry>,
    /// 定时器 id → 排队序号（`clearTimeout` / `clearInterval` 按 id 取消）。
    timer_handles: HashMap<u64, u64>,
    /// 已开始执行（或按规范不应再执行）的 `<script>` 元素。
    started_scripts: HashSet<NodeId>,
    /// 动态插入、待异步执行的外链 `<script src>`。
    pending_external: VecDeque<NodeId>,
    /// 当前用户激活剩余可产生的宿主动作数；`None` 表示不在用户点击中。
    activation: Option<usize>,
    viewport_size: [f64; 2],
    viewport_valid: bool,
    // 属性读取能同步改变尺寸，resize 仍须按上次通知过的视口去重。
    reported_viewport: Option<[f64; 2]>,
    media_dirty: bool,
    viewport_range: [[f64; 2]; 2],
    media_denied: usize,
    /// 样式变更事件之间保存的动画 / 过渡状态。
    anim: crate::anim::AnimState,
}

impl HostInner {
    /// 记录一条错误：受条数与字节总量配额约束，超出剩余字节额度的截断，额度用完后只计数。
    fn push_error(&mut self, msg: String) {
        const TRUNCATED: &str = "…（已截断）";
        if self.errors.len() >= self.config.max_errors
            || self.error_bytes >= self.config.max_error_bytes
        {
            self.errors_dropped += 1;
            return;
        }
        let room = self.config.max_error_bytes - self.error_bytes;
        let msg = if msg.len() <= room {
            msg
        } else {
            let mut cut = room.saturating_sub(TRUNCATED.len());
            while !msg.is_char_boundary(cut) {
                cut -= 1;
            }
            let mut short = msg[..cut].to_owned();
            if short.len() + TRUNCATED.len() <= room {
                short.push_str(TRUNCATED);
            }
            short
        };
        self.error_bytes += msg.len();
        self.errors.push(msg);
    }

    /// 被丢弃错误的汇总行（有丢弃时）。
    fn dropped_note(dropped: usize) -> Option<String> {
        (dropped > 0).then(|| {
            format!("另有 {dropped} 条错误超出会话错误配额（max_errors / max_error_bytes）被丢弃")
        })
    }

    /// 清空并返回错误列表（含丢弃汇总），额度随之恢复。
    /// 从队列取出将要触发的定时器：一次性的移除，周期性的从当前时刻起按周期重排。
    fn dequeue_timer(&mut self, seq: u64, entry: &TimerEntry) {
        if entry.repeat {
            let now = self.clock.now_ms();
            if let Some(slot) = self.timers.get_mut(&seq) {
                slot.fire_at_ms = now.saturating_add(entry.interval_ms);
            }
        } else {
            self.remove_task(seq);
        }
    }

    /// 移出一个任务（连同它的定时器 id 登记）。
    fn remove_task(&mut self, seq: u64) {
        if let Some(entry) = self.timers.remove(&seq) {
            if entry.message.is_none() {
                self.timer_handles.remove(&entry.handle);
            }
        }
    }

    /// 按脚本可见的定时器 id 取消定时器（消息任务没有 id，取消不到）。
    fn cancel_timer(&mut self, handle: u64) {
        if let Some(seq) = self.timer_handles.remove(&handle) {
            self.timers.remove(&seq);
        }
    }

    fn take_errors(&mut self) -> Vec<String> {
        let mut out = std::mem::take(&mut self.errors);
        out.extend(Self::dropped_note(std::mem::take(&mut self.errors_dropped)));
        self.error_bytes = 0;
        out
    }
}

/// 中断原因：一旦触发，中断回调此后一直返回 `true`，会话作废。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trip {
    Deadline,
    Budget,
    /// 垫片安装超出 [`SHIM_INSTALL_STEP_LIMIT`]。
    ShimLimit,
    Cancelled,
}

impl Trip {
    fn message(self) -> String {
        match self {
            Trip::Deadline => "脚本执行超过墙钟上限，会话已作废".to_owned(),
            Trip::Budget => "脚本耗尽会话指令预算，会话已作废".to_owned(),
            Trip::ShimLimit => "DOM 子集垫片安装超出固定执行步上限，会话已作废".to_owned(),
            Trip::Cancelled => "脚本会话已被宿主取消".to_owned(),
        }
    }
}

/// 执行预算守卫：由 QuickJS 中断回调与原生桥共同检查。
struct Guard {
    deadline: Cell<Option<Instant>>,
    /// 宿主任务序号：工作线程每处理一个宿主请求加一（单调，与墙钟是否执行无关）。
    /// 「每任务」的配额（如同步布局次数）以它区分任务。
    task: Cell<u64>,
    cancel: Arc<AtomicBool>,
    steps_left: Cell<u64>,
    tripped: Cell<Option<Trip>>,
}

impl Guard {
    /// 中断回调：扣减执行步预算并检查墙钟 / 取消；返回 `true` 让引擎抛出不可捕获的中断异常。
    fn on_interrupt_poll(&self) -> bool {
        if self.tripped.get().is_some() {
            return true;
        }
        let left = self.steps_left.get();
        if left < STEPS_PER_INTERRUPT_POLL {
            self.steps_left.set(0);
            self.tripped.set(Some(Trip::Budget));
            return true;
        }
        self.steps_left.set(left - STEPS_PER_INTERRUPT_POLL);
        self.expired()
    }

    /// Rust 侧长操作的工作计入执行步预算（与 JS 轮询点共用同一预算，确定性）；预算不足时
    /// 记录原因并返回 `true`。
    fn charge_native(&self, steps: u64) -> bool {
        if self.tripped.get().is_some() {
            return true;
        }
        let left = self.steps_left.get();
        if left < steps {
            self.steps_left.set(0);
            self.tripped.set(Some(Trip::Budget));
            return true;
        }
        self.steps_left.set(left - steps);
        false
    }

    /// 检查墙钟截止与宿主取消（不扣预算）；超限时记录原因。
    fn expired(&self) -> bool {
        if self.tripped.get().is_some() {
            return true;
        }
        let trip = if self.cancel.load(Ordering::Relaxed) {
            Some(Trip::Cancelled)
        } else if self.deadline.get().is_some_and(|d| Instant::now() >= d) {
            Some(Trip::Deadline)
        } else {
            None
        };
        self.tripped.set(trip);
        trip.is_some()
    }
}

/// 工作线程内原生桥与 Rust 宿主共享的状态。
struct Shared {
    layout_cache: RefCell<crate::layout_bridge::LayoutCache>,
    state: RefCell<HostInner>,
    guard: Rc<Guard>,
    /// 垫片交出的 `(message) => new DOMException(message, 'InvalidStateError')`，原生函数遇到
    /// 无效句柄时用它抛异常。`Worker` 析构时先清空：原生桥闭包持有 `Rc<Shared>`，不清空会与
    /// 这个 JS 函数成环，运行时释放时仍有存活对象。
    invalid_node_error: RefCell<Option<Persistent<Function<'static>>>>,
    /// 同一页面全部 realm 的登记表（跨框架访问与 `postMessage` 路由）。
    agent: Rc<AgentState>,
    /// 本 realm 在登记表里的编号。
    realm: usize,
    /// 本 realm 垫片安装消耗的执行步（从 [`SHIM_INSTALL_STEP_LIMIT`] 里扣的部分，不计入页面预算）。
    shim_steps: Cell<u64>,
}

/// 宿主入口（由垫片闭包返回、Rust 持有引用，不在任何全局对象上）。
struct HostEntry {
    fire_dom_content_loaded: Persistent<Function<'static>>,
    fire_load: Persistent<Function<'static>>,
    fire_viewport: Option<Persistent<Function<'static>>>,
    dispatch_click: Persistent<Function<'static>>,
    dispatch_focus: Persistent<Function<'static>>,
    dispatch_details: Persistent<Function<'static>>,
    dispatch_value: Persistent<Function<'static>>,
    scroll_to: Persistent<Function<'static>>,
    host_scroll_input: Option<Persistent<Function<'static>>>,
    host_scroll_to: Option<Persistent<Function<'static>>>,
    invoke_timer: Persistent<Function<'static>>,
    dispatch_script_event: Persistent<Function<'static>>,
    /// 投递一条 `message` 事件（`postMessage` 排队的任务到期）。
    deliver_message: Persistent<Function<'static>>,
    /// 样式变更事件（CSS 动画 / 过渡对账）。
    animations_sync: Persistent<Function<'static>>,
    /// 结算的静止阶段：有限动画 finish()（兑现 finished promise）。
    animations_rest: Persistent<Function<'static>>,
    /// 静止阶段里排队的动画事件派发；返回出现过的动画数。
    animations_flush: Persistent<Function<'static>>,
    animations_sample: Option<Persistent<Function<'static>>>,
    /// 快照用的动画导出（JSON，节点以句柄标识；没有动画时为空串）。
    export_animations: Persistent<Function<'static>>,
}

/// 脚本执行失败的分类。
enum ExecError {
    /// 普通 JS 异常（含内存 / 栈上限异常）：记录后继续。
    Script(String),
    /// 墙钟超时 / 执行步预算耗尽 / 宿主取消：会话作废。
    Fatal(String),
}

/// 字段按声明顺序析构：持久化的 JS 引用必须先于 `Context` / `Runtime` 释放。
mod dom_gaps;

struct Worker {
    gaps: BTreeMap<&'static str, usize>,
    entry: HostEntry,
    context: Context,
    runtime: Runtime,
    shared: Rc<Shared>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        // 先释放 Shared 里持有的 JS 函数，之后字段按声明顺序析构（入口、上下文、运行时）。
        self.shared.invalid_node_error.borrow_mut().take();
    }
}

/// 求值选项：全局代码、非严格模式（词典脚本按经典脚本执行）。
fn script_eval_options() -> EvalOptions {
    let mut options = EvalOptions::default();
    options.global = true;
    options.strict = false;
    options
}

/// 主框架只还原内置程序。子框架在共享运行时里按源码编译，保持对子框架的计费。
/// 两种途径都按 P16 省略源码和行号表。不得把这组求值选项传给页面代码。
fn shim_eval_options(main: bool) -> EvalOptions {
    let mut options = script_eval_options();
    let filename = if main {
        PREPARED_FILENAME
    } else {
        SHIM_FILENAME
    };
    options.filename = Some(filename.to_owned());
    options
}

/// 压缩内置垫片源码：进程内仅执行一次，删去空行、行首尾缩进以及纯整行 `//` 与块注释
/// （保留 `/* HOST_* */` 占位符与换行符以保证 ASI 语义不变）。QuickJS 在 `SHIM_FILENAME`
/// 下本就不保留源码与行号表（PATCHES.md P16），因此对 GC 时机、错误栈和 `toString()` 均不可观察，
/// 但可减少 QuickJS 词法扫描与输入复制的字节量。
fn compact_shim_js(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut in_block = false;
    for raw_line in src.lines() {
        let mut s = raw_line.trim();
        if s.is_empty() {
            continue;
        }
        if in_block {
            if let Some(end) = s.find("*/") {
                in_block = false;
                s = s[end + 2..].trim();
                if s.is_empty() {
                    continue;
                }
            } else {
                continue;
            }
        }
        if s.starts_with("//") {
            continue;
        }
        if s.starts_with("/*") && !s.starts_with("/* HOST_") {
            if let Some(end) = s.find("*/") {
                s = s[end + 2..].trim();
                if s.is_empty() {
                    continue;
                }
            } else {
                in_block = true;
                continue;
            }
        }
        out.push_str(s);
        out.push('\n');
    }
    out
}

// 产品源码和插入空白的测试源码必须具有完全相同的入口和模块，
// 否则 P16 比较到的是两个不同的程序，无法检验源码文本本身对计费的影响。
fn install_dom_modules(source: &str) -> String {
    source
        .replace("/* HOST_TRAVERSAL */", include_str!("traversal_shim.js"))
        .replace("/* HOST_CONSOLE */", include_str!("console_shim.js"))
}

fn compact_dom_shim(config: &ScriptConfig) -> &'static str {
    static PLAIN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    static MEDIA: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let enabled = config.media_environment();
    let source = if enabled { &MEDIA } else { &PLAIN };
    source.get_or_init(|| {
        let shim = install_dom_modules(DOM_SHIM_JS);
        media_query_shim(&compact_shim_js(&shim), enabled)
    })
}

/// 无布局提供者时保留原有的近似几何与轻量滚动入口，保持其可观察的 GC 时机与内存配额。
/// 有布局的会话只装入完整的滚动入口，不同时保留两组函数与计时器。
fn scroll_api_shim(source: &str) -> String {
    let mut rest = source;
    let mut out = String::with_capacity(source.len());
    let mut installed = false;
    while let Some((before, tail)) = rest.split_once("/* HOST_STATIC_SCROLL */") {
        let (_, after) = tail
            .split_once("/* HOST_END_STATIC_SCROLL */")
            .expect("滚动入口边界成对");
        out.push_str(before);
        if !installed {
            out.push_str(include_str!("scroll_api.js"));
            out.push_str(include_str!("reveal_shim.js"));
            installed = true;
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

fn compact_anim_shim() -> &'static str {
    static COMPACT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    COMPACT.get_or_init(|| compact_shim_js(ANIM_SHIM_JS))
}

/// DOM 垫片源码。测试构建可以在垫片里注入只含注释与空白的填充（[`ScriptConfig::shim_padding`]），
/// 验证页面可观察的 GC 时机与垫片源码文本无关；产品构建复用压缩后的 [`DOM_SHIM_JS`]。
#[cfg(not(test))]
fn dom_shim_source(config: &ScriptConfig) -> std::borrow::Cow<'static, str> {
    std::borrow::Cow::Borrowed(compact_dom_shim(config))
}

/// 见上。填充插在三处：外层闭包里 `return (` 之后（只在外层闭包之内，安装完即随外层闭包释放）、
/// `installDom` 里第一个嵌套函数声明的函数体开头（该函数被垫片闭包长期引用）和 `installDom` 函数体的
/// 结尾；填充里的换行也平移其后各行的行号。
#[cfg(test)]
fn dom_shim_source(config: &ScriptConfig) -> std::borrow::Cow<'static, str> {
    let n = config.shim_padding;
    if n == 0 {
        return std::borrow::Cow::Borrowed(compact_dom_shim(config));
    }
    let pad = format!("\n/* {} */\n{}\n", "x".repeat(n), " \n".repeat(n / 16 + 1));
    let ret = DOM_SHIM_JS
        .find("\nreturn (")
        .expect("外层闭包返回 installDom")
        + "\nreturn (".len();
    let inner = DOM_SHIM_JS[ret..]
        .find("\n  function ")
        .and_then(|f| DOM_SHIM_JS[ret + f..].find("{\n").map(|b| ret + f + b + 1))
        .expect("installDom 里有嵌套函数声明");
    let body_end = DOM_SHIM_JS
        .strip_suffix("\n);\n})()")
        .and_then(|head| head.rfind('}'))
        .expect("DOM 垫片以 installDom 的右花括号结尾");
    let mut out = String::with_capacity(DOM_SHIM_JS.len() + 3 * pad.len());
    out.push_str(&DOM_SHIM_JS[..ret]);
    out.push_str(&pad);
    out.push_str(&DOM_SHIM_JS[ret..inner]);
    out.push_str(&pad);
    out.push_str(&DOM_SHIM_JS[inner..body_end]);
    out.push_str(&pad);
    out.push_str(&DOM_SHIM_JS[body_end..]);
    std::borrow::Cow::Owned(media_query_shim(
        &install_dom_modules(&out),
        config.media_environment(),
    ))
}

fn worker_main(
    html: String,
    config: ScriptConfig,
    cancel: Arc<AtomicBool>,
    init_tx: mpsc::Sender<Result<(), String>>,
    requests: mpsc::Receiver<Envelope>,
) {
    let agent = Rc::new(AgentState {
        realms: RefCell::new(Vec::new()),
        current: Cell::new(0),
        next_opaque: Cell::new(0),
        message_bytes: Rc::new(Cell::new(0)),
        max_message_bytes: config.max_message_bytes,
        dom_pool: Arc::new(DomPool::default()),
        page_dom_limits: DomLimits {
            max_nodes: config.max_dom_nodes,
            max_depth: config.max_dom_depth,
            max_string_bytes: config.max_dom_string_bytes,
            max_attributes: config.max_dom_attributes,
        },
    });
    let root = match Worker::new(&html, config, cancel, &agent, None) {
        Ok(w) => w,
        Err(e) => {
            agent.release();
            interrupt::install(None);
            let _ = init_tx.send(Err(e));
            return;
        }
    };
    root.shared.guard.deadline.set(None);
    let mut realms = Realms {
        agent,
        list: vec![Some(root)],
    };
    if init_tx.send(Ok(())).is_err() {
        return;
    }
    drop(html);

    while let Ok((realm, request, reply)) = requests.recv() {
        if matches!(request, Request::Shutdown) {
            break;
        }
        let Some(deadline) = realms
            .get(realm)
            .map(|w| call_deadline(&w.shared.state.borrow().config))
        else {
            let _ = reply.send(Err("脚本会话的 realm 不存在".to_owned()));
            continue;
        };
        let guard = Rc::clone(&realms.root().shared.guard);
        guard.deadline.set(deadline);
        guard.task.set(guard.task.get().wrapping_add(1));
        realms.agent.current.set(realm);
        let result = realms.handle(realm, request);
        guard.deadline.set(None);
        let fatal = result.is_err();
        if reply.send(result).is_err() || fatal {
            break;
        }
    }
    drop(realms);
    interrupt::install(None);
}

/// 本次宿主调用的墙钟截止；不执行墙钟时为 `None`。
fn call_deadline(config: &ScriptConfig) -> Option<Instant> {
    config
        .enforce_call_time_limit
        .then(|| Instant::now() + config.call_time_limit)
}

/// 一个工作线程里的全部 realm（主框架为 0）。析构时先清空登记表里的持久引用，再由后往前释放 realm，
/// 共用的 `Runtime` 随最后一个 realm 释放。
struct Realms {
    agent: Rc<AgentState>,
    /// 下标与 [`AgentState::realms`] 一致；初始化失败的 realm 为 `None`。
    list: Vec<Option<Worker>>,
}

impl Drop for Realms {
    fn drop(&mut self) {
        self.agent.release();
        while let Some(worker) = self.list.pop() {
            drop(worker);
        }
    }
}

impl Realms {
    fn root(&self) -> &Worker {
        self.list[0].as_ref().expect("主框架 realm 始终存在")
    }

    fn get(&self, realm: usize) -> Option<&Worker> {
        self.list.get(realm).and_then(Option::as_ref)
    }

    fn handle(&mut self, realm: usize, request: Request) -> Result<Reply, String> {
        match request {
            Request::OpenRealm {
                owner,
                html,
                config,
                origin,
            } => self.open_realm(realm, owner, &html, *config, origin),
            other => match self.list.get_mut(realm).and_then(Option::as_mut) {
                Some(worker) => worker.handle(other),
                None => Err("脚本会话的 realm 不存在".to_owned()),
            },
        }
    }

    fn open_realm(
        &mut self,
        parent: usize,
        owner: u64,
        html: &str,
        config: ScriptConfig,
        origin: OriginPolicy,
    ) -> Result<Reply, String> {
        let Some(parent_worker) = self.get(parent) else {
            return Ok(Reply::Realm(Err("父框架 realm 不存在".to_owned())));
        };
        let owner_id = {
            let mut inner = parent_worker.shared.state.borrow_mut();
            match inner.dom.resolve(owner) {
                Ok(id)
                    if inner.dom.tag_name(id) == Some("iframe") && inner.dom.is_connected(id) =>
                {
                    (id, inner.dom.frame_revision(id))
                }
                _ => return Ok(Reply::Realm(Err("子框架的承载元素已失效".to_owned()))),
            }
        };
        let origin = match origin {
            OriginPolicy::Inherit => self.agent.origin(parent).unwrap_or(FrameOrigin::Tuple),
            OriginPolicy::File => FrameOrigin::Tuple,
            OriginPolicy::Opaque => {
                let n = self.agent.next_opaque.get();
                self.agent.next_opaque.set(n + 1);
                FrameOrigin::Opaque(n)
            }
        };
        let base = {
            let root = self.root();
            RealmBase {
                runtime: root.runtime.clone(),
                guard: Rc::clone(&root.shared.guard),
                parent,
                owner: owner_id,
                origin,
            }
        };
        let cancel = Arc::clone(&self.root().shared.guard.cancel);
        let result = Worker::new(html, config, cancel, &self.agent, Some(base));
        // 已登记却初始化失败的 realm 占一个空位，保持下标与登记表一致。
        match result {
            Ok(worker) => {
                let index = worker.shared.realm;
                while self.list.len() < index {
                    self.list.push(None);
                }
                self.list.push(Some(worker));
                Ok(Reply::Realm(Ok(index)))
            }
            Err(e) => {
                while self.list.len() < self.agent.realms.borrow().len() {
                    self.list.push(None);
                }
                match self.root().fatal() {
                    Some(msg) => Err(msg),
                    None => Ok(Reply::Realm(Err(e))),
                }
            }
        }
    }
}

/// 子框架 realm 与主框架共用的部分。
struct RealmBase {
    runtime: Runtime,
    guard: Rc<Guard>,
    parent: usize,
    owner: (NodeId, u64),
    origin: FrameOrigin,
}

fn bind_budget(runtime: &Runtime, shared: &Rc<Shared>) {
    let handler_shared = Rc::clone(shared);
    runtime.set_interrupt_handler(Some(Box::new(move || {
        handler_shared.guard.on_interrupt_poll()
    })));
}

impl Worker {
    /// `base` 为 `None` 时建立主框架（新的运行时与执行预算）；否则在主框架的运行时里建立子框架 realm。
    fn new(
        html: &str,
        config: ScriptConfig,
        cancel: Arc<AtomicBool>,
        agent: &Rc<AgentState>,
        base: Option<RealmBase>,
    ) -> Result<Self, String> {
        let guard = match &base {
            Some(base) => Rc::clone(&base.guard),
            None => {
                let guard = Rc::new(Guard {
                    deadline: Cell::new(call_deadline(&config)),
                    task: Cell::new(0),
                    cancel,
                    steps_left: Cell::new(config.instruction_budget),
                    tripped: Cell::new(None),
                });
                // Rust 侧长操作（HTML 解析、选择器匹配、样式级联）经此把工作量计入执行步预算，
                // 并询问墙钟截止 / 宿主取消。
                let check_guard = Rc::clone(&guard);
                interrupt::install(Some(Rc::new(move |steps| {
                    check_guard.charge_native(steps) || check_guard.expired()
                })));
                guard
            }
        };

        // 整个页面共用主框架配置的 DOM 上限（子框架的配置不能放宽它）。
        let limits = agent.page_dom_limits;
        // DOM 配额按整个页面记账：子框架文档只能用其余框架剩下的额度。
        let [used_nodes, used_bytes, used_attrs] = agent.dom_pool.usage();
        let parse_limits = DomLimits {
            max_nodes: limits.max_nodes.saturating_sub(used_nodes),
            max_string_bytes: limits.max_string_bytes.saturating_sub(used_bytes),
            max_attributes: limits.max_attributes.saturating_sub(used_attrs),
            ..limits
        };
        let mut dom =
            ScriptDom::parse_document_limited_scripting(html, &parse_limits, config.scripting)
                .map_err(|e| match e {
                    DomError::Interrupted => {
                        guard.tripped.get().unwrap_or(Trip::Deadline).message()
                    }
                    other => format!("文档超出会话配额：{other}"),
                })?;
        dom.set_dom_limits(limits);
        dom.join_pool(Arc::clone(&agent.dom_pool));
        // 文档节点（脚本经 `document` 持有）永不回收。
        let document = dom.document;
        dom.mark_exposed(document);
        // 解析器插入的脚本由 run_document_scripts 按序执行，先标记为已开始，避免被移动时重复执行。
        let started_scripts: HashSet<NodeId> =
            dom.script_elements_in(dom.document).into_iter().collect();

        let runtime = match &base {
            Some(base) => base.runtime.clone(),
            None => {
                let runtime = Runtime::new_with_alloc(RustAllocator)
                    .map_err(|e| format!("创建 JS 运行时失败：{e}"))?;
                runtime.set_memory_limit(config.memory_limit);
                runtime.set_max_stack_size(config.max_stack_size);
                runtime
            }
        };
        let realm = agent.realms.borrow().len();

        let clock = config
            .clock
            .clone()
            .unwrap_or_else(|| SharedClock::new(config.random_seed));
        // performance.now() / timeOrigin：文档创建时刻（独立会话即虚拟起点）。
        let time_origin = clock.now_ms();
        let max_error_bytes = config.max_error_bytes;
        let shared = Rc::new(Shared {
            layout_cache: Default::default(),
            guard,
            invalid_node_error: RefCell::new(None),
            agent: Rc::clone(agent),
            realm,
            shim_steps: Cell::new(0),
            state: RefCell::new(HostInner {
                dom,
                config,
                host_actions: Vec::new(),
                errors: Vec::new(),
                console: ConsoleReport::default(),
                error_bytes: 0,
                errors_dropped: 0,
                clock,
                timers: BTreeMap::new(),
                timer_handles: HashMap::new(),
                started_scripts,
                pending_external: VecDeque::new(),
                activation: None,
                viewport_size: [360., 640.],
                viewport_valid: false,
                reported_viewport: None,
                media_dirty: false,
                viewport_range: [[0.; 2]; 2],
                media_denied: 0,
                anim: crate::anim::AnimState::default(),
            }),
        });
        if base.is_none() {
            // 中断回调属于整个运行时，子框架 realm 共用主框架的执行预算与墙钟守卫。
            bind_budget(&runtime, &shared);
        }

        // 不注册 `Performance`（`performance.now()` 读真实时钟，破坏确定性）；其余标准内建全开。
        let context = Context::custom::<(
            intrinsic::Date,
            intrinsic::Eval,
            intrinsic::RegExpCompiler,
            intrinsic::RegExp,
            intrinsic::Json,
            intrinsic::Proxy,
            intrinsic::MapSet,
            intrinsic::TypedArrays,
            intrinsic::Promise,
            intrinsic::BigInt,
            intrinsic::WeakRef,
        )>(&runtime)
        .map_err(|e| format!("创建 JS 上下文失败：{e}"))?;

        // 先登记 realm（垫片初始化时就可能查询父框架），初始化失败再标记为不可用。
        agent.realms.borrow_mut().push(RealmLink {
            shared: Rc::downgrade(&shared),
            global: None,
            wrap_node: None,
            parent: base.as_ref().map(|b| b.parent),
            owner: base.as_ref().map(|b| b.owner),
            origin: base.as_ref().map_or(FrameOrigin::Tuple, |b| b.origin),
        });
        // 垫片（dom_shim.js + web_shim.js，约 270 KB 源码）的编译与安装是与输入无关的固定开销，
        // 不计入本次宿主调用的墙钟：期间暂停墙钟截止，装完把截止时刻顺延所用时间。墙钟只约束
        // 文档解析与页面脚本；垫片仍受确定性的执行步预算与宿主取消约束。否则垫片编译在机器高负载
        // 时就能单独吃满一次调用的墙钟上限（会话初始化与 open_frame 都经过这里）。
        // 执行步预算按同一原则处理：安装期间换用独立的固定额度 SHIM_INSTALL_STEP_LIMIT（JS 轮询点与
        // Rust 侧计费都从它扣），装完恢复页面预算原值；超出固定额度时中断并作废会话（Trip::ShimLimit）。
        // 主框架的垫片是会话的固定开销，不计入页面预算；子框架的垫片由页面（建 iframe）引起，实际消耗
        // 装完后从页面预算扣除，预算不够时与页面脚本耗尽预算一样作废会话（Trip::Budget）。所以框架数
        // 受 instruction_budget 约束，整页的执行步总量不超过 instruction_budget + 一次垫片安装。
        let is_subframe = base.is_some();
        let shim_started = Instant::now();
        let paused_deadline = shared.guard.deadline.take();
        let page_steps = shared.guard.steps_left.replace(SHIM_INSTALL_STEP_LIMIT);
        let tripped_before = shared.guard.tripped.get();
        let installed =
            context.with(
                |ctx| match install_shim(&ctx, &shared, time_origin, max_error_bytes) {
                    Ok((entry, wrap_node)) => {
                        let global = Persistent::save(&ctx, ctx.globals());
                        Ok((entry, wrap_node, global))
                    }
                    Err(e) if e.is_exception() => {
                        let exc = ctx.catch();
                        Err(error_text(&ctx, exc))
                    }
                    Err(e) => Err(e.to_string()),
                },
            );
        if let Some(deadline) = paused_deadline {
            shared
                .guard
                .deadline
                .set(Some(deadline + shim_started.elapsed()));
        }
        let shim_steps = SHIM_INSTALL_STEP_LIMIT - shared.guard.steps_left.get();
        shared.shim_steps.set(shim_steps);
        shared.guard.steps_left.set(page_steps);
        if tripped_before.is_none() && shared.guard.tripped.get() == Some(Trip::Budget) {
            shared.guard.tripped.set(Some(Trip::ShimLimit));
        }
        if is_subframe {
            // 预算不足时 charge_native 记下 Trip::Budget，会话随即作废。
            let _exhausted = shared.guard.charge_native(shim_steps);
        }
        let (entry, wrap_node, global) = match installed {
            Ok(parts) => parts,
            Err(detail) => {
                // 登记项保留（编号不复用），但不再指向任何对象；它没有承载元素，不会被找到。
                if let Some(link) = agent.realms.borrow_mut().get_mut(realm) {
                    link.owner = None;
                    link.parent = None;
                }
                shared.invalid_node_error.borrow_mut().take();
                return Err(format!("初始化 DOM 子集垫片失败：{detail}"));
            }
        };
        if !is_subframe {
            // 安装额度与页面额度的唯一交界（P17）。把轮询区间也恢复为新上下文的起点。
            // 子框架安装由页面付费，不得重置正在执行的父框架或其他上下文的计数器。
            bind_budget(&runtime, &shared);
        }
        if let Some(link) = agent.realms.borrow_mut().get_mut(realm) {
            link.global = Some(global);
            link.wrap_node = Some(wrap_node);
        }
        Ok(Self {
            gaps: BTreeMap::new(),
            entry,
            context,
            runtime,
            shared,
        })
    }

    fn handle(&mut self, request: Request) -> Result<Reply, String> {
        match request {
            Request::Eval(code) => match self.eval_top_level(&code) {
                Ok(text) => Ok(Reply::Text(Ok(text))),
                Err(ExecError::Script(msg)) => Ok(Reply::Text(Err(msg))),
                Err(ExecError::Fatal(msg)) => Err(msg),
            },
            Request::RunDocumentScripts => {
                self.sync_embedded_events()?;
                self.run_document_scripts().map(Reply::Report)
            }
            Request::Click(selector) => self
                .interact(&Step::Click { click: selector }, true)
                .map(Reply::Bool),
            Request::SetValue(set_value, value) => self
                .interact(&Step::SetValue { set_value, value }, false)
                .map(Reply::Bool),
            Request::SyncLayout(provider, dpr) => {
                let mut inner = self.shared.state.borrow_mut();
                inner.config.layout_provider = Some(provider);
                inner.anim.invalidate_conditions();
                inner.viewport_valid = false;
                inner.media_dirty = true;
                inner.config.device_pixel_ratio = dpr;
                self.shared.layout_cache.replace(Default::default());
                Ok(Reply::Count(0))
            }
            Request::SyncViewport {
                size,
                range,
                offset,
            } => {
                let mut inner = self.shared.state.borrow_mut();
                inner.viewport_size = size;
                inner.viewport_range = range;
                inner.dom.set_viewport_scroll(offset);
                Ok(Reply::Count(0))
            }
            Request::ScrollInput(changes) => {
                self.scroll_input(changes)?;
                if self.auto_settle() {
                    self.settle_timers()?;
                }
                Ok(Reply::Count(0))
            }
            Request::ScrollTo(offset, rendered) => {
                self.start_scroll(offset, rendered)?;
                if self.auto_settle() {
                    self.settle_timers()?;
                }
                Ok(Reply::Count(0))
            }
            Request::Steps(count) => self.run_steps(count).map(Reply::Bool),
            Request::Step(index) => self.run_step(index).map(Reply::Bool),
            Request::ViewportChange(resized) => {
                let f = self.entry.fire_viewport.clone().ok_or("未启用视口事件")?;
                self.call_entry(&f, &[if resized { 1. } else { 0. }])?;
                if self.auto_settle() {
                    self.settle_timers()?;
                }
                Ok(Reply::Count(0))
            }
            Request::FireLoad | Request::DispatchLoad(_, _)
                if !self.shared.agent.fully_active(self.shared.realm) =>
            {
                Ok(Reply::Count(0))
            }
            Request::FireLoad => {
                let load = self.entry.fire_load.clone();
                self.call_entry(&load, &[]).map(|()| Reply::Count(0))
            }
            Request::Frames => {
                if !self.shared.agent.fully_active(self.shared.realm) {
                    return Ok(Reply::Frames(Vec::new()));
                }
                let mut inner = self.shared.state.borrow_mut();
                let dom = &mut inner.dom;
                let frames = dom
                    .get_elements_by_tag_name(dom.document, "iframe")
                    .into_iter()
                    .map(|id| {
                        (
                            FrameElement {
                                handle: dom.handle_of(id),
                                srcdoc: dom.attr(id, "srcdoc").map(str::to_owned),
                                src: dom.attr(id, "src").map(str::to_owned),
                                sandbox: dom.attr(id, "sandbox").map(str::to_owned),
                                loading: dom.attr(id, "loading").map(str::to_owned),
                            },
                            dom.frame_revision(id),
                        )
                    })
                    .collect();
                Ok(Reply::Frames(frames))
            }
            Request::DispatchLoad(handle, revision) => {
                let live = {
                    let inner = self.shared.state.borrow();
                    inner.dom.resolve(handle).is_ok_and(|id| {
                        inner.dom.is_connected(id)
                            && revision
                                .is_none_or(|n| inner.dom.frame_revisions.get(&id) == Some(&n))
                    })
                };
                if live {
                    let func = self.entry.dispatch_script_event.clone();
                    self.call_entry(&func, &[handle as f64, 1.0])?;
                }
                Ok(Reply::Count(0))
            }
            Request::NextTimer(deadline) => Ok(Reply::Timer(self.earliest_timer(deadline))),
            Request::FireTimer(id) => self.fire_queued_timer(id).map(|()| Reply::Count(0)),
            Request::OpenRealm { .. } | Request::Shutdown => {
                Err("脚本工作线程收到了错位的请求".to_owned())
            }
            Request::PendingExternal(_) if !self.shared.agent.fully_active(self.shared.realm) => {
                Ok(Reply::Pending(PendingScript::None))
            }
            Request::Rest | Request::SampleFrame | Request::PendingFrame
                if !self.shared.agent.fully_active(self.shared.realm) =>
            {
                Ok(Reply::Bool(Ok(false)))
            }
            Request::PendingExternal(allowed) => {
                self.pending_external_step(allowed).map(Reply::Pending)
            }
            Request::Rest => {
                let resized = self.sync_embedded_events()?;
                self.animations_rest()
                    .map(|changed| Reply::Bool(Ok(changed || resized)))
            }
            Request::ReportError(message) => {
                self.push_error(message);
                Ok(Reply::Count(0))
            }
            Request::StepCount => Ok(Reply::StepCount(
                crate::steps::read(&self.shared.state.borrow().dom).map(|steps| steps.len()),
            )),
            Request::Settle => self.settle_timers().map(Reply::Count),
            Request::AdvanceFrame(ms) => self.advance_frame(ms).map(Reply::NextFrame),
            Request::SampleFrame => self.sample_frame().map(|running| Reply::Bool(Ok(running))),
            Request::PendingFrame => Ok(Reply::Bool(Ok(!self
                .shared
                .state
                .borrow()
                .pending_external
                .is_empty()))),
            Request::Serialize => self.serialize_with_animations().map(Reply::Html),
            Request::Snapshot => Ok(Reply::Dom(Box::new(self.shared.state.borrow().dom.clone()))),
            Request::HostActions { take } => {
                let mut inner = self.shared.state.borrow_mut();
                Ok(Reply::Actions(if take {
                    std::mem::take(&mut inner.host_actions)
                } else {
                    inner.host_actions.clone()
                }))
            }
            Request::TakeErrors => Ok(Reply::Errors(self.shared.state.borrow_mut().take_errors())),
            Request::TakeConsole => Ok(Reply::Console(std::mem::take(
                &mut self.shared.state.borrow_mut().console,
            ))),
            Request::StepsUsed => {
                let budget = self.shared.state.borrow().config.instruction_budget;
                Ok(Reply::Steps(
                    budget.saturating_sub(self.shared.guard.steps_left.get()),
                ))
            }
            #[cfg(test)]
            Request::ShimSteps => Ok(Reply::Steps(self.shared.shim_steps.get())),
            #[cfg(test)]
            Request::Stall(how) => {
                match how {
                    Stall::UntilReleased(release) => {
                        let _ = release.recv();
                    }
                    Stall::UntilCancelled => {
                        while !self.shared.guard.cancel.load(Ordering::Relaxed) {
                            thread::sleep(Duration::from_millis(1));
                        }
                    }
                }
                Ok(Reply::Count(0))
            }
        }
    }

    fn fatal(&self) -> Option<String> {
        self.shared.guard.tripped.get().map(Trip::message)
    }

    fn push_error(&self, msg: String) {
        self.shared.state.borrow_mut().push_error(msg);
    }

    /// 执行顶层脚本；中断（墙钟 / 预算 / 取消）由 QuickJS 在引擎内完成。
    fn eval_top_level(&mut self, code: &str) -> Result<String, ExecError> {
        let shared = Rc::clone(&self.shared);
        let outcome = self.context.with(|ctx| {
            match ctx.eval_with_options::<Value, _>(code, script_eval_options()) {
                Ok(value) => Ok(value_to_string(&ctx, value)),
                Err(e) => Err(classify(&ctx, &shared, e)),
            }
        });
        self.run_jobs()?;
        outcome
    }

    /// 执行排队的 Promise 任务；任务异常只上报，中断则会话作废。
    fn run_jobs(&mut self) -> Result<(), ExecError> {
        loop {
            if let Some(msg) = self.fatal() {
                return Err(ExecError::Fatal(msg));
            }
            match self.runtime.execute_pending_job() {
                Ok(true) => {}
                Ok(false) => return Ok(()),
                Err(job) => {
                    let text = job.0.with(|ctx| {
                        let exc = ctx.catch();
                        error_text(&ctx, exc)
                    });
                    if let Some(msg) = self.fatal() {
                        return Err(ExecError::Fatal(msg));
                    }
                    self.push_error(format!("JS 执行失败：{text}"));
                }
            }
        }
    }

    fn scroll_input(&mut self, changes: Vec<crate::scroll_view::UserScroll>) -> Result<(), String> {
        if changes.is_empty() {
            return Ok(());
        }
        let func = self
            .entry
            .host_scroll_input
            .clone()
            .ok_or("未启用用户滚动")?;
        {
            let inner = self.shared.state.borrow();
            let dom = &inner.dom;
            if changes.len() > dom.nodes.len() {
                return Err("滚动目标过多".into());
            }
            for change in &changes {
                if !change.from.into_iter().chain(change.to).all(f64::is_finite) {
                    return Err("滚动坐标无效".into());
                }
                if let Some(handle) = change.handle {
                    let id = dom.resolve(handle).map_err(|_| "滚动目标已失效")?;
                    if dom.tag_name(id).is_none() || !dom.is_connected(id) {
                        return Err("无效的滚动目标".into());
                    }
                }
            }
        }
        let source = serde_json::to_string(&changes).map_err(|_| "无效的滚动输入")?;
        self.call_entry_with_value(&func, &[], Some(&source))
    }

    fn start_scroll(&mut self, offset: [f64; 2], rendered: Option<bool>) -> Result<(), String> {
        let (Some(smooth), Some(entry)) = (rendered, self.entry.host_scroll_to.as_ref()) else {
            let entry = self.entry.scroll_to.clone();
            return self.call_entry(&entry, &offset);
        };
        let entry = entry.clone();
        let args = {
            let state = self.shared.state.borrow();
            let [x, y] = state.dom.viewport_scroll();
            let [[x0, x1], [y0, y1]] = state.viewport_range;
            [
                offset[0],
                offset[1],
                x,
                y,
                x0,
                x1,
                y0,
                y1,
                f64::from(smooth),
            ]
        };
        self.call_entry(&entry, &args)
    }

    /// 调用宿主入口函数；普通错误记入错误列表，致命错误上抛。
    fn call_entry(
        &mut self,
        func: &Persistent<Function<'static>>,
        args: &[f64],
    ) -> Result<(), String> {
        self.call_entry_with_value(func, args, None)
    }

    /// 调用一个宿主入口（一个宿主任务），任务结束后做一次样式变更事件（CSS 动画 / 过渡对账）。
    fn call_entry_with_value(
        &mut self,
        func: &Persistent<Function<'static>>,
        args: &[f64],
        value: Option<&str>,
    ) -> Result<(), String> {
        let strings: Vec<&str> = value.into_iter().collect();
        self.call_entry_strings(func, args, &strings)
    }

    /// 定时器队列里到期的一项：定时器回调，或 `postMessage` 排队的消息任务。
    fn run_task(&mut self, handle: u64, message: Option<MessageTask>) -> Result<(), String> {
        match message {
            None => {
                let func = self.entry.invoke_timer.clone();
                self.call_entry(&func, &[handle as f64])
            }
            Some(task) => {
                let func = self.entry.deliver_message.clone();
                self.call_entry_strings(&func, &[task.source as f64], &[&task.data, &task.origin])
            }
        }
    }

    /// 调用一个宿主入口（一个宿主任务），任务结束后做一次样式变更事件（CSS 动画 / 过渡对账）。
    fn call_entry_strings(
        &mut self,
        func: &Persistent<Function<'static>>,
        args: &[f64],
        strings: &[&str],
    ) -> Result<(), String> {
        self.invoke_entry::<()>(func, args, strings)?;
        let sync = self.entry.animations_sync.clone();
        self.invoke_entry::<()>(&sync, &[], &[]).map(drop)
    }

    /// 调用一个无参宿主入口并取回字符串结果（不做样式变更事件）；脚本异常记错误后返回空串。
    fn call_entry_text(&mut self, func: &Persistent<Function<'static>>) -> Result<String, String> {
        Ok(self
            .invoke_entry::<Coerced<String>>(func, &[], &[])?
            .map(|text| text.0)
            .unwrap_or_default())
    }

    /// 调用宿主入口（先传数值参数，再传字符串参数），之后跑完微任务。所有宿主入口调用都经过这里。
    /// 脚本异常（入口或微任务里）记进错误列表：入口抛出时返回 `Ok(None)`；会话作废时返回 `Err`。
    fn invoke_entry<R>(
        &mut self,
        func: &Persistent<Function<'static>>,
        args: &[f64],
        strings: &[&str],
    ) -> Result<Option<R>, String>
    where
        R: for<'js> FromJs<'js>,
    {
        let shared = Rc::clone(&self.shared);
        let outcome = self.context.with(|ctx| {
            let result = func.clone().restore(&ctx).and_then(|f| {
                let mut args: Vec<Value> = args
                    .iter()
                    .map(|&n| Value::new_number(ctx.clone(), n))
                    .collect();
                for value in strings {
                    args.push(js_string(&ctx, value)?);
                }
                f.call::<_, R>((Rest(args),))
            });
            result.map_err(|e| classify(&ctx, &shared, e))
        });
        let value = match outcome {
            Ok(value) => Some(value),
            Err(ExecError::Script(msg)) => {
                self.push_error(msg);
                None
            }
            Err(ExecError::Fatal(msg)) => return Err(msg),
        };
        match self.run_jobs() {
            Ok(()) => Ok(value),
            Err(ExecError::Fatal(msg)) => Err(msg),
            Err(ExecError::Script(msg)) => {
                self.push_error(msg);
                Ok(value)
            }
        }
    }

    /// 本 realm 的静止阶段（与参考端 `script_clock.mjs` 的 `rest` 同语义）：播完有限动画、派发动画事件，
    /// 报告这期间页面是否有变化（DOM 变动、出现新动画、新的外链脚本）。「截止前仍有到期的定时器」
    /// 由 [`rest_phase`] 对整组框架统一判断。
    fn animations_rest(&mut self) -> Result<bool, String> {
        let before = self.shared.state.borrow().dom.serialize_document();
        let rest = self.entry.animations_rest.clone();
        self.call_entry_text(&rest)?;
        let flush = self.entry.animations_flush.clone();
        let seen = self.call_entry_text(&flush)?.parse::<f64>().unwrap_or(0.0);
        let inner = self.shared.state.borrow();
        let mutated = inner.dom.serialize_document() != before;
        Ok(mutated || seen > 0.0 || !inner.pending_external.is_empty())
    }

    /// 导出 HTML，并把仍有效果的动画写进 `<head>` 末尾的快照标记（见 [`crate::anim::marker_json`]）。
    fn serialize_with_animations(&mut self) -> Result<crate::dom::SerializedDocument, String> {
        let func = self.entry.export_animations.clone();
        let exported = self.call_entry_text(&func)?;
        let inner = self.shared.state.borrow();
        Ok(crate::anim::snapshot_with_marker(&inner.dom, &exported))
    }

    fn run_document_scripts(&mut self) -> Result<ScriptReport, String> {
        self.gaps.clear();
        self.shared.state.borrow_mut().media_denied = 0;
        let (errors_before, dropped_before) = {
            let inner = self.shared.state.borrow();
            (inner.errors.len(), inner.errors_dropped)
        };
        let scripts = {
            let inner = self.shared.state.borrow();
            inner.dom.script_elements_in(inner.dom.document)
        };
        for id in scripts {
            let source = {
                let inner = self.shared.state.borrow();
                // 被前面的脚本移出文档的脚本不再执行。
                if !inner.dom.is_connected(id) {
                    continue;
                }
                script_source(&inner, id)
            };
            self.run_source(source)?;
        }

        let dcl = self.entry.fire_dom_content_loaded.clone();
        self.call_entry(&dcl, &[])?;
        // 与 Chromium 一致（实测 chrome-headless-shell 160：解析期间与 DOMContentLoaded 里动态插入的
        // 外链脚本都在 DOMContentLoaded 之后、load 之前执行，它们推迟 load 事件）。
        self.run_pending_external()?;
        if !self.shared.state.borrow().config.host_driven {
            let load = self.entry.fire_load.clone();
            self.call_entry(&load, &[])?;
            if self.auto_settle() {
                self.settle_timers()?;
            }
        }
        let mut errors = {
            let inner = self.shared.state.borrow();
            inner.errors[errors_before.min(inner.errors.len())..].to_vec()
        };
        let dropped = self.shared.state.borrow().errors_dropped;
        errors.extend(HostInner::dropped_note(
            dropped.saturating_sub(dropped_before),
        ));
        Ok(ScriptReport {
            errors,
            dom_gaps: std::mem::take(&mut self.gaps),
            media_denied: self.shared.state.borrow().media_denied,
        })
    }

    /// 执行一段脚本源码；普通错误记录，致命错误上抛。
    fn run_source(&mut self, source: ScriptSource) -> Result<(), String> {
        match source {
            ScriptSource::Skip => Ok(()),
            ScriptSource::Error(msg) => {
                self.push_error(msg);
                Ok(())
            }
            ScriptSource::Code(code) => match self.eval_top_level(&code) {
                Ok(_) => Ok(()),
                Err(ExecError::Script(msg)) => {
                    if let Some(name) = dom_gaps::missing_call(&code, &msg) {
                        *self.gaps.entry(name).or_default() += 1;
                    }
                    self.push_error(msg);
                    Ok(())
                }
                Err(ExecError::Fatal(msg)) => Err(msg),
            },
        }
    }

    fn run_steps(&mut self, count: usize) -> Result<Result<bool, String>, String> {
        let steps = match crate::steps::read(&self.shared.state.borrow().dom) {
            Ok(steps) => steps,
            Err(e) => return Ok(Err(e)),
        };
        if count > steps.len() {
            return Ok(Err(format!("请求第 {count} 步，只有 {} 步", steps.len())));
        }
        for (i, step) in steps.iter().take(count).enumerate() {
            let before = {
                let inner = self.shared.state.borrow();
                (inner.errors.len(), inner.errors_dropped)
            };
            match self.interact(step, false)? {
                Ok(true) => {}
                Ok(false) => return Ok(Err(format!("第 {} 步未匹配元素", i + 1))),
                Err(e) => return Ok(Err(format!("第 {} 步失败：{e}", i + 1))),
            }
            let inner = self.shared.state.borrow();
            if before != (inner.errors.len(), inner.errors_dropped) {
                return Ok(Err(format!("第 {} 步脚本异常", i + 1)));
            }
        }
        Ok(Ok(true))
    }

    fn run_step(&mut self, index: usize) -> Result<Result<bool, String>, String> {
        let steps = match crate::steps::read(&self.shared.state.borrow().dom) {
            Ok(steps) => steps,
            Err(e) => return Ok(Err(e)),
        };
        let Some(step) = steps.get(index) else {
            return Ok(Err(format!(
                "请求第 {} 步，只有 {} 步",
                index + 1,
                steps.len()
            )));
        };
        Ok(match self.interact(step, false)? {
            Ok(true) => Ok(true),
            Ok(false) => Err(format!("第 {} 步未匹配元素", index + 1)),
            Err(e) => Err(format!("第 {} 步失败：{e}", index + 1)),
        })
    }

    fn interact(&mut self, step: &Step, user_click: bool) -> Result<Result<bool, String>, String> {
        // 选择器和元素类型由宿主持有的 DOM 判断，脚本无法通过改写全局查询方法绕过校验。
        let (id, func, value) = {
            let inner = self.shared.state.borrow();
            let id = match inner
                .dom
                .query_selector(inner.dom.document, step.selector())
            {
                Ok(Some(id)) => id,
                Ok(None) => return Ok(Ok(false)),
                Err(e) => return Ok(Err(format!("选择器无效：{e}"))),
            };
            let tag = inner.dom.tag_name(id);
            match step {
                Step::Click { .. } => (id, self.entry.dispatch_click.clone(), None),
                Step::Focus { .. } => (id, self.entry.dispatch_focus.clone(), None),
                Step::Details { .. } if tag == Some("details") => {
                    (id, self.entry.dispatch_details.clone(), None)
                }
                Step::SetValue { value, .. }
                    if matches!(tag, Some("input" | "textarea" | "select")) =>
                {
                    (id, self.entry.dispatch_value.clone(), Some(value.as_str()))
                }
                _ => return Ok(Err("交互元素类型不符".into())),
            }
        };
        let handle = {
            let mut inner = self.shared.state.borrow_mut();
            if user_click {
                inner.activation = Some(1);
            }
            inner.dom.handle_of(id)
        };
        let outcome = self.call_entry_with_value(&func, &[handle as f64], value);
        self.shared.state.borrow_mut().activation = None;
        outcome?;
        if self.auto_settle() {
            self.settle_timers()?;
        }
        Ok(Ok(true))
    }

    /// 按插入顺序执行已排队的动态外链脚本（执行中再插入的也排在后面一并执行）。
    /// 超过 `settle_max_scripts` 个即记一条错误、停止执行余下的脚本（留在队列里）。
    fn run_pending_external(&mut self) -> Result<(), String> {
        let max_scripts = self.shared.state.borrow().config.settle_max_scripts;
        let mut ran = 0usize;
        loop {
            self.check_live()?;
            match self.pending_external_step(ran < max_scripts)? {
                PendingScript::Ran => ran += 1,
                PendingScript::None | PendingScript::Blocked => return Ok(()),
            }
        }
    }

    /// 取出一个排队的动态外链脚本执行；`allowed` 为假（已到上限）时放回队首、记一条错误。
    fn pending_external_step(&mut self, allowed: bool) -> Result<PendingScript, String> {
        let pending = self.shared.state.borrow_mut().pending_external.pop_front();
        let Some(script_id) = pending else {
            return Ok(PendingScript::None);
        };
        if !allowed {
            let mut inner = self.shared.state.borrow_mut();
            inner.pending_external.push_front(script_id);
            let max = inner.config.settle_max_scripts;
            inner.push_error(format!("一次结算执行的动态外链脚本超过上限 {max}"));
            return Ok(PendingScript::Blocked);
        }
        self.run_external(script_id)?;
        Ok(PendingScript::Ran)
    }

    /// 本 realm 到期时刻不晚于 `deadline` 的最早定时器（到期时刻, 全局排队序号）。
    fn earliest_timer(&self, deadline: u64) -> Option<(u64, u64)> {
        // 不再完全活跃的文档（承载它的 iframe 已移出文档）不再执行任务：定时器与消息都丢弃
        // （HTML 事件循环只执行完全活跃文档的任务；参考端的 `alive()`）。
        if !self.shared.agent.fully_active(self.shared.realm) {
            let mut inner = self.shared.state.borrow_mut();
            inner.timers.clear();
            inner.timer_handles.clear();
            return None;
        }
        self.shared
            .state
            .borrow()
            .timers
            .iter()
            .filter(|(_, t)| t.fire_at_ms <= deadline)
            .map(|(&seq, t)| (t.fire_at_ms, seq))
            .min()
    }

    /// 触发一个定时器（时钟已推进到它的到期时刻）：一次性的移出队列，周期性的按当前时刻重排。
    /// 已被取消的什么都不做。
    fn fire_queued_timer(&mut self, seq: u64) -> Result<(), String> {
        let due = {
            let mut inner = self.shared.state.borrow_mut();
            let entry = inner.timers.get(&seq).cloned();
            if let Some(entry) = &entry {
                inner.dequeue_timer(seq, entry);
            }
            entry
        };
        match due {
            Some(entry) => self.run_task(entry.handle, entry.message),
            None => Ok(()),
        }
    }

    /// 执行一个动态外链脚本，然后与浏览器一样在该元素上派发 `load`（取到源码）或 `error`（取不到）。
    /// 脚本本身抛异常仍算加载成功（浏览器同样派发 load）。
    fn run_external(&mut self, script_id: NodeId) -> Result<(), String> {
        let (source, handle) = {
            let inner = self.shared.state.borrow();
            (
                script_source(&inner, script_id),
                inner.dom.handle_of(script_id),
            )
        };
        let loaded = !matches!(source, ScriptSource::Error(_));
        self.run_source(source)?;
        let func = self.entry.dispatch_script_event.clone();
        self.call_entry(&func, &[handle as f64, if loaded { 1.0 } else { 0.0 }])
    }

    fn auto_settle(&self) -> bool {
        let inner = self.shared.state.borrow();
        !inner.config.host_driven && !inner.config.realtime
    }

    fn advance_frame(&mut self, elapsed: u64) -> Result<Result<Option<u64>, String>, String> {
        if self.entry.animations_sample.is_none() {
            return Ok(Err("未启用实时模式".into()));
        }
        let (clock, limits) = {
            let inner = self.shared.state.borrow();
            (inner.clock.clone(), SettleLimits::of(&inner.config))
        };
        let deadline = match frame_deadline(&clock, elapsed) {
            Ok(at) => at,
            Err(err) => return Ok(Err(err)),
        };
        let mut counts = SettleCounts::default();
        if fire_due_timers(self, deadline, limits, &mut counts)?
            || self.earliest_timer(deadline).is_some()
        {
            return Err("单帧任务超过预算".into());
        }
        clock.advance_to(deadline);
        let active = self.sample_frame()?;
        let pending = !self.shared.state.borrow().pending_external.is_empty();
        Ok(Ok(wakeup(
            elapsed,
            active || pending,
            self.earliest_timer(u64::MAX),
        )))
    }

    fn sync_embedded_events(&mut self) -> Result<bool, String> {
        if self.shared.realm == 0 || !self.shared.state.borrow().config.live_viewport {
            return Ok(false);
        }
        web_api::sync_embedded(&self.shared);
        let (resized, dirty) = {
            let mut inner = self.shared.state.borrow_mut();
            let size = inner.viewport_size;
            let resized = inner
                .reported_viewport
                .replace(size)
                .is_some_and(|old| old != size);
            (resized, std::mem::take(&mut inner.media_dirty))
        };
        if resized || dirty {
            let fire = self.entry.fire_viewport.clone().ok_or("未启用视口事件")?;
            self.call_entry(&fire, &[if resized { 1. } else { 0. }])?;
        }
        Ok(resized)
    }

    fn sample_frame(&mut self) -> Result<bool, String> {
        let resized = self.sync_embedded_events()?;
        let sample = self
            .entry
            .animations_sample
            .clone()
            .ok_or("未启用实时模式")?;
        let active = self.call_entry_text(&sample)? == "1";
        let flush = self.entry.animations_flush.clone();
        self.call_entry_text(&flush)?;
        if self.shared.state.borrow().config.live_viewport
            && !self
                .shared
                .agent
                .children_in_tree_order(self.shared.realm)
                .is_empty()
        {
            let export = self.entry.export_animations.clone();
            let current = self.call_entry_text(&export)?;
            self.shared
                .layout_cache
                .borrow_mut()
                .set_owner_animations(current);
        }
        Ok(active || resized)
    }

    /// 一次结算（[`settle`]，与 [`settle_frames`] 同一套流程）：本 realm 是唯一的框架。
    fn settle_timers(&mut self) -> Result<usize, String> {
        let (deadline, limits) = {
            let inner = self.shared.state.borrow();
            (
                inner
                    .clock
                    .now_ms()
                    .saturating_add(inner.config.settle_max_ms),
                SettleLimits::of(&inner.config),
            )
        };
        settle(self, deadline, limits)
    }
}

/// 单个会话的结算：只有本 realm 一个框架，时钟是本会话的（可能与其它框架共用）。
impl TaskHost for Worker {
    fn frame_count(&self) -> usize {
        1
    }

    fn check_live(&self) -> Result<(), String> {
        if self.shared.guard.expired() {
            return Err(self.fatal().unwrap_or_else(|| Trip::Deadline.message()));
        }
        Ok(())
    }

    fn run_pending_external(
        &mut self,
        _index: usize,
        allowed: bool,
    ) -> Result<PendingScript, String> {
        self.pending_external_step(allowed)
    }

    fn next_timer(&mut self, _index: usize, deadline: u64) -> Result<Option<(u64, u64)>, String> {
        Ok(self.earliest_timer(deadline))
    }

    fn fire_timer(&mut self, _index: usize, at: u64, id: u64) -> Result<(), String> {
        self.shared.state.borrow().clock.advance_to(at);
        self.fire_queued_timer(id)
    }

    fn after_task(&mut self, _index: usize) -> Result<(), String> {
        Ok(())
    }

    fn rest(&mut self, _index: usize) -> Result<bool, String> {
        self.animations_rest()
    }

    fn report(&mut self, message: String) -> Result<(), String> {
        self.push_error(message);
        Ok(())
    }
}

/// 把执行失败分类：守卫已触发即致命；否则取出挂起的 JS 异常转成文本。
fn classify<'js>(ctx: &Ctx<'js>, shared: &Shared, err: rquickjs::Error) -> ExecError {
    let pending = if err.is_exception() {
        Some(ctx.catch())
    } else {
        None
    };
    if let Some(trip) = shared.guard.tripped.get() {
        return ExecError::Fatal(trip.message());
    }
    let text = match pending {
        Some(exc) => error_text(ctx, exc),
        None => err.to_string(),
    };
    ExecError::Script(format!("JS 执行失败：{text}"))
}

/// 异常值转文本：`String(e)`（Error 为 "Name: message"），带调用栈时附在后面。
fn error_text<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> String {
    let stack = match value.as_object().map(|o| o.get::<_, Value>("stack")) {
        Some(Ok(v)) => v
            .as_string()
            .and_then(|s| s.to_string().ok())
            .unwrap_or_default(),
        Some(Err(e)) => {
            if e.is_exception() {
                let _ = ctx.catch();
            }
            String::new()
        }
        None => String::new(),
    };
    let head = match Coerced::<String>::from_js(ctx, value) {
        Ok(s) => s.0,
        Err(_) => {
            let _ = ctx.catch();
            "<无法转成字符串的异常>".to_owned()
        }
    };
    if stack.trim().is_empty() {
        head
    } else {
        format!("{head}\n{}", stack.trim_end())
    }
}

/// 求值结果转成字符串（JS `ToString` 语义），转换失败返回空串。
fn value_to_string<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> String {
    match Coerced::<String>::from_js(ctx, value) {
        Ok(s) => s.0,
        Err(_) => {
            let _ = ctx.catch();
            String::new()
        }
    }
}

enum ScriptSource {
    Skip,
    Error(String),
    Code(String),
}

/// 取 `<script>` 元素要执行的源码（类型不可执行则跳过，外链按沙箱规则读本地文件）。
fn script_source(inner: &HostInner, id: NodeId) -> ScriptSource {
    // 禁用脚本的文档（沙箱）里，任何脚本都不执行（HTML「准备脚本元素」：scripting 禁用即返回）。
    if !inner.config.scripting || !is_executable_script_type(inner.dom.attr(id, "type")) {
        return ScriptSource::Skip;
    }
    if let Some(src) = inner.dom.attr(id, "src") {
        return match load_local_script(&inner.config, src) {
            Ok(code) => ScriptSource::Code(code),
            Err(e) => ScriptSource::Error(e),
        };
    }
    let code = inner.dom.text_content(id);
    if code.trim().is_empty() {
        ScriptSource::Skip
    } else {
        ScriptSource::Code(code)
    }
}

fn is_executable_script_type(ty: Option<&str>) -> bool {
    let Some(raw) = ty else {
        return true;
    };
    let t = raw.trim().to_ascii_lowercase();
    t.is_empty()
        || t == "text/javascript"
        || t == "application/javascript"
        || t == "application/x-javascript"
        || t == "text/ecmascript"
}

/// Windows 保留设备名（任意扩展名都指向设备）。
fn is_windows_device_name(segment: &str) -> bool {
    let stem = segment
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|n| {
            matches!(
                n,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

/// 本地脚本的位置：规范化后的根目录，加上根目录以下逐段的路径（最后一段是脚本文件）。
#[derive(Debug)]
struct ConfinedPath {
    root: PathBuf,
    components: Vec<std::ffi::OsString>,
}

impl ConfinedPath {
    fn full(&self) -> PathBuf {
        let mut p = self.root.clone();
        p.extend(&self.components);
        p
    }
}

/// 把 `<script src>` 解析为根目录内的逐段路径：先做纯字符串层面的校验与规范化（不触碰文件系统），
/// 拒绝任何协议、盘符、绝对路径、UNC、设备名与越出根目录的 `..`，之后才规范化宿主给的根目录与
/// 脚本目录。文件本身不在这里检查：先打开、再校验打开的句柄（[`open_confined`]）。
fn resolve_local_script(config: &ScriptConfig, src: &str) -> Result<ConfinedPath, String> {
    let trimmed = src.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("//")
        || lower.starts_with("\\\\")
        || ["http:", "https:", "ftp:", "ws:", "wss:"]
            .iter()
            .any(|p| lower.starts_with(p))
    {
        return Err(format!("沙箱拒绝联网加载外链脚本：{trimmed}"));
    }
    // 与浏览器一致，查询串与片段不属于文件路径。
    let path_part = trimmed.split(['?', '#']).next().unwrap_or("");
    if path_part.contains(':') {
        return Err(format!("沙箱拒绝带协议或盘符的脚本路径：{trimmed}"));
    }
    if path_part.starts_with('/') || path_part.starts_with('\\') {
        return Err(format!("沙箱拒绝绝对路径脚本：{trimmed}"));
    }
    let mut segments: Vec<&str> = Vec::new();
    for seg in path_part.split(['/', '\\']) {
        match seg {
            "" | "." => {}
            ".." => {
                if segments.pop().is_none() {
                    return Err(format!("沙箱拒绝越界路径脚本：{trimmed}"));
                }
            }
            s if is_windows_device_name(s) || s.ends_with('.') || s.ends_with(' ') => {
                return Err(format!("沙箱拒绝非法脚本文件名：{trimmed}"));
            }
            s => segments.push(s),
        }
    }
    if segments.is_empty() {
        return Err(format!("脚本路径为空：{trimmed}"));
    }
    let Some(base_dir) = &config.base_dir else {
        return Err(format!("未配置本地脚本目录，拒绝加载外链脚本：{trimmed}"));
    };
    let root: &Path = config
        .allowed_script_root
        .as_deref()
        .unwrap_or(base_dir.as_path());
    let mut joined = base_dir.clone();
    joined.extend(&segments);
    // 词法层面先确认仍在根目录内，再访问文件系统。
    if !joined.starts_with(root) {
        return Err(format!(
            "沙箱拒绝越界路径脚本：{} 不在 {} 内",
            joined.display(),
            root.display()
        ));
    }
    // 根目录与脚本目录由宿主给出（不受词典内容控制），规范化后得到脚本目录在根目录下的相对位置；
    // 词典给出的各段（segments）不经 canonicalize，逐段由 open_confined 校验。
    let canon_root =
        fs::canonicalize(root).map_err(|e| format!("脚本根目录无效 {}：{e}", root.display()))?;
    let canon_base = fs::canonicalize(base_dir)
        .map_err(|e| format!("脚本目录无效 {}：{e}", base_dir.display()))?;
    let Ok(base_rel) = canon_base.strip_prefix(&canon_root) else {
        return Err(format!(
            "沙箱拒绝越界路径脚本：{} 不在 {} 内",
            canon_base.display(),
            canon_root.display()
        ));
    };
    let mut components: Vec<std::ffi::OsString> = Vec::new();
    for c in base_rel.components() {
        match c {
            std::path::Component::Normal(name) => components.push(name.to_owned()),
            _ => return Err(format!("脚本目录无效：{}", canon_base.display())),
        }
    }
    components.extend(segments.iter().map(std::ffi::OsString::from));
    Ok(ConfinedPath {
        root: canon_root,
        components,
    })
}

/// 先打开、再校验打开的句柄（issue #70 TOCTOU）：校验的对象就是之后读取的那个文件，
/// 「校验路径」与「读取文件」之间不存在可以把路径换成指向根目录外的窗口。
///
/// 两个平台的行为相同：根目录以下的任何一段是符号链接 / 重解析点（Windows 的目录联接等）都拒绝，
/// 同一份词典在各平台加载到同一组脚本。机制不同：
/// - Windows：从根目录起逐段打开并持有句柄（不共享删除权限，这些目录在持有期间不能被改名、删除
///   或替换），每段以「不跟随重解析点」打开并检查属性，最后同样方式打开文件本身。整条路径在打开
///   文件时被钉住，打开到的必然是根目录内的那个文件；
/// - Unix：逐段拒绝符号链接后打开文件，再把打开的句柄与「此刻根目录内该路径」上的文件比对
///   （设备号 + inode）：两次之间路径被换过就对不上，拒绝。
#[cfg(windows)]
fn open_confined(path: &ConfinedPath) -> Result<fs::File, String> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

    // 不共享删除权限：持有期间别人不能改名 / 删除 / 替换这一段。目录要带 BACKUP_SEMANTICS 才能打开。
    let open = |p: &Path, dir: bool| -> std::io::Result<fs::File> {
        let mut options = fs::OpenOptions::new();
        if dir {
            options
                .access_mode(FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
        } else {
            options
                .read(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        options
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(p)
    };
    let full = path.full();
    let fail = |e: std::io::Error| format!("找不到本地脚本 {}：{e}", full.display());
    let Some((file_name, dirs)) = path.components.split_last() else {
        return Err(format!("脚本路径为空：{}", full.display()));
    };
    // 不跟随重解析点打开后，这一段本身是链接 / 联接时属性里带 REPARSE_POINT。
    let reject_reparse = |handle: &fs::File, at: &Path| -> Result<fs::Metadata, String> {
        let meta = handle.metadata().map_err(fail)?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(format!(
                "沙箱拒绝经符号链接 / 重解析点的脚本路径：{}",
                at.display()
            ));
        }
        Ok(meta)
    };
    let mut prefix = path.root.clone();
    let mut pinned = vec![open(&prefix, true).map_err(fail)?];
    for name in dirs {
        prefix.push(name);
        let handle = open(&prefix, true).map_err(fail)?;
        if !reject_reparse(&handle, &prefix)?.is_dir() {
            return Err(format!("本地脚本路径不是目录：{}", prefix.display()));
        }
        pinned.push(handle);
    }
    prefix.push(file_name);
    let file = open(&prefix, false).map_err(fail)?;
    reject_reparse(&file, &prefix)?;
    // 已拿到文件句柄，之后只从句柄读取；路径上的钉子到此放开。
    drop(pinned);
    Ok(file)
}

#[cfg(not(windows))]
fn open_confined(path: &ConfinedPath) -> Result<fs::File, String> {
    let full = path.full();
    let fail = |e: std::io::Error| format!("找不到本地脚本 {}：{e}", full.display());
    let mut prefix = path.root.clone();
    for name in &path.components {
        prefix.push(name);
        if fs::symlink_metadata(&prefix)
            .map_err(fail)?
            .file_type()
            .is_symlink()
        {
            return Err(format!(
                "沙箱拒绝经符号链接 / 重解析点的脚本路径：{}",
                prefix.display()
            ));
        }
    }
    let file = fs::File::open(&full).map_err(fail)?;
    verify_opened(&file, path, &full)?;
    Ok(file)
}

/// 打开之后的校验：句柄指向的文件必须就是此刻根目录内该路径上的文件。
#[cfg(unix)]
fn verify_opened(file: &fs::File, path: &ConfinedPath, full: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let replaced = || format!("沙箱拒绝在校验期间被替换的脚本路径：{}", full.display());
    let canon = fs::canonicalize(full).map_err(|_| replaced())?;
    if !canon.starts_with(&path.root) {
        return Err(format!(
            "沙箱拒绝越界路径脚本：{} 不在 {} 内",
            canon.display(),
            path.root.display()
        ));
    }
    let opened = file.metadata().map_err(|_| replaced())?;
    let at_path = fs::metadata(&canon).map_err(|_| replaced())?;
    if opened.dev() != at_path.dev() || opened.ino() != at_path.ino() {
        return Err(replaced());
    }
    Ok(())
}

/// 既非 Unix 也非 Windows 的目标（本仓库不构建）：标准库给不出文件身份，只能先校验路径后读取，
/// 保留 TOCTOU 窗口。
#[cfg(not(any(unix, windows)))]
fn verify_opened(_: &fs::File, path: &ConfinedPath, full: &Path) -> Result<(), String> {
    let canon =
        fs::canonicalize(full).map_err(|e| format!("找不到本地脚本 {}：{e}", full.display()))?;
    if !canon.starts_with(&path.root) {
        return Err(format!(
            "沙箱拒绝越界路径脚本：{} 不在 {} 内",
            canon.display(),
            path.root.display()
        ));
    }
    Ok(())
}

fn load_local_script(config: &ScriptConfig, src: &str) -> Result<String, String> {
    if let Some(sources) = &config.script_sources {
        let code = sources.get(src).ok_or("脚本未登记在离线资源表中")?;
        if code.len() as u64 > config.max_script_bytes {
            return Err("离线脚本超过大小上限".into());
        }
        return Ok(code.clone());
    }
    let confined = resolve_local_script(config, src)?;
    let path = confined.full();
    // 先打开、再校验句柄；类型与大小也从同一个句柄读，不再经路径二次查询。
    let file = open_confined(&confined)?;
    let meta = file
        .metadata()
        .map_err(|e| format!("读取本地脚本 {} 失败：{e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("本地脚本不是普通文件：{}", path.display()));
    }
    if meta.len() > config.max_script_bytes {
        return Err(format!(
            "本地脚本 {} 超过大小上限 {} 字节",
            path.display(),
            config.max_script_bytes
        ));
    }
    // 文件可能在 metadata 与读取之间增长，实际读取也要受限。
    use std::io::Read;
    let mut code = String::new();
    file.take(config.max_script_bytes.saturating_add(1))
        .read_to_string(&mut code)
        .map_err(|e| format!("读取本地脚本 {} 失败：{e}", path.display()))?;
    if code.len() as u64 > config.max_script_bytes {
        return Err("本地脚本超过大小上限".into());
    }
    Ok(code)
}

/// 解析 `entry://` / `sound://` 链接：去掉首尾 C0 控制字符与空格、删除内部制表 / 换行
/// （与 URL 解析器一致），协议名大小写不敏感。
pub fn parse_host_href(href: &str) -> Option<HostAction> {
    let cleaned: String = href
        .trim_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    let (scheme, rest) = cleaned.split_once(':')?;
    let target = rest.strip_prefix("//")?;
    if scheme.eq_ignore_ascii_case("entry") {
        Some(HostAction::OpenEntry(target.to_owned()))
    } else if scheme.eq_ignore_ascii_case("sound") {
        Some(HostAction::PlaySound(target.to_owned()))
    } else {
        None
    }
}

/// 只在用户激活期间记录宿主动作，每次激活最多 1 个，总量受 `max_host_actions` 限制。
fn record_host_action(inner: &mut HostInner, href: &str) {
    if href.len() > inner.config.max_host_action_bytes {
        return;
    }
    let Some(action) = parse_host_href(href) else {
        return;
    };
    queue_action(inner, action);
}

fn queue_action(inner: &mut HostInner, action: HostAction) -> bool {
    let Some(remaining) = inner.activation.as_mut() else {
        return false;
    };
    if *remaining == 0 || inner.host_actions.len() >= inner.config.max_host_actions {
        return false;
    }
    *remaining -= 1;
    inner.host_actions.push(action);
    true
}

/// JS 数值能精确表示的最大整数（2^53 - 1）；节点句柄不会超过它。
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

type JsResult<T> = rquickjs::Result<T>;

fn js_string<'js>(ctx: &Ctx<'js>, s: &str) -> JsResult<Value<'js>> {
    rquickjs::String::from_str(ctx.clone(), s).map(rquickjs::String::into_value)
}

fn dom_error_to_js<'js>(ctx: &Ctx<'js>, err: &DomError) -> JsResult<Value<'js>> {
    js_string(ctx, &format!("{}:{err}", err.dom_exception_name()))
}

/// 节点句柄转 JS 数值（不超过 2^53，精确表示）。
fn handle_value<'js>(ctx: &Ctx<'js>, handle: NodeHandle) -> Value<'js> {
    Value::new_number(ctx.clone(), handle as f64)
}

/// 可空节点句柄：`None` 为 -1（垫片据此返回 `null`）。
fn opt_handle_value<'js>(ctx: &Ctx<'js>, handle: Option<NodeHandle>) -> Value<'js> {
    handle.map_or_else(|| Value::new_int(ctx.clone(), -1), |h| handle_value(ctx, h))
}

/// 一组节点 ID 的当前句柄（交给垫片的 JSON 列表）。
fn handles_of(dom: &ScriptDom, ids: &[NodeId]) -> Vec<NodeHandle> {
    ids.iter().map(|&id| dom.handle_of(id)).collect()
}

fn json_value<'js, T: Serialize>(ctx: &Ctx<'js>, v: &T, fallback: &str) -> JsResult<Value<'js>> {
    let json = serde_json::to_string(v).unwrap_or_else(|_| fallback.to_owned());
    js_string(ctx, &json)
}

fn arg<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], idx: usize) -> Value<'js> {
    args.get(idx)
        .cloned()
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()))
}

fn arg_num<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], idx: usize) -> JsResult<f64> {
    Coerced::<f64>::from_js(ctx, arg(ctx, args, idx)).map(|c| c.0)
}

fn arg_i32<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], idx: usize) -> JsResult<i32> {
    Coerced::<i32>::from_js(ctx, arg(ctx, args, idx)).map(|c| c.0)
}

fn arg_bool<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], idx: usize) -> JsResult<bool> {
    Coerced::<bool>::from_js(ctx, arg(ctx, args, idx)).map(|c| c.0)
}

fn arg_str<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], idx: usize) -> JsResult<String> {
    Coerced::<String>::from_js(ctx, arg(ctx, args, idx)).map(|c| c.0)
}

/// 读取节点句柄参数（只接受不超过 2^53 - 1 的非负整数；是否指向存活节点在取到 DOM 后
/// 由 [`ScriptDom::resolve`] 校验）。
fn arg_node<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], idx: usize) -> JsResult<NodeHandle> {
    let n = arg_num(ctx, args, idx)?;
    if n.is_finite() && n >= 0.0 && n.fract() == 0.0 && n <= MAX_SAFE_INTEGER {
        Ok(n as NodeHandle)
    } else {
        Err(Exception::throw_range(ctx, "无效节点句柄"))
    }
}

/// 在宿主状态上执行闭包：先检查墙钟 / 取消，再以 `try_borrow_mut` 取状态（重入时报错而非 panic）。
/// 闭包里的长循环经 [`crate::interrupt`] 询问同一检查，被中断时结果作废、这里同样抛错。
/// 超时后这里抛出的错误即使被脚本捕获，引擎也会在下一个轮询点再次中断。
fn with_inner<'js, R>(
    ctx: &Ctx<'js>,
    shared: &Shared,
    f: impl FnOnce(&mut HostInner) -> R,
) -> JsResult<R> {
    if shared.guard.expired() {
        return Err(Exception::throw_internal(ctx, "脚本执行超过墙钟上限"));
    }
    let result = {
        let mut guard = shared
            .state
            .try_borrow_mut()
            .map_err(|_| Exception::throw_message(ctx, "宿主状态重入"))?;
        f(&mut guard)
    };
    if shared.guard.tripped.get().is_some() {
        return Err(Exception::throw_internal(ctx, "脚本执行超过墙钟上限"));
    }
    Ok(result)
}

/// 句柄无效（伪造、越界、节点已回收或代际不符）时抛出的异常：垫片的
/// `DOMException('…', 'InvalidStateError')`；垫片尚未交出构造函数时退回 `TypeError`。
fn invalid_node_error<'js>(ctx: &Ctx<'js>, shared: &Shared, handle: NodeHandle) -> rquickjs::Error {
    let msg = format!("节点句柄 {handle} 无效（伪造、越界或节点已被回收）");
    let factory = shared.invalid_node_error.borrow().clone();
    if let Some(factory) = factory {
        return match factory
            .restore(ctx)
            .and_then(|f| f.call::<_, Value>((msg.as_str(),)))
        {
            Ok(exception) => ctx.throw(exception),
            // 构造途中被中断等：原样上抛。
            Err(e) => e,
        };
    }
    Exception::throw_type(ctx, &msg)
}

/// 解析一组句柄后在宿主状态上执行闭包；任一句柄无效时抛 [`invalid_node_error`]，闭包不执行。
fn with_nodes<'js, const N: usize, R>(
    ctx: &Ctx<'js>,
    shared: &Shared,
    handles: [NodeHandle; N],
    f: impl FnOnce(&mut HostInner, [NodeId; N]) -> R,
) -> JsResult<R> {
    let result = with_inner(ctx, shared, |inner| {
        let mut ids = [0; N];
        for (slot, &h) in ids.iter_mut().zip(handles.iter()) {
            *slot = inner.dom.resolve(h).map_err(|_| h)?;
        }
        Ok(f(inner, ids))
    })?;
    result.map_err(|bad| invalid_node_error(ctx, shared, bad))
}

/// 单个句柄的 [`with_nodes`]。
fn with_node<'js, R>(
    ctx: &Ctx<'js>,
    shared: &Shared,
    handle: NodeHandle,
    f: impl FnOnce(&mut HostInner, NodeId) -> R,
) -> JsResult<R> {
    with_nodes(ctx, shared, [handle], |inner, [id]| f(inner, id))
}

/// 读取型原生函数：解析句柄后在只读 DOM 上计算结果（纯 Rust 数据，JS 值在借用结束后再创建）。
fn read_node<'js, R>(
    ctx: &Ctx<'js>,
    shared: &Shared,
    handle: NodeHandle,
    f: impl FnOnce(&ScriptDom, NodeId) -> R,
) -> JsResult<R> {
    with_node(ctx, shared, handle, |inner, id| f(&inner.dom, id))
}

/// 创建型原生函数：成功返回新节点句柄，失败返回 `"Name:message"` 由垫片抛 DOMException。
fn create_with<'js>(
    ctx: &Ctx<'js>,
    shared: &Shared,
    f: impl FnOnce(&mut ScriptDom) -> Result<NodeId, DomError>,
) -> JsResult<Value<'js>> {
    match with_inner(ctx, shared, |inner| {
        f(&mut inner.dom).map(|id| inner.dom.handle_of(id))
    })? {
        Ok(handle) => Ok(handle_value(ctx, handle)),
        Err(e) => dom_error_to_js(ctx, &e),
    }
}

/// 变更型原生函数：成功返回 `undefined`，失败返回 `"Name:message"`。
fn unit_or_dom_error<'js, T>(ctx: &Ctx<'js>, r: Result<T, DomError>) -> JsResult<Value<'js>> {
    match r {
        Ok(_) => Ok(Value::new_undefined(ctx.clone())),
        Err(e) => dom_error_to_js(ctx, &e),
    }
}

// 有媒体环境时，私有字段分别保存原始查询与 CSSOM 文本。没有布局提供者且
// 不跟踪视口的独立脚本没有可求值的媒体环境，沿用无桥接的初始化和内存计费。
fn media_query_shim(source: &str, enabled: bool) -> String {
    if enabled {
        source
            .replace("/* HOST_QUERY_FIELDS */", "#source; #media;")
            .replace("/* HOST_QUERY_INIT */", "this.#source = media; this.#media = native.serializeMedia(media);")
            .replace("this._media /* HOST_QUERY_TEXT */", "this.#media")
            .replace("this._media /* HOST_QUERY_SOURCE */", "this.#source")
            .replace("/* HOST_QUERY_ARGUMENT */", "if (!arguments.length || typeof query === 'symbol') throw new NativeTypeError('Invalid media query');")
    } else {
        source.replace(
            "/* HOST_QUERY_INIT */",
            "defineMethod(this, '_media', media);",
        )
    }
}

// 只有编译期内嵌的文本可以进入表。配置中的命令名、页面、原生桥、文档句柄、
// 设备参数和 JS 对象始终留在当前会话。布局分三种，另有媒体和卡片两个开关。
#[derive(Clone, Copy)]
struct DomModules {
    live: bool,
    media: bool,
    commands: bool,
}

impl DomModules {
    const COUNT: usize = 3 * 2 * 2;

    fn slot(self, enable_reveal: bool) -> usize {
        let window = if self.live {
            2
        } else {
            usize::from(enable_reveal)
        };
        window * 4 + usize::from(self.media) * 2 + usize::from(self.commands)
    }
}

type BuiltinSource = std::borrow::Cow<'static, str>;

fn prepared_dom(config: &ScriptConfig, enable_reveal: bool) -> BuiltinSource {
    static SOURCES: [std::sync::OnceLock<BuiltinSource>; DomModules::COUNT] =
        [const { std::sync::OnceLock::new() }; DomModules::COUNT];
    let features = DomModules {
        live: config.live_viewport,
        media: config.media_requests,
        commands: !config.card_commands.is_empty(),
    };
    let build = || assemble_dom(dom_shim_source(config), features, enable_reveal);
    // P16 的填充样本必须真正走源码编译，不允许被先前的普通会话命中。
    #[cfg(test)]
    if config.shim_padding != 0 {
        return build();
    }
    let source = SOURCES[features.slot(enable_reveal)].get_or_init(build);
    std::borrow::Cow::Borrowed(source.as_ref())
}

fn assemble_dom(
    mut source: BuiltinSource,
    features: DomModules,
    enable_reveal: bool,
) -> BuiltinSource {
    // 只组合编译时内置的代码。未启用的会话不分配新增类、闭包或原生桥。
    if features.live {
        source = std::borrow::Cow::Owned(
            source
                .replace("/* HOST_VIEWPORT */", include_str!("viewport_shim.js"))
                .replace(
                    "/* HOST_QUERY */",
                    "observeQuery(this, this.#source, this.#media);",
                )
                .replace(
                    "/* HOST_REMOVE_EMPTY */",
                    r#"
                    if (!kept.length) {
                      mapDelete(map, type);
                      let active = false;
                      mapForEach(map, () => { active = true; });
                      if (!active) mapDelete(listenerMap, target);
                    }
                "#,
                )
                .replace("/* HOST_VIEWPORT_HOOK */", "fireViewport, hostScrollTo, hostScrollInput,")
                .replace(
                    "/* HOST_VIEWPORT_ENTRY */",
                    "fireViewport: webHooks.fireViewport, hostScrollTo: webHooks.hostScrollTo, hostScrollInput: webHooks.hostScrollInput,",
                ),
        );
    }
    if features.media {
        source = std::borrow::Cow::Owned(
            source
                .replace("/* HOST_MEDIA_INTERFACES */", include_str!("media_shim.js"))
                .replace(
                    "/* HOST_MEDIA_WRAPPER */",
                    r#"
              if (info.tag === 'audio') objectSetPrototypeOf(inst, HTMLAudioElement.prototype);
              if (info.tag === 'video') objectSetPrototypeOf(inst, HTMLVideoElement.prototype);
            "#,
                ),
        );
    }
    if features.commands {
        source = std::borrow::Cow::Owned(source.replace(
            "/* HOST_CARD_COMMAND */",
            r#"
          global.pycmd = function pycmd(command) {
            if (typeof command === 'string') native.cardCommand(command);
          };
        "#,
        ));
    }
    if enable_reveal {
        source = std::borrow::Cow::Owned(scroll_api_shim(&source));
    }
    source
}

fn prepared_animation(realtime: bool) -> &'static str {
    let base = compact_anim_shim();
    if !realtime {
        return base;
    }
    static SAMPLE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SAMPLE.get_or_init(|| {
        base.replace(
            "/* HOST_ANIMATION_FRAME */",
            concat!("sample:", include_str!("frame_sample.js"), ","),
        )
    })
}

/// 求值垫片得到初始化函数，以 (globalThis, 私有原生桥, 选项) 调用，取回宿主入口。
fn install_shim<'js>(
    ctx: &Ctx<'js>,
    shared: &Rc<Shared>,
    time_origin: u64,
    max_error_bytes: usize,
) -> JsResult<(HostEntry, Persistent<Function<'static>>)> {
    let bridge = build_native_bridge(ctx, shared)?;
    // 包宿主在执行页面脚本前绑定布局提供者，是否创建滚动入口与媒体环境一致。
    let enable_reveal = shared.state.borrow().config.media_environment();
    let source = prepared_dom(&shared.state.borrow().config, enable_reveal);
    let main = shared.realm == 0;
    let init: Function = ctx.eval_with_options(&*source, shim_eval_options(main))?;
    drop(source);
    let options = Object::new(ctx.clone())?;
    options.set("virtualEpoch", time_origin as f64)?;
    // 垫片上报错误前先按这个 UTF-16 长度截断，避免把超大异常文本整份复制进 Rust。
    options.set("maxErrorChars", max_error_bytes as f64)?;
    let document = {
        let inner = shared.state.borrow();
        inner.dom.handle_of(inner.dom.document)
    };
    options.set("documentHandle", document as f64)?;
    options.set("scripting", shared.state.borrow().config.scripting)?;
    let dpr = shared.state.borrow().config.device_pixel_ratio;
    options.set(
        "devicePixelRatio",
        if dpr.is_finite() && dpr > 0.0 {
            dpr
        } else {
            1.0
        },
    )?;
    let entry: Object = init.call((ctx.globals(), bridge.clone(), options))?;
    let hooks: Object = entry.get("animationHooks")?;
    let realtime = shared.state.borrow().config.realtime;
    let anim_init: Function =
        ctx.eval_with_options(prepared_animation(realtime), shim_eval_options(main))?;
    let anim_entry: Object = anim_init.call((ctx.globals(), bridge, hooks))?;
    let get_anim_fn = |name: &str| -> JsResult<Persistent<Function<'static>>> {
        let f: Function = anim_entry.get(name)?;
        Ok(Persistent::save(ctx, f))
    };
    let get_fn = |name: &str| -> JsResult<Persistent<Function<'static>>> {
        let f: Function = entry.get(name)?;
        Ok(Persistent::save(ctx, f))
    };
    let host_entry = HostEntry {
        fire_dom_content_loaded: get_fn("fireDomContentLoaded")?,
        fire_load: get_fn("fireLoad")?,
        fire_viewport: shared
            .state
            .borrow()
            .config
            .live_viewport
            .then(|| get_fn("fireViewport"))
            .transpose()?,
        host_scroll_input: shared
            .state
            .borrow()
            .config
            .live_viewport
            .then(|| get_fn("hostScrollInput"))
            .transpose()?,
        host_scroll_to: shared
            .state
            .borrow()
            .config
            .live_viewport
            .then(|| get_fn("hostScrollTo"))
            .transpose()?,
        dispatch_click: get_fn("dispatchClick")?,
        dispatch_focus: get_fn("dispatchFocus")?,
        dispatch_details: get_fn("dispatchDetails")?,
        dispatch_value: get_fn("dispatchValue")?,
        // 在页面脚本运行前保存原始 scrollTo，页面重写全局绑定不能改变宿主操作。
        scroll_to: Persistent::save(ctx, ctx.globals().get::<_, Function>("scrollTo")?),
        invoke_timer: get_fn("invokeTimer")?,
        dispatch_script_event: get_fn("dispatchScriptEvent")?,
        deliver_message: get_fn("deliverMessage")?,
        animations_sync: get_anim_fn("sync")?,
        animations_rest: get_anim_fn("rest")?,
        animations_flush: get_anim_fn("flush")?,
        animations_sample: realtime.then(|| get_anim_fn("sample")).transpose()?,
        export_animations: get_anim_fn("exportJson")?,
    };
    let wrap_node = get_fn("wrapNode")?;
    // 最后一步才存进 Shared：之后 Worker 一定建成，由它的 Drop 负责清空。
    *shared.invalid_node_error.borrow_mut() = Some(get_fn("invalidNodeError")?);
    Ok((host_entry, wrap_node))
}

type NativeFn = for<'js> fn(&Ctx<'js>, &Shared, &[Value<'js>]) -> JsResult<Value<'js>>;

/// 原生桥：普通对象，只作为参数交给垫片初始化函数，不挂到任何全局对象上。
fn build_native_bridge<'js>(ctx: &Ctx<'js>, shared: &Rc<Shared>) -> JsResult<Object<'js>> {
    let functions: &[(&str, NativeFn)] = &[
        ("getNodeInfoJson", native_get_node_info),
        ("getSpecialNode", native_get_special_node),
        ("createSubDocument", native_create_sub_document),
        ("createElem", native_create_elem),
        ("createText", native_create_text),
        ("createComment", native_create_comment),
        ("createFragment", native_create_fragment),
        ("getAttr", native_get_attr),
        ("setAttr", native_set_attr),
        ("removeAttr", native_remove_attr),
        ("hasAttr", native_has_attr),
        ("getCompatMode", native_get_compat_mode),
        ("getAttrsJson", native_get_attrs_json),
        ("getText", native_get_text),
        ("setText", native_set_text),
        ("getInnerHtml", native_get_inner_html),
        ("setInnerHtml", native_set_inner_html),
        ("getOuterHtml", native_get_outer_html),
        ("getParent", native_get_parent),
        ("getSibling", native_get_sibling),
        ("getChildNodesJson", native_get_child_nodes_json),
        ("getChildrenJson", native_get_children_json),
        ("appendChild", native_append_child),
        ("insertBefore", native_insert_before),
        ("removeChild", native_remove_child),
        ("replaceChild", native_replace_child),
        ("cloneNode", native_clone_node),
        ("contains", native_contains),
        ("isConnected", native_is_connected),
        ("comparePos", native_compare_pos),
        ("getById", native_get_by_id),
        ("getByTagJson", native_get_by_tag_json),
        ("getByClassJson", native_get_by_class_json),
        ("queryOne", native_query_one),
        ("queryAllJson", native_query_all_json),
        ("matches", native_matches),
        ("getComputedStyleJson", native_get_computed_style_json),
        ("animSyncJson", native_anim_sync_json),
        ("getRectJson", native_get_rect_json),
        ("activateAnchor", native_activate_anchor),
        ("navigate", native_navigate),
        ("reportError", native_report_error),
        ("consoleMessage", native_console_message),
        ("scheduleTimer", native_schedule_timer),
        ("cancelTimer", native_cancel_timer),
        ("now", native_now),
        ("random", native_random),
        ("arrayLength", native_array_length),
        ("checkpoint", native_checkpoint),
        ("frameRealm", native_frame_realm),
        ("selfRealm", native_self_realm),
        ("parentRealm", native_parent_realm),
        ("topRealm", native_top_realm),
        ("childRealmsJson", native_child_realms_json),
        ("realmWindow", native_realm_window),
        ("realmOrigin", native_realm_origin),
        ("frameElement", native_frame_element),
        ("postMessage", native_post_message),
    ];
    let bridge = Object::new(ctx.clone())?;
    let media = shared
        .state
        .borrow()
        .config
        .media_requests
        .then_some(("playMedia", native_play_media as NativeFn));
    let card = (!shared.state.borrow().config.card_commands.is_empty())
        .then_some(("cardCommand", native_card_command as NativeFn));
    for (name, f) in functions.iter().copied().chain(media).chain(card) {
        let sh = Rc::clone(shared);
        let func = Function::new(ctx.clone(), move |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
            f(&ctx, &sh, &args.0)
        })?
        .with_name(name)?;
        bridge.set(name, func)?;
    }
    web_api::extend_bridge(ctx, shared, &bridge)?;
    Ok(bridge)
}

/// 垫片为节点建包装对象时调用（`wrapNode` 是节点交给脚本的唯一入口）：同时把节点标记为
/// 已暴露，此后它不会被回收、槽位不会被复用。
fn native_get_node_info<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let json = with_node(ctx, sh, h, |inner, id| {
        inner.dom.mark_exposed(id);
        let dom = &inner.dom;
        serde_json::json!({
            "nodeType": dom.nodes[id].kind.node_type(),
            "tag": dom.tag_name(id).unwrap_or(""),
        })
        .to_string()
    })?;
    js_string(ctx, &json)
}

fn native_get_special_node<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let name = arg_str(ctx, args, 1)?;
    let found = read_node(ctx, sh, h, |dom, id| {
        dom.special_node(id, &name).map(|n| dom.handle_of(n))
    })?;
    Ok(opt_handle_value(ctx, found))
}

fn native_create_sub_document<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    _: &[Value<'js>],
) -> JsResult<Value<'js>> {
    create_with(ctx, sh, ScriptDom::create_sub_document)
}

fn native_create_elem<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let tag = arg_str(ctx, args, 0)?;
    create_with(ctx, sh, |dom| dom.create_element(&tag))
}

fn native_create_text<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let text = arg_str(ctx, args, 0)?;
    create_with(ctx, sh, |dom| dom.create_text(&text))
}

fn native_create_comment<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let text = arg_str(ctx, args, 0)?;
    create_with(ctx, sh, |dom| dom.create_comment(&text))
}

fn native_create_fragment<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    _: &[Value<'js>],
) -> JsResult<Value<'js>> {
    create_with(ctx, sh, ScriptDom::create_fragment)
}

fn native_get_attr<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let name = arg_str(ctx, args, 1)?;
    if name == "style" && args.len() > 2 && arg_bool(ctx, args, 2)? {
        let saved = read_node(ctx, sh, h, |dom, id| {
            dom.inline_groups(id).map(<[_]>::to_vec)
        })?;
        return json_value(ctx, &saved, "null");
    }
    match read_node(ctx, sh, h, |dom, id| dom.attr(id, &name).map(str::to_owned))? {
        Some(v) => js_string(ctx, &v),
        None => Ok(Value::new_null(ctx.clone())),
    }
}

fn native_set_attr<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let name = arg_str(ctx, args, 1)?;
    let val = arg_str(ctx, args, 2)?;
    // 垫片只在通过 CSSOM 更新成组行内声明时附加长属性。与可见属性一次提交或全部失败。
    let entries = if args.len() > 3 && name == "style" {
        let json = arg_str(ctx, args, 3)?;
        Some(
            serde_json::from_str(&json)
                .map_err(|_| Exception::throw_type(ctx, "无效的 CSSOM 声明"))?,
        )
    } else {
        None
    };
    let r = with_node(ctx, sh, h, |inner, id| {
        inner.dom.set_attribute_data(id, &name, &val, entries)
    })?;
    unit_or_dom_error(ctx, r)
}

fn native_remove_attr<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let name = arg_str(ctx, args, 1)?;
    with_node(ctx, sh, h, |inner, id| inner.dom.remove_attr(id, &name))?;
    Ok(Value::new_undefined(ctx.clone()))
}

fn native_has_attr<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let name = arg_str(ctx, args, 1)?;
    let has = read_node(ctx, sh, h, |dom, id| dom.has_attr(id, &name))?;
    Ok(Value::new_bool(ctx.clone(), has))
}

/// `document.compatMode`（DOM §4.5）：主文档处于完整 quirks 模式时为 `BackCompat`，
/// 其余（no-quirks、limited-quirks、`createHTMLDocument` 建的子文档）为 `CSS1Compat`。
fn native_get_compat_mode<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let back = read_node(ctx, sh, h, |dom, id| {
        id == dom.document && dom.in_quirks_mode()
    })?;
    js_string(ctx, if back { "BackCompat" } else { "CSS1Compat" })
}

fn native_get_attrs_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let pairs = read_node(ctx, sh, h, |dom, id| dom.attrs_pairs(id))?;
    json_value(ctx, &pairs, "[]")
}

fn native_get_text<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let text = read_node(ctx, sh, h, |dom, id| dom.text_content(id))?;
    js_string(ctx, &text)
}

fn native_set_text<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let val = arg_str(ctx, args, 1)?;
    let r = with_node(ctx, sh, h, |inner, id| inner.dom.set_text_content(id, &val))?;
    unit_or_dom_error(ctx, r)
}

fn native_get_inner_html<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let html = read_node(ctx, sh, h, |dom, id| dom.inner_html(id))?;
    js_string(ctx, &html)
}

fn native_set_inner_html<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let html = arg_str(ctx, args, 1)?;
    let r = with_node(ctx, sh, h, |inner, id| {
        inner.dom.set_inner_html(id, &html).map(|inserted| {
            // innerHTML 插入的脚本按规范永不执行（即使之后被移动）。
            for root in inserted {
                for s in inner.dom.script_elements_in(root) {
                    inner.started_scripts.insert(s);
                }
            }
        })
    })?;
    unit_or_dom_error(ctx, r)
}

fn native_get_outer_html<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let html = read_node(ctx, sh, h, |dom, id| dom.outer_html(id))?;
    js_string(ctx, &html)
}

fn native_get_parent<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let parent = read_node(ctx, sh, h, |dom, id| {
        dom.nodes[id].parent.map(|p| dom.handle_of(p))
    })?;
    Ok(opt_handle_value(ctx, parent))
}

fn native_get_sibling<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let delta = arg_i32(ctx, args, 1)?;
    let elems_only = arg_bool(ctx, args, 2)?;
    let sib = read_node(ctx, sh, h, |dom, id| {
        dom.sibling(id, delta, elems_only).map(|s| dom.handle_of(s))
    })?;
    Ok(opt_handle_value(ctx, sib))
}

fn native_get_child_nodes_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let ids = read_node(ctx, sh, h, |dom, id| {
        handles_of(dom, &dom.nodes[id].children)
    })?;
    json_value(ctx, &ids, "[]")
}

fn native_get_children_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let ids = read_node(ctx, sh, h, |dom, id| {
        handles_of(dom, &dom.element_children(id))
    })?;
    json_value(ctx, &ids, "[]")
}

/// 插入类原生函数的公共尾部：变更成功后同步执行新连入文档的内联 `<script>`，
/// 外链脚本排入异步队列。返回值交给垫片（`undefined` 或 `"Name:message"`）。
fn finish_insertion<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    result: Result<Vec<NodeId>, DomError>,
) -> JsResult<Value<'js>> {
    let inserted = match result {
        Ok(v) => v,
        Err(e) => return dom_error_to_js(ctx, &e),
    };
    let to_run = with_inner(ctx, sh, |inner| {
        let mut out = Vec::new();
        for root in inserted {
            if !inner.dom.is_connected(root) {
                continue;
            }
            for s in inner.dom.script_elements_in(root) {
                if inner.started_scripts.insert(s) {
                    out.push(s);
                }
            }
        }
        out
    })?;
    for script_id in to_run {
        let source = with_inner(ctx, sh, |inner| {
            // 前一个动态脚本可能已把它移出文档。
            if !inner.dom.is_connected(script_id) {
                return ScriptSource::Skip;
            }
            if inner.config.scripting
                && inner.dom.attr(script_id, "src").is_some()
                && is_executable_script_type(inner.dom.attr(script_id, "type"))
            {
                inner.pending_external.push_back(script_id);
                return ScriptSource::Skip;
            }
            script_source(inner, script_id)
        })?;
        match source {
            ScriptSource::Skip => {}
            ScriptSource::Error(msg) => with_inner(ctx, sh, |inner| inner.push_error(msg))?,
            ScriptSource::Code(code) => {
                // 与浏览器一致：被插入脚本的异常只上报，不抛给执行插入的调用方；
                // 中断（墙钟 / 预算 / 取消）保持挂起继续上抛，终止整个调用。
                if let Err(e) = ctx.eval_with_options::<(), _>(code, script_eval_options()) {
                    if sh.guard.tripped.get().is_some() {
                        return Err(e);
                    }
                    let text = if e.is_exception() {
                        let exc = ctx.catch();
                        error_text(ctx, exc)
                    } else {
                        e.to_string()
                    };
                    with_inner(ctx, sh, |inner| {
                        inner.push_error(format!("JS 执行失败：{text}"));
                    })?;
                }
            }
        }
    }
    Ok(Value::new_undefined(ctx.clone()))
}

fn native_append_child<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let parent = arg_node(ctx, args, 0)?;
    let child = arg_node(ctx, args, 1)?;
    let result = with_nodes(ctx, sh, [parent, child], |inner, [p, c]| {
        inner.dom.append_child(p, c)
    })?;
    finish_insertion(ctx, sh, result)
}

fn native_insert_before<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let parent = arg_node(ctx, args, 0)?;
    let child = arg_node(ctx, args, 1)?;
    let ref_raw = arg_num(ctx, args, 2)?;
    let result = if ref_raw < 0.0 {
        with_nodes(ctx, sh, [parent, child], |inner, [p, c]| {
            inner.dom.insert_before(p, c, None)
        })?
    } else {
        let ref_child = arg_node(ctx, args, 2)?;
        with_nodes(ctx, sh, [parent, child, ref_child], |inner, [p, c, r]| {
            inner.dom.insert_before(p, c, Some(r))
        })?
    };
    finish_insertion(ctx, sh, result)
}

fn native_remove_child<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let parent = arg_node(ctx, args, 0)?;
    let child = arg_node(ctx, args, 1)?;
    let r = with_nodes(ctx, sh, [parent, child], |inner, [p, c]| {
        inner.dom.remove_child(p, c)
    })?;
    unit_or_dom_error(ctx, r)
}

fn native_replace_child<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let parent = arg_node(ctx, args, 0)?;
    let new_c = arg_node(ctx, args, 1)?;
    let old_c = arg_node(ctx, args, 2)?;
    let result = with_nodes(ctx, sh, [parent, new_c, old_c], |inner, [p, n, o]| {
        inner.dom.replace_child(p, n, o)
    })?;
    finish_insertion(ctx, sh, result)
}

fn native_clone_node<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let deep = arg_bool(ctx, args, 1)?;
    let r = with_node(ctx, sh, h, |inner, id| {
        let dom = &mut inner.dom;
        dom.clone_node(id, deep).map(|c| dom.handle_of(c))
    })?;
    match r {
        Ok(handle) => Ok(handle_value(ctx, handle)),
        Err(e) => dom_error_to_js(ctx, &e),
    }
}

fn native_contains<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let a = arg_node(ctx, args, 0)?;
    let b = arg_node(ctx, args, 1)?;
    let r = with_nodes(ctx, sh, [a, b], |inner, [a, b]| inner.dom.contains(a, b))?;
    Ok(Value::new_bool(ctx.clone(), r))
}

fn native_is_connected<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let r = read_node(ctx, sh, h, |dom, id| dom.is_connected(id))?;
    Ok(Value::new_bool(ctx.clone(), r))
}

fn native_compare_pos<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let a = arg_node(ctx, args, 0)?;
    let b = arg_node(ctx, args, 1)?;
    let r = with_nodes(ctx, sh, [a, b], |inner, [a, b]| {
        i32::from(inner.dom.compare_document_position(a, b))
    })?;
    Ok(Value::new_int(ctx.clone(), r))
}

fn native_get_by_id<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let target = arg_str(ctx, args, 1)?;
    let found = read_node(ctx, sh, h, |dom, root| {
        dom.get_element_by_id(root, &target)
            .map(|n| dom.handle_of(n))
    })?;
    Ok(opt_handle_value(ctx, found))
}

fn native_get_by_tag_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let tag = arg_str(ctx, args, 1)?;
    let ids = read_node(ctx, sh, h, |dom, root| {
        handles_of(dom, &dom.get_elements_by_tag_name(root, &tag))
    })?;
    json_value(ctx, &ids, "[]")
}

fn native_get_by_class_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let cls = arg_str(ctx, args, 1)?;
    let ids = read_node(ctx, sh, h, |dom, root| {
        handles_of(dom, &dom.get_elements_by_class_name(root, &cls))
    })?;
    json_value(ctx, &ids, "[]")
}

fn native_query_one<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let sel = arg_str(ctx, args, 1)?;
    match read_node(ctx, sh, h, |dom, root| {
        dom.query_selector(root, &sel)
            .map(|found| found.map(|n| dom.handle_of(n)))
    })? {
        Ok(found) => Ok(opt_handle_value(ctx, found)),
        Err(e) => Err(Exception::throw_syntax(ctx, &e)),
    }
}

fn native_query_all_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let sel = arg_str(ctx, args, 1)?;
    match read_node(ctx, sh, h, |dom, root| {
        dom.query_selector_all(root, &sel)
            .map(|ids| handles_of(dom, &ids))
    })? {
        Ok(ids) => json_value(ctx, &ids, "[]"),
        Err(e) => Err(Exception::throw_syntax(ctx, &e)),
    }
}

fn native_matches<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let sel = arg_str(ctx, args, 1)?;
    match read_node(ctx, sh, h, |dom, id| {
        crate::selector::matches_selector_list(dom, id, &sel)
    })? {
        Ok(m) => Ok(Value::new_bool(ctx.clone(), m)),
        Err(e) => Err(Exception::throw_syntax(ctx, &e)),
    }
}

fn native_get_computed_style_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let map = read_node(ctx, sh, h, |dom, id| dom.computed_style_map(id))?;
    json_value(ctx, &map, "{}")
}

/// 样式变更事件：全文档级联一次，返回 CSS 动画列表与新触发的过渡（见 [`crate::anim::sync`]）。
fn native_anim_sync_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let times = if args.is_empty() {
        String::new()
    } else {
        arg_str(ctx, args, 0)?
    };
    // Web Animations 的 getAnimations() 本身要求结算待处理样式。
    // 父文档可在同一任务中改动框架，不能依赖调用方先读取几何。
    web_api::sync_embedded(sh);
    let report = with_inner(ctx, sh, |inner| {
        crate::anim::sync(
            &inner.dom,
            &mut inner.anim,
            &times,
            inner.config.layout_provider.as_deref(),
        )
    })?;
    json_value(ctx, &report, "{\"unchanged\":true}")
}

fn native_get_rect_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    // 若节点未挂树或自身/祖先 display: none 则返回全零框（对齐 jQuery `:visible` 判定）。
    let visible = read_node(ctx, sh, h, |dom, id| dom.is_rendered(id))?;
    let (w, h) = if visible { (100.0, 20.0) } else { (0.0, 0.0) };
    let json = serde_json::json!({
        "x": 0.0, "y": 0.0, "top": 0.0, "left": 0.0,
        "width": w, "height": h, "right": w, "bottom": h
    })
    .to_string();
    js_string(ctx, &json)
}

/// 点击事件未被取消时超链接（`<a href>` / `<area href>`）的默认动作：沿祖先找最近的 `<a>` / `<area>`，
/// 它是超链接时在用户激活期间记录宿主动作。
fn native_activate_anchor<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    with_node(ctx, sh, h, |inner, id| {
        let mut cur = Some(id);
        while let Some(nid) = cur {
            match inner.dom.tag_name(nid) {
                Some("a" | "area") => {
                    if fl_selectors::tree::is_hyperlink(&inner.dom, nid) {
                        if let Some(href) = inner.dom.attr(nid, "href").map(str::to_owned) {
                            record_host_action(inner, &href);
                        }
                    }
                    break;
                }
                Some(_) => cur = inner.dom.nodes[nid].parent,
                None => break,
            }
        }
    })?;
    Ok(Value::new_undefined(ctx.clone()))
}

/// 只允许音频元素在宿主点击中提交一个 sound:// 动作。页面给出的 URL 不用于打开文件或网络。
fn native_play_media<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let handle = arg_node(ctx, args, 0)?;
    let accepted = with_node(ctx, sh, handle, |inner, id| {
        let accepted = media_action(inner, id).is_some_and(|action| queue_action(inner, action));
        if !accepted {
            inner.media_denied = inner.media_denied.saturating_add(1);
        }
        accepted
    })?;
    Ok(Value::new_bool(ctx.clone(), accepted))
}

fn media_action(inner: &HostInner, id: NodeId) -> Option<HostAction> {
    if inner.activation? == 0 || inner.dom.tag_name(id) != Some("audio") {
        return None;
    }
    let src = inner.dom.attr(id, "src").or_else(|| {
        inner.dom.nodes[id]
            .children
            .iter()
            .filter(|&&child| inner.dom.tag_name(child) == Some("source"))
            .find_map(|&child| inner.dom.attr(child, "src"))
    })?;
    if src.len() > inner.config.max_host_action_bytes {
        return None;
    }
    match parse_host_href(src)? {
        HostAction::PlaySound(sound) if !sound.trim().is_empty() => {
            Some(HostAction::PlaySound(sound))
        }
        _ => None,
    }
}

fn native_card_command<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let command = arg_str(ctx, args, 0)?;
    with_inner(ctx, sh, |inner| {
        if !command.is_empty()
            && command.len() <= inner.config.max_host_action_bytes
            && inner.config.card_commands.contains(&command)
        {
            queue_action(inner, HostAction::CardCommand(command));
        }
    })?;
    Ok(Value::new_undefined(ctx.clone()))
}

fn native_navigate<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let href = arg_str(ctx, args, 0)?;
    with_inner(ctx, sh, |inner| record_host_action(inner, &href))?;
    Ok(Value::new_undefined(ctx.clone()))
}

/// Console 与未捕获异常分开统计。将键锁定为常量，避免不同页面标签累积到宿主堆中。
fn record_console(report: &mut ConsoleReport, level: &str, depth: usize, elapsed: u64) {
    const LEVELS: &[&str] = &[
        "assert",
        "clear",
        "debug",
        "error",
        "info",
        "log",
        "table",
        "trace",
        "warn",
        "dir",
        "dirxml",
        "count",
        "countReset",
        "group",
        "groupCollapsed",
        "timeLog",
        "timeEnd",
    ];
    if let Some(&key) = LEVELS.iter().find(|&&item| item == level) {
        let entry = report.messages.entry(key).or_default();
        *entry = entry.saturating_add(1);
        report.max_group_depth = report.max_group_depth.max(depth);
        report.max_timer_ms = report.max_timer_ms.max(elapsed);
    }
}

fn native_console_message<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let level = arg_str(ctx, args, 0)?;
    let depth = arg_num(ctx, args, 1)? as usize;
    let elapsed = arg_num(ctx, args, 2)? as u64;
    with_inner(ctx, sh, |inner| {
        record_console(&mut inner.console, &level, depth, elapsed);
    })?;
    Ok(Value::new_undefined(ctx.clone()))
}

fn native_report_error<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let text = arg_str(ctx, args, 0)?;
    with_inner(ctx, sh, |inner| inner.push_error(text))?;
    Ok(Value::new_undefined(ctx.clone()))
}

fn native_schedule_timer<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let delay = arg_num(ctx, args, 0)?;
    let repeat = arg_bool(ctx, args, 1)?;
    let delay_ms = if delay.is_finite() && delay >= 0.0 {
        delay.round() as u64
    } else {
        0
    };
    let id = with_inner(ctx, sh, |inner| {
        if inner.timers.len() >= inner.config.max_timers {
            return None;
        }
        let (id, seq) = inner.clock.take_timer_id();
        let fire_at_ms = inner.clock.now_ms().saturating_add(delay_ms);
        inner.timer_handles.insert(id, seq);
        inner.timers.insert(
            seq,
            TimerEntry {
                handle: id,
                fire_at_ms,
                interval_ms: delay_ms.max(16),
                repeat,
                message: None,
            },
        );
        Some(id)
    })?;
    match id {
        Some(id) => Ok(Value::new_number(ctx.clone(), id as f64)),
        None => js_string(
            ctx,
            &format!(
                "QuotaExceededError:待触发定时器数超出上限 {}",
                sh.state.borrow().config.max_timers
            ),
        ),
    }
}

fn native_cancel_timer<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let id = arg_num(ctx, args, 0)?;
    if id.is_finite() && id >= 1.0 {
        with_inner(ctx, sh, |inner| inner.cancel_timer(id as u64))?;
    }
    Ok(Value::new_undefined(ctx.clone()))
}

/// 虚拟时钟当前毫秒数（`Date.now()` / `new Date()` 的唯一时间来源）。
fn native_now<'js>(ctx: &Ctx<'js>, sh: &Shared, _: &[Value<'js>]) -> JsResult<Value<'js>> {
    let now = with_inner(ctx, sh, |inner| inner.clock.now_ms())?;
    Ok(Value::new_number(ctx.clone(), now as f64))
}

/// `Math.random()`：时钟里的 mulberry32 序列（同一时钟的各框架共用一个序列）。
fn native_random<'js>(ctx: &Ctx<'js>, sh: &Shared, _: &[Value<'js>]) -> JsResult<Value<'js>> {
    let value = with_inner(ctx, sh, |inner| inner.clock.next_random())?;
    Ok(Value::new_number(ctx.clone(), value))
}

// ---------- 嵌套浏览上下文（HTML §7.2 / §9.3） ----------
//
// 同一页面的全部框架是同一个 QuickJS 运行时里的不同 realm。原生桥按 realm 编号回答「谁是我的父框架 /
// 顶层 / 第 i 个子框架」，同源时交出对方的全局对象（WindowProxy），跨源时垫片只拿到编号、自己造一个
// 跨源窗口代理（HTML §7.2.3.3 CrossOriginProperties：只暴露 window / self / location / close / closed /
// focus / blur / frames / length / top / opener / parent / postMessage 与按下标取子框架）。

/// 墙钟 / 取消检查（不借用宿主状态的跨框架查询用）。
fn check_live<'js>(ctx: &Ctx<'js>, sh: &Shared) -> JsResult<()> {
    if sh.guard.expired() {
        return Err(Exception::throw_internal(ctx, "脚本执行超过墙钟上限"));
    }
    Ok(())
}

/// realm 编号参数：必须是登记表里已有的编号。
fn arg_realm<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>], idx: usize) -> JsResult<usize> {
    check_live(ctx, sh)?;
    let n = arg_num(ctx, args, idx)?;
    let count = sh.agent.realms.borrow().len();
    if n.is_finite() && n >= 0.0 && n.fract() == 0.0 && n < count as f64 {
        Ok(n as usize)
    } else {
        Err(Exception::throw_range(ctx, "无效框架编号"))
    }
}

fn realm_value<'js>(ctx: &Ctx<'js>, realm: Option<usize>) -> Value<'js> {
    Value::new_number(ctx.clone(), realm.map_or(-1.0, |r| r as f64))
}

/// `iframe.contentWindow`：元素承载的子框架编号；还没有（或已不再有）子框架时为 -1。
fn native_frame_realm<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let (id, connected) = read_node(ctx, sh, h, |dom, id| (id, dom.is_connected(id)))?;
    // 从文档移除的 iframe 的子可导航对象随之销毁（HTML「iframe 元素被移除」）。
    let realm = if connected {
        sh.agent.child_by_owner(sh.realm, id)
    } else {
        None
    };
    Ok(realm_value(ctx, realm))
}

fn native_self_realm<'js>(ctx: &Ctx<'js>, sh: &Shared, _: &[Value<'js>]) -> JsResult<Value<'js>> {
    Ok(Value::new_number(ctx.clone(), sh.realm as f64))
}

/// `window.parent`：顶层框架的父框架是它自己。
fn native_parent_realm<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let realm = arg_realm(ctx, sh, args, 0)?;
    Ok(realm_value(
        ctx,
        Some(sh.agent.parent(realm).unwrap_or(realm)),
    ))
}

fn native_top_realm<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let realm = arg_realm(ctx, sh, args, 0)?;
    Ok(realm_value(ctx, Some(sh.agent.top(realm))))
}

/// `window.length` / `window[i]`：子框架按承载元素的树序排列。
fn native_child_realms_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let realm = arg_realm(ctx, sh, args, 0)?;
    json_value(ctx, &sh.agent.children_in_tree_order(realm), "[]")
}

/// 同源时交出对方的全局对象，跨源返回 `null`（垫片据此建跨源窗口代理）。
fn native_realm_window<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let realm = arg_realm(ctx, sh, args, 0)?;
    if !sh.agent.same_origin(sh.realm, realm) {
        return Ok(Value::new_null(ctx.clone()));
    }
    let global = sh
        .agent
        .realms
        .borrow()
        .get(realm)
        .and_then(|link| link.global.clone());
    match global {
        Some(global) => Ok(global.restore(ctx)?.into_value()),
        None => Ok(Value::new_null(ctx.clone())),
    }
}

/// realm 的源的序列化（`MessageEvent.origin`）。
fn native_realm_origin<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let realm = arg_realm(ctx, sh, args, 0)?;
    let origin = sh
        .agent
        .origin(realm)
        .map_or("null", FrameOrigin::serialize);
    js_string(ctx, origin)
}

/// `window.frameElement`：承载元素所在文档与调用方同源时，返回父 realm 里的元素对象，否则 `null`。
fn native_frame_element<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let realm = arg_realm(ctx, sh, args, 0)?;
    if !sh.agent.fully_active(realm) {
        return Ok(Value::new_null(ctx.clone()));
    }
    let found = {
        let realms = sh.agent.realms.borrow();
        realms.get(realm).and_then(|link| {
            let parent = link.parent?;
            let (owner, _) = link.owner?;
            let wrap = realms.get(parent)?.wrap_node.clone()?;
            Some((parent, owner, wrap))
        })
    };
    let Some((parent, owner, wrap)) = found else {
        return Ok(Value::new_null(ctx.clone()));
    };
    if !sh.agent.same_origin(sh.realm, parent) {
        return Ok(Value::new_null(ctx.clone()));
    }
    let Some(parent_shared) = sh.agent.shared(parent) else {
        return Ok(Value::new_null(ctx.clone()));
    };
    let handle = {
        let inner = parent_shared
            .state
            .try_borrow()
            .map_err(|_| Exception::throw_message(ctx, "宿主状态重入"))?;
        if !inner.dom.is_connected(owner) {
            return Ok(Value::new_null(ctx.clone()));
        }
        inner.dom.handle_of(owner)
    };
    wrap.restore(ctx)?.call::<_, Value>((handle as f64,))
}

/// `postMessage` 的 targetOrigin 解析结果。
enum TargetOrigin {
    Any,
    Is(FrameOrigin),
    /// 合法 URL，但它的源不是页面里任何框架的源（消息被丢弃）。
    Foreign,
}

/// HTML `window.postMessage` 第 4–5 步：`*` 匹配任何源，`/` 取来源窗口的源，否则按绝对 URL 解析并取其源，
/// 解析失败抛 `SyntaxError`。页面里只有本地文件同源组与不透明源：`file:` URL 的源是本地文件组
/// （参考端 `--allow-file-access-from-files`），其它协议的源不可能等于任何框架的源；不透明源无法写成 URL。
fn parse_target_origin(text: &str, source: FrameOrigin) -> Result<TargetOrigin, ()> {
    match text {
        "*" => return Ok(TargetOrigin::Any),
        "/" => return Ok(TargetOrigin::Is(source)),
        _ => {}
    }
    let url = text.trim_matches(|c: char| c <= ' ');
    let Some(colon) = url.find(':') else {
        return Err(());
    };
    let scheme = &url[..colon];
    let mut chars = scheme.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !valid {
        return Err(());
    }
    if scheme.eq_ignore_ascii_case("file") {
        Ok(TargetOrigin::Is(FrameOrigin::Tuple))
    } else {
        Ok(TargetOrigin::Foreign)
    }
}

/// `window.postMessage(message, targetOrigin)`，参数为（目标 realm, 结构化克隆序列化串, targetOrigin）。
/// 来源窗口：经跨源窗口代理调用时是代理所在的 realm；调用目标窗口自己的 `postMessage`（同源直接访问
/// 或自己发给自己）时，是当前宿主任务所在的 realm。消息作为任务排进目标窗口的事件循环（与定时器同一条
/// 虚拟时钟队列，到期时刻为发送时刻），见 `docs/interaction-steps.md`「脚本时间模型」。
/// 返回 `undefined`，或 `"Name:message"` 由垫片抛 `DOMException`。
fn native_post_message<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let target = arg_realm(ctx, sh, args, 0)?;
    let data = arg_str(ctx, args, 1)?;
    let target_origin = arg_str(ctx, args, 2)?;
    let source = if target == sh.realm {
        sh.agent.current.get()
    } else {
        sh.realm
    };
    let (Some(source_origin), Some(destination)) =
        (sh.agent.origin(source), sh.agent.origin(target))
    else {
        return Ok(Value::new_undefined(ctx.clone()));
    };
    let deliver = match parse_target_origin(&target_origin, source_origin) {
        Err(()) => {
            return js_string(
                ctx,
                &format!(
                "SyntaxError:Invalid target origin '{target_origin}' in a call to 'postMessage'."
            ),
            )
        }
        Ok(TargetOrigin::Any) => true,
        Ok(TargetOrigin::Is(origin)) => origin == destination,
        Ok(TargetOrigin::Foreign) => false,
    };
    if !deliver {
        return Ok(Value::new_undefined(ctx.clone()));
    }
    // 目标文档已不再完全活跃（承载它的 iframe 已移出文档）：消息不投递，也不抛异常（HTML
    // `window.postMessage` 的任务排给不再完全活跃的文档，永不执行）。
    if !sh.agent.fully_active(target) {
        return Ok(Value::new_undefined(ctx.clone()));
    }
    let Some(dst) = sh.agent.shared(target) else {
        return Ok(Value::new_undefined(ctx.clone()));
    };
    let bytes = data.len() + source_origin.serialize().len();
    let pool = &sh.agent.message_bytes;
    if pool.get().saturating_add(bytes) > sh.agent.max_message_bytes {
        // 与 Chrome 的 V8 序列化器分配失败时同一异常与措辞。
        return js_string(
            ctx,
            "DataCloneError:Failed to execute 'postMessage' on 'Window': Data cannot be cloned, out of memory.",
        );
    }
    let queued = {
        let mut inner = dst
            .state
            .try_borrow_mut()
            .map_err(|_| Exception::throw_message(ctx, "宿主状态重入"))?;
        if inner.timers.len() >= inner.config.max_timers {
            Err(inner.config.max_timers)
        } else {
            let seq = inner.clock.take_seq();
            let at = inner.clock.now_ms();
            inner.timers.insert(
                seq,
                TimerEntry {
                    handle: 0,
                    fire_at_ms: at,
                    interval_ms: 0,
                    repeat: false,
                    message: Some(MessageTask {
                        data,
                        origin: source_origin.serialize().to_owned(),
                        source,
                        _quota: {
                            pool.set(pool.get() + bytes);
                            Rc::new(MessageQuota {
                                bytes,
                                pool: Rc::clone(pool),
                            })
                        },
                    }),
                },
            );
            Ok(())
        }
    };
    match queued {
        Ok(()) => Ok(Value::new_undefined(ctx.clone())),
        Err(max) => js_string(
            ctx,
            &format!("QuotaExceededError:待触发定时器数超出上限 {max}"),
        ),
    }
}

/// 真正的 JS 数组（`Array.isArray` 为真且不是 Proxy）返回其 `length`，其他值返回 -1。
/// 垫片据此决定数组方法能否直接交给 QuickJS 的 C 实现（长度已知、读取无副作用）；
/// 同时充当检查点：墙钟超时 / 宿主取消后抛错。
fn native_array_length<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    if sh.guard.expired() {
        return Err(Exception::throw_internal(ctx, "脚本执行超过墙钟上限"));
    }
    let v = arg(ctx, args, 0);
    let len = match v.as_object() {
        // 真数组的 `length` 是自有数据属性，读取不会执行脚本。
        Some(obj) if v.is_array() => obj.get::<_, f64>("length")?,
        _ => -1.0,
    };
    Ok(Value::new_number(ctx.clone(), len))
}

/// 检查点：墙钟超时 / 宿主取消后抛错（垫片在可能很慢的 C 内建调用前调用）。
fn native_checkpoint<'js>(ctx: &Ctx<'js>, sh: &Shared, _: &[Value<'js>]) -> JsResult<Value<'js>> {
    if sh.guard.expired() {
        return Err(Exception::throw_internal(ctx, "脚本执行超过墙钟上限"));
    }
    Ok(Value::new_undefined(ctx.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY_DOC: &str = "<html><body></body></html>";

    #[derive(Debug)]
    struct LayoutOnly;
    impl crate::layout_bridge::LayoutProvider for LayoutOnly {
        fn layout(&self, _html: &str) -> Result<crate::layout_bridge::LayoutSnapshot, String> {
            Err("不应在组合内置源码时访问布局".into())
        }
        fn match_media(&self, _query: &str) -> bool {
            false
        }
    }

    #[test]
    fn builtin_sources_only_share_with_the_same_modules() {
        fn check_program(source: &str) {
            // P18 表的每种模块组合都要放得下。超过时执行语义不变，但会失去复用。
            const LIMIT: usize = 384 * 1024;
            assert!(source.len() <= LIMIT);
            let rt = Runtime::new_with_alloc(RustAllocator).unwrap();
            let realm = Context::full(&rt).unwrap();
            let before = rt.memory_usage();
            realm.with(|ctx| {
                let _init = ctx
                    .eval_with_options::<Function, _>(source, shim_eval_options(true))
                    .unwrap();
            });
            let after = rt.memory_usage();
            assert_eq!(after.binary_object_count - before.binary_object_count, 1);
            assert!((1..=LIMIT)
                .contains(&((after.binary_object_size - before.binary_object_size) as usize)));
        }
        let mut slots = std::collections::BTreeSet::new();
        let mut variants = std::collections::BTreeSet::new();
        for window in 0..3 {
            for (media, commands) in [(false, false), (true, false), (false, true), (true, true)] {
                let mut cfg = ScriptConfig {
                    live_viewport: window == 2,
                    media_requests: media,
                    ..ScriptConfig::default()
                };
                if window == 1 {
                    cfg.layout_provider = Some(Arc::new(LayoutOnly));
                }
                if commands {
                    cfg.card_commands.insert("only-in-this-session".to_owned());
                }
                let layout = cfg.media_environment();
                let flags = DomModules {
                    live: cfg.live_viewport,
                    media,
                    commands,
                };
                assert!(slots.insert(flags.slot(layout)));
                let expected = assemble_dom(dom_shim_source(&cfg), flags, layout);
                let ready = prepared_dom(&cfg, layout);
                assert_eq!(expected, ready);
                check_program(&ready);
                assert!(!ready.contains("only-in-this-session"));
                assert!(variants.insert(ready.as_ptr()));
                cfg.device_pixel_ratio = 2.;
                cfg.realtime = true;
                if commands {
                    cfg.card_commands.insert("different".to_owned());
                }
                let again = prepared_dom(&cfg, layout);
                assert!(std::ptr::eq(ready.as_ref(), again.as_ref()));
                cfg.shim_padding = 300;
                let padded = prepared_dom(&cfg, layout);
                assert_ne!(ready, padded);
                assert_eq!(padded, assemble_dom(dom_shim_source(&cfg), flags, layout));
            }
        }
        assert_eq!(slots.len(), DomModules::COUNT);
        assert_ne!(prepared_animation(false), prepared_animation(true));
        for on in [false, true] {
            check_program(prepared_animation(on));
            assert!(std::ptr::eq(prepared_animation(on), prepared_animation(on)));
        }
    }

    #[test]
    fn concurrent_windows_never_share_card_authority_or_script_state() {
        let names = ["alpha", "beta", "gamma"];
        let handles = names.map(|allowed| {
            std::thread::spawn(move || {
                let cfg = ScriptConfig {
                    live_viewport: true,
                    media_requests: true,
                    card_commands: [allowed.to_owned()].into_iter().collect(),
                    ..ScriptConfig::default()
                };
                let html = format!("<button id='target'>{allowed}</button>");
                let mut page = ScriptSession::new(&html, cfg).unwrap();
                let caller = page
                    .eval_script(
                        "globalThis.secret=document.body.textContent;
                     document.getElementById('target').onclick=()=>{
                       pycmd('alpha'); pycmd('beta'); pycmd('gamma');
                     };
                     secret",
                    )
                    .unwrap();
                assert_eq!(caller, allowed);
                assert!(page.click("#target").unwrap());
                assert_eq!(
                    page.take_host_actions().unwrap(),
                    [HostAction::CardCommand(allowed.into())]
                );
            })
        });
        for handle in handles {
            handle.join().unwrap();
        }
        let mut other = ScriptSession::new(EMPTY_DOC, ScriptConfig::default()).unwrap();
        assert_eq!(
            other
                .eval_script("[typeof secret,typeof pycmd].join(',')")
                .unwrap(),
            "undefined,undefined"
        );
    }

    /// 用引擎自己的读取统计区分内置程序与普通求值，避免只比较耗时。
    /// 第二次安装仍要逐次检查取消，不能因为编译已经完成而少记一次。
    #[test]
    fn prepared_programs_replay_polls_and_keep_source_private() {
        let source = prepared_dom(&ScriptConfig::default(), false);
        let read = |cancel_at: usize| -> (usize, i64) {
            let rt = Runtime::new_with_alloc(RustAllocator).unwrap();
            let realm = Context::full(&rt).unwrap();
            let before = rt.memory_usage();
            let calls = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&calls);
            rt.set_interrupt_handler(Some(Box::new(move || {
                counter.fetch_add(1, Ordering::Relaxed) + 1 >= cancel_at
            })));
            realm.with(|ctx| {
                let got = ctx.eval_with_options::<Function, _>(&*source, shim_eval_options(true));
                if cancel_at == usize::MAX {
                    let function = got.unwrap();
                    ctx.globals().set("installed", function).unwrap();
                    assert!(ctx
                        .eval::<bool, _>("String(installed).includes('[native code]')")
                        .unwrap());
                } else {
                    assert!(got.is_err());
                    drop(ctx.catch());
                }
            });
            let after = rt.memory_usage();
            let completed = i64::from(cancel_at == usize::MAX);
            assert_eq!(
                after.binary_object_count - before.binary_object_count,
                completed
            );
            (
                calls.load(Ordering::Relaxed),
                after.binary_object_size - before.binary_object_size,
            )
        };
        assert_eq!(read(2), (2, 0));
        let cost = read(usize::MAX);
        assert!(cost.0 > 2 && cost.1 > 0);
        assert_eq!(read(2), (2, 0));
        assert_eq!(read(usize::MAX), cost);

        let rt = Runtime::new_with_alloc(RustAllocator).unwrap();
        let realm = Context::full(&rt).unwrap();
        let before = rt.memory_usage().binary_object_count;
        realm.with(|ctx| {
            let _function = ctx
                .eval_with_options::<Function, _>(&*source, shim_eval_options(false))
                .unwrap();
            let code =
                "function fromPage(){return 726;}\nString(fromPage)\n//# sourceURL=<host-prepared>";
            let text = ctx
                .eval_with_options::<String, _>(code, script_eval_options())
                .unwrap();
            assert_eq!(text, "function fromPage(){return 726;}");
        });
        assert_eq!(rt.memory_usage().binary_object_count, before);
    }

    /// 即使还原或安装在分配中途失败，下一次会话也从全新的堆开始。
    #[test]
    fn small_window_heaps_fail_cleanly_during_installation() {
        let open = |kib: usize| -> Result<ScriptSession, String> {
            ScriptSession::new(
                EMPTY_DOC,
                ScriptConfig {
                    memory_limit: kib * 1024,
                    enforce_call_time_limit: false,
                    ..ScriptConfig::default()
                },
            )
        };
        assert!(open(512).is_err());
        for kib in (1536..=3072).step_by(7) {
            if let Ok(mut page) = open(kib) {
                assert_eq!(
                    page.eval_script("typeof document.createElement").unwrap(),
                    "function"
                );
            }
        }
        let mut healthy = open(16 * 1024).unwrap();
        assert_eq!(
            healthy
                .eval_script("document.createElement('b').localName")
                .unwrap(),
            "b"
        );
    }

    fn quick() -> ScriptConfig {
        ScriptConfig {
            call_time_limit: Duration::from_millis(100),
            ..ScriptConfig::default()
        }
    }

    /// 产品宿主（词典弹窗、阅读器）按默认值构造会话：墙钟上限必须开着，恶意脚本才占不住宿主。
    /// 只有对照快照（`fl-engine --scripts`）为了结果只由输入决定而显式关掉它。
    #[test]
    fn default_config_enforces_the_wall_clock() {
        let config = ScriptConfig::default();
        assert!(config.enforce_call_time_limit);
        assert_eq!(config.call_time_limit, Duration::from_secs(2));
        assert!(call_deadline(&config).is_some());
        let session = ScriptSession::new(EMPTY_DOC, ScriptConfig::default()).unwrap();
        assert_eq!(session.call_time_limit, Some(Duration::from_secs(2)));
    }

    /// 让工作线程按 `how` 卡住；宿主在 100 + 200 ms 后放弃并丢弃它（工作线程不应答，
    /// 与机器快慢无关）。
    fn stall(sess: &mut ScriptSession, how: Stall) -> String {
        sess.call(Request::Stall(how))
            .err()
            .expect("卡住的工作线程应被宿主丢弃")
    }

    /// 卡住直到测试放行：返回放行用的发送端（发送或丢弃即放行）。
    fn stall_until_released(sess: &mut ScriptSession) -> mpsc::Sender<()> {
        let (release, wait) = mpsc::channel();
        let err = stall(sess, Stall::UntilReleased(wait));
        assert!(err.contains("墙钟上限"), "{err}");
        release
    }

    fn wait_until(what: &str, within: Duration, cond: impl Fn() -> bool) {
        let start = Instant::now();
        while !cond() {
            assert!(start.elapsed() < within, "{within:?} 内未满足：{what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    // 只有真正的阻塞请求使用 100 ms。初始化若先超时，就没有测到请求本身。
    fn stall_session() -> ScriptSession {
        let mut sess = ScriptSession::new(EMPTY_DOC, ScriptConfig::default()).unwrap();
        sess.call_time_limit = Some(quick().call_time_limit);
        sess
    }

    /// 被丢弃线程的名额：达到上限后拒绝新建会话；名额已满时再有会话超时，宿主先等它退出，
    /// 退出了就不占名额；线程全部退出后计数回落到 0。
    ///
    /// 卡住的工作线程只由事件结束（测试放行 / 宿主取消标志），不靠「运算足够慢」或睡眠时长
    /// 维持「仍在运行」，所以计数断言在任何机器上都确定（issue #70）。
    /// 名额是进程级的。独立运行这个测试，避免达到上限时把并行测试的正常会话也拒之门外。
    #[test]
    fn abandoned_workers_are_capped_atomically() {
        const CHILD: &str = "FL_TEST_ABANDONED_WORKERS_CHILD";
        const CASE: &str = "runtime::tests::abandoned_workers_are_capped_atomically";
        const DONE: &str = "已核对并发饱和、准入拒绝和名额归还";
        if std::env::var_os(CHILD).as_deref() == Some(std::ffi::OsStr::new(CASE)) {
            check_abandoned_workers();
            eprintln!("{DONE}");
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", CASE, "--nocapture"])
            .env(CHILD, CASE)
            .output()
            .expect("启动独立的线程饱和测试进程");
        // libtest 在过滤后零项执行时也返回成功。必须见到全部断言之后的完成标记。
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stderr.lines().any(|line| line == DONE),
            "饱和测试未完整执行（{}）\n{}\n{stderr}",
            output.status,
            String::from_utf8_lossy(&output.stdout)
        );
    }

    fn check_abandoned_workers() {
        // 1. 同时卡住 MAX + 3 个会话：并发超时也不越过上限（多出来的等自己的线程退出）。
        let peak = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let sampler = {
            let (peak, stop) = (Arc::clone(&peak), Arc::clone(&stop));
            thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    peak.fetch_max(abandoned_worker_count(), Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(1));
                }
            })
        };
        // 全部会话获准后再一起发阻塞请求。慢启动的线程不能在其他请求超时后才申请准入。
        let sessions: Vec<_> = (0..MAX_ABANDONED_WORKERS + 3)
            .map(|_| stall_session())
            .collect();
        let start = Arc::new(std::sync::Barrier::new(sessions.len()));
        let racers: Vec<_> = sessions
            .into_iter()
            .map(|mut sess| {
                let start = Arc::clone(&start);
                thread::spawn(move || {
                    start.wait();
                    // 线程一直卡到宿主置取消标志：名额满时宿主等它退出，退出即不占名额。
                    let err = stall(&mut sess, Stall::UntilCancelled);
                    assert!(err.contains("墙钟上限"), "{err}");
                    sess.worker_monitor()
                })
            })
            .collect();
        let monitors: Vec<_> = racers.into_iter().map(|t| t.join().unwrap()).collect();
        wait_until(
            "并发卡住的线程全部退出",
            Duration::from_secs(3),
            || monitors.iter().all(WorkerMonitor::is_finished),
        );
        wait_until("计数回落到 0", Duration::from_secs(1), || {
            abandoned_worker_count() == 0
        });
        stop.store(true, Ordering::SeqCst);
        sampler.join().unwrap();
        let peak = peak.load(Ordering::SeqCst);
        assert!(peak <= MAX_ABANDONED_WORKERS, "并发超时后计数峰值 {peak}");

        // 2. 占满名额后拒绝新建会话：卡住的线程在放行前一定仍在运行。
        let mut live = stall_session();
        let mut monitors = Vec::new();
        let mut releases = Vec::new();
        for _ in 0..MAX_ABANDONED_WORKERS {
            let mut sess = stall_session();
            releases.push(stall_until_released(&mut sess));
            monitors.push(sess.worker_monitor());
        }
        assert_eq!(abandoned_worker_count(), MAX_ABANDONED_WORKERS);
        assert!(!scripts_available());
        match ScriptSession::try_new(EMPTY_DOC, quick()) {
            Err(SessionError::Saturated { abandoned }) => {
                assert_eq!(abandoned, MAX_ABANDONED_WORKERS)
            }
            other => panic!("达到上限时应拒绝新建会话：{:?}", other.err()),
        }
        let err = ScriptSession::new(EMPTY_DOC, quick())
            .err()
            .expect("达到上限时应拒绝新建会话");
        assert!(err.contains("被丢弃"), "{err}");

        // 3. 名额已满时已有会话超时：它的线程看到取消标志就退出，宿主等到了，不占名额。
        stall(&mut live, Stall::UntilCancelled);
        assert!(live.worker_monitor().is_finished());
        assert_eq!(abandoned_worker_count(), MAX_ABANDONED_WORKERS);

        // 4. 放行卡住的线程后名额归还，计数回落到 0，可以再新建会话。
        drop(releases);
        wait_until(
            "卡住的线程全部退出",
            Duration::from_secs(5),
            || monitors.iter().all(WorkerMonitor::is_finished),
        );
        wait_until("计数回落到 0", Duration::from_secs(1), || {
            abandoned_worker_count() == 0
        });
        assert!(scripts_available());
        assert!(ScriptSession::new(EMPTY_DOC, quick()).is_ok());
    }

    /// Sonar S905（issue #70）：两个垫片文件本身都必须是唯一一个顶层函数声明，而不是表达式语句
    /// （裸的函数表达式被 Sonar 判为「无副作用的语句」）；外层闭包与求值成函数表达式的括号只在
    /// Rust 侧加（[`DOM_SHIM_JS`]）。顶层只允许注释与这一个声明，新增顶层代码会让本测试失败。
    #[test]
    fn dom_shim_file_is_a_single_function_declaration() {
        let top_level = |src: &'static str| -> Vec<&'static str> {
            src.lines()
                .filter(|l| !l.is_empty() && !l.starts_with(' ') && !l.starts_with("//"))
                .collect()
        };
        assert_eq!(
            top_level(include_str!("dom_shim.js")),
            ["function installDom(global, native, options) {", "}"]
        );
        assert_eq!(
            top_level(include_str!("web_shim.js")),
            ["function installWebApis(api) {", "}"]
        );
        assert!(DOM_SHIM_JS.starts_with("(function () {\n") && DOM_SHIM_JS.ends_with("\n);\n})()"));
    }

    /// 页面可观察的 GC 时机与内存上限触发点不随垫片源码文本变化（PATCHES.md P16）：在 DOM 垫片里注入
    /// 大段注释与空白后，`p14_gc_timing_is_deterministic` 的探针、16 MiB 下链表的触顶长度（链表不像
    /// 数组那样只在扩容时触顶，每 136 规范字节就移动一格）与经过垫片的调用栈逐字不变。修复前 QuickJS
    /// 为每个垫片函数保留源码（`Function.prototype.toString`，嵌套函数逐层各存一份）与行号表，它们按
    /// 规范大小计入 `malloc_size`，改垫片注释就会移动自动 GC 的触发点（5cde1bf 只加长了 dom_shim.js
    /// 的版权注释，`p14_gc` 就从 6783 变成 6784）。
    #[test]
    fn gc_schedule_does_not_depend_on_shim_source_text() {
        let probe = |padding: usize| -> (String, String, String) {
            let mut sess = ScriptSession::new(
                EMPTY_DOC,
                ScriptConfig {
                    shim_padding: padding,
                    ..ScriptConfig::default()
                },
            )
            .unwrap();
            let gc = sess
                .eval_script(
                    "function cleared(make) { \
                       var wr; (function () { var o = {}; o.self = o; wr = new WeakRef(o); })(); \
                       var keep = [], i = 0; \
                       while (wr.deref() !== undefined && i < 100000) { keep.push(make(i)); i++; } \
                       keep = null; return i; } \
                     [cleared(function (i) { return {}; }), \
                      cleared(function (i) { return {s: 'k' + i}; }), \
                      cleared(function (i) { return function () { return i; }; })].join(',')",
                )
                .unwrap();
            let source = sess
                .eval_script(
                    "var st; try { document.body.appendChild(5); } catch (e) { st = e.stack; } \
                     String(document.createElement) + '|' + String(Node) + '|' + st",
                )
                .unwrap();
            let mut sess = ScriptSession::new(
                EMPTY_DOC,
                ScriptConfig {
                    shim_padding: padding,
                    memory_limit: 16 * 1024 * 1024,
                    call_time_limit: Duration::from_secs(20),
                    ..ScriptConfig::default()
                },
            )
            .unwrap();
            let limit = sess
                .eval_script(
                    "var h = null, i = 0; try { for (;; i++) h = {n: h}; } \
                     catch (e) { h = null; String(i); }",
                )
                .unwrap();
            (gc, limit, source)
        };
        let plain = probe(0);
        assert_eq!(probe(1 << 16), plain);
        assert_eq!(probe(3 << 18), plain);
        // 垫片函数像 Chrome 的内建函数一样不暴露源码；调用栈里的垫片帧也按原生函数显示，不带垫片源码里的行列号。
        assert!(
            plain.2.starts_with(
                "function createElement() {\n    [native code]\n}|function Node() {\n    [native code]\n}|"
            ),
            "{}",
            plain.2
        );
        assert!(plain.2.contains("at appendChild (native)\n"), "{}", plain.2);
        assert!(!plain.2.contains(SHIM_FILENAME), "{}", plain.2);
    }

    /// 垫片安装不计入页面的执行步预算（与墙钟同一原则：宿主自身的固定开销），但受独立的固定上限
    /// SHIM_INSTALL_STEP_LIMIT 约束；页面脚本仍从页面预算扣。
    #[test]
    fn shim_install_is_outside_the_page_budget_but_bounded() {
        let config = ScriptConfig {
            enforce_call_time_limit: false,
            instruction_budget: 5_000,
            ..ScriptConfig::default()
        };
        // 页面预算远小于一次垫片安装的开销，会话照样建立；steps_used 只含文档解析。
        let mut sess = ScriptSession::new(EMPTY_DOC, config).unwrap();
        assert!(sess.steps_used().unwrap() < 5_000);
        let Ok(Reply::Steps(shim)) = sess.call(Request::ShimSteps) else {
            panic!("ShimSteps 应答类型不符");
        };
        assert!(shim > 5_000, "垫片安装消耗 {shim} 步");
        // 固定上限给垫片增长留余量：实测开销不超过上限的 1/4。
        assert!(
            shim * 4 <= SHIM_INSTALL_STEP_LIMIT,
            "垫片安装消耗 {shim} 步，上限 {SHIM_INSTALL_STEP_LIMIT}"
        );
        // 页面脚本照常受页面预算约束。
        assert!(sess
            .eval_script("for (;;) {}")
            .unwrap_err()
            .contains("预算"));
        assert!(sess.is_dead());
    }

    /// 关闭墙钟的会话：宿主不限时等待，执行步预算（含 Rust 侧长操作）是唯一的执行约束，
    /// 同一输入消耗的执行步在任何机器上都相同。
    #[test]
    fn untimed_sessions_are_bounded_by_deterministic_budget() {
        let config = ScriptConfig {
            enforce_call_time_limit: false,
            instruction_budget: 5_000_000,
            ..ScriptConfig::default()
        };
        let run = |code: &str| {
            let mut sess = ScriptSession::new(EMPTY_DOC, config.clone()).unwrap();
            let before = sess.steps_used().unwrap();
            let result = sess.eval_script(code);
            (result, before, sess)
        };
        // 死循环只能由预算终止，报预算耗尽而不是超时。
        let (r, _, sess) = run("for (;;) {}");
        assert!(r.unwrap_err().contains("预算"));
        assert!(sess.is_dead());
        // Rust 侧长操作同样计入预算：2000 次赋值的 JS 开销远小于预算，但每次解析 7000 字节
        // （按字节计步）合计 1400 万步，超过 500 万的预算。
        let (r, _, _) = run(
            "var s = '<i></i>'.repeat(1000); var d = document.createElement('div');\
             for (var i = 0; i < 2000; i++) d.innerHTML = s; 'done'",
        );
        assert!(r.unwrap_err().contains("预算"));
        // 同一脚本两次运行消耗的执行步完全相同。
        let used = || {
            let (r, before, mut sess) = run(
                "var d = document.createElement('div'); d.innerHTML = '<p>x</p>'.repeat(5000);\
                 document.querySelectorAll('p').length",
            );
            assert_eq!(r.unwrap(), "0");
            sess.steps_used().unwrap() - before
        };
        let first = used();
        assert!(first > 0);
        assert_eq!(first, used());
    }
}
