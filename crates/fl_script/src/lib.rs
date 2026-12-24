//! fushi-layout 沙箱词典脚本运行时与 DOM 子集（基于 QuickJS-ng，经 `rquickjs` 安全 API 调用，本 crate 零 `unsafe`）。
//!
//! 对齐 Issue #18 与 `docs/script-engine.md`（2026-12-11 裁定选 QuickJS）：
//! - 使用 `rquickjs`（MIT）内置的 QuickJS-ng（MIT），均兼容本仓 MPL-2.0；
//! - 提供覆盖词典脚本与 jQuery 3.x 的 DOM 子集（查询、节点增删改、`innerHTML`/`textContent`、
//!   `classList`、`style`、属性、事件捕获/冒泡、`getComputedStyle`、`getBoundingClientRect`、
//!   动态 `<script>`、虚拟时钟定时器）；
//! - 沙箱：不暴露联网 API；每个会话一个专属工作线程，由 QuickJS 原生机制限制执行
//!   （中断回调做墙钟 / 执行步预算、`JS_SetMemoryLimit` 限 JS 堆、`JS_SetMaxStackSize` 限栈深）；
//!   Rust 侧另有配额（DOM 节点 / 深度、属性与文本字节、属性条数、错误列表、待触发定时器），
//!   选择器匹配 / HTML 解析等 Rust 长操作与垫片包装过的 C 内建都会定期检查截止；
//!   超时即会话作废，宿主侧限时等待并丢弃线程兜底（被丢弃线程数有上限）；原生桥与宿主入口
//!   对脚本不可见（`Error.prepareStackTrace` 已删除，调用栈拿不到垫片函数）；
//!   `entry://` / `sound://` 只在宿主驱动的用户点击中交给宿主处理。

mod anim;
pub mod dom;
pub mod easing;
mod interrupt;
pub mod layout_bridge;
pub mod node_state;
pub mod runtime;
pub mod scroll_view;
pub mod selector;
pub mod shorthand;
mod steps;
pub mod transition;

/// 结算「定时器 → 静止」的轮数上限；排版引擎的容器查询多轮级联共用同一上限。
pub use anim::REST_MAX_ROUNDS;
pub use layout_bridge::{
    ElementLayout, LayoutProvider, LayoutRect, LayoutSnapshot, PaintHitTest, ViewLayout,
};
pub use node_state::{
    reserved_name, ANIMATION_MARKER_NAME, SCROLL_OFFSET_ATTR, TEXT_RUNS_ATTR, VIEWPORT_SCROLL_ATTR,
};
pub use runtime::{
    advance_frames, scripts_available, settle_frames, ConsoleReport, FrameElement, FrameSet,
    HostAction, OriginPolicy, PendingScript, ScriptConfig, ScriptReport, ScriptSession,
    SessionError, SharedClock,
};
