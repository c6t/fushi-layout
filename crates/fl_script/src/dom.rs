//! 可变 HTML5 DOM Arena（基于 `html5ever`，零 `unsafe`）。
//!
//! 职责：
//! - 完整 WHATWG HTML5 文档与片段（`innerHTML`）解析；
//! - 节点增删改（按 DOM 规范做 pre-insert 校验，拒绝成环）、克隆、属性（保留书写顺序）与内联样式维护；
//! - HTML 序列化（`innerHTML` / `outerHTML` / 整页回写）；
//! - 轻量样式表级联（按 `!important`、来源、特异性、书写顺序排序，供 `window.getComputedStyle`）。
//!
//! 所有树遍历均为显式栈迭代，深度只受节点数上限约束，不会因深嵌套耗尽调用栈；遍历、序列化、
//! 克隆与回收检查每 1024 步询问一次中断检查（[`crate::interrupt`]），不会在超时后继续空转。
//!
//! 交给脚本的节点标识是带代际的句柄（[`NodeHandle`]）：槽位回收时代际加一，旧句柄随即失效，
//! 槽位复用后也不会指向新节点（[`ScriptDom::resolve`]）。
//!
//! 资源记账（脚本可控的 Rust 侧内存都有会话级上限，超限返回 `QuotaExceededError` 类错误）：
//! - 存活节点数（[`DomLimits::max_nodes`]）；脚本不再能触及的节点（见 [`ScriptDom::mark_exposed`]）
//!   在被 `textContent` / `innerHTML` 整体替换时回收，槽位复用；
//! - 全部标签名、属性名与值、文本 / 注释数据的 UTF-8 字节总量（[`DomLimits::max_string_bytes`]）；
//! - 属性总条数（[`DomLimits::max_attributes`]）。
//!
//! HTML 解析按小块喂给 `html5ever`：解析期间就检查节点 / 字节 / 属性 / 嵌套深度上限，并在块间询问
//! 中断检查（[`crate::interrupt`]），恶意输入不会让解析器在超限后继续空转。

use std::borrow::Cow;
use std::cell::{Cell, Ref, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{
    namespace_url, ns, parse_document, parse_fragment, Attribute, LocalName, ParseOpts, QualName,
};

use crate::interrupt::{self, Poller};
use crate::selector::{MatchContext, SelectorList, Specificity, INLINE_SPECIFICITY};

/// Arena 中的 DOM 节点标识（槽位下标）。
pub type NodeId = usize;

/// 交给脚本的节点句柄：低 [`HANDLE_SLOT_BITS`] 位是槽位，其上是槽位的代际。
///
/// 槽位被回收时代际加一，回收前发出的句柄随即失效（[`ScriptDom::resolve`] 拒绝），即使槽位
/// 之后被新节点复用。句柄不超过 2^53，可以无损地作为 JS 数值往返。
pub type NodeHandle = u64;

/// 句柄中槽位所占的位数（槽位总数因此不超过 2^32）。
pub const HANDLE_SLOT_BITS: u32 = 32;

/// 代际上限：`代际 << 32 | 槽位` 不超过 2^53 - 1。代际用完的槽位不再复用（退役）。
const MAX_GENERATION: u32 = (1 << 21) - 1;

/// 槽位总数上限（句柄编码决定）。
const MAX_SLOTS: u64 = 1 << HANDLE_SLOT_BITS;

use crate::transition::inline::Entry;
pub(crate) mod style_inputs;
mod stylesheet;

/// 元素属性表：按首次出现（书写）顺序保存，名字已小写化。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attributes {
    items: Vec<(String, String)>,
    groups: Option<Box<[Entry]>>,
}

impl Attributes {
    /// 按名字（已小写）取值。
    pub fn get(&self, name: &str) -> Option<&str> {
        self.items
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// 设置属性：已存在则原位改值，否则追加到末尾（与浏览器 `setAttribute` 一致）。
    pub fn set(&mut self, name: String, value: String) {
        if name == "style" {
            self.groups = None;
        }
        if let Some(slot) = self.items.iter_mut().find(|(k, _)| *k == name) {
            slot.1 = value;
        } else {
            self.items.push((name, value));
        }
    }

    /// 仅在不存在时追加（HTML 解析器对重复属性取首个）。
    pub fn set_if_absent(&mut self, name: String, value: String) {
        if self.get(&name).is_none() {
            self.items.push((name, value));
        }
    }

    /// 删除属性。
    pub fn remove(&mut self, name: &str) {
        if name == "style" {
            self.groups = None;
        }
        self.items.retain(|(k, _)| k != name);
    }

    /// 按书写顺序迭代 `(name, value)`。
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.items.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// 属性条数。
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// 是否没有属性。
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    fn stored_value_len(&self, key: &str) -> Option<usize> {
        let size = self.get(key)?.len();
        Some(if key == "style" {
            size + inline_group_bytes(self.groups.as_deref())
        } else {
            size
        })
    }

    /// 全部属性名与值的 UTF-8 字节数。CSSOM 额外保留的长属性也受同一个 DOM 配额约束。
    pub fn byte_len(&self) -> usize {
        self.items
            .iter()
            .map(|(k, v)| k.len() + v.len())
            .sum::<usize>()
            + inline_group_bytes(self.groups.as_deref())
    }
}

fn inline_group_bytes(entries: Option<&[Entry]>) -> usize {
    entries
        .unwrap_or_default()
        .iter()
        .map(|e| e.name.len() + e.value.len())
        .sum()
}

/// 节点类型（对齐 W3C DOM `nodeType` 数值）。
#[derive(Debug, Clone)]
pub enum NodeKind {
    Document,
    DocumentFragment,
    Element { tag: String, attrs: Attributes },
    Text(String),
    Comment(String),
}

impl NodeKind {
    pub fn node_type(&self) -> u16 {
        match self {
            NodeKind::Element { .. } => 1,
            NodeKind::Text(_) => 3,
            NodeKind::Comment(_) => 8,
            NodeKind::Document => 9,
            NodeKind::DocumentFragment => 11,
        }
    }
}

/// Arena 中的单个 DOM 节点。
#[derive(Debug, Clone)]
pub struct DomNode {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub kind: NodeKind,
}

/// DOM 变更失败的原因（映射为脚本可见的 `DOMException` 名）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomError {
    /// 插入会成环、父节点类型不允许子节点等（`HierarchyRequestError`）。
    HierarchyRequest(String),
    /// 参考节点 / 被删节点不是该父节点的子节点（`NotFoundError`）。
    NotFound(String),
    /// 节点 ID / 句柄不存在、越界、槽位已回收或代际不符（脚本伪造或持有过期句柄）。
    InvalidNode(NodeId),
    /// 超出会话的 DOM 节点总数上限。
    NodeLimit(usize),
    /// 超出会话的 DOM 嵌套深度上限。
    DepthLimit(usize),
    /// 超出会话的 DOM 字符串（标签名、属性、文本）字节总量上限。
    StringLimit(usize),
    /// 超出会话的属性总条数上限。
    AttributeLimit(usize),
    /// 原生长操作被中断（墙钟超时 / 宿主取消），会话随即作废。
    Interrupted,
}

impl DomError {
    /// 对应的 `DOMException.name`。
    pub fn dom_exception_name(&self) -> &'static str {
        match self {
            DomError::HierarchyRequest(_) => "HierarchyRequestError",
            DomError::NotFound(_) => "NotFoundError",
            DomError::InvalidNode(_) => "InvalidNodeTypeError",
            DomError::NodeLimit(_)
            | DomError::DepthLimit(_)
            | DomError::StringLimit(_)
            | DomError::AttributeLimit(_) => "QuotaExceededError",
            DomError::Interrupted => "AbortError",
        }
    }
}

impl fmt::Display for DomError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DomError::HierarchyRequest(msg) | DomError::NotFound(msg) => f.write_str(msg),
            DomError::InvalidNode(id) => write!(f, "节点 {id} 不存在"),
            DomError::NodeLimit(max) => write!(f, "DOM 节点数超出上限 {max}"),
            DomError::DepthLimit(max) => write!(f, "DOM 嵌套深度超出上限 {max}"),
            DomError::StringLimit(max) => write!(f, "DOM 字符串总量超出上限 {max} 字节"),
            DomError::AttributeLimit(max) => write!(f, "DOM 属性总数超出上限 {max}"),
            DomError::Interrupted => f.write_str("DOM 操作被中断（墙钟超时或宿主取消）"),
        }
    }
}

/// 一条声明：`(property, value, important)`。
type Declaration = (String, String, bool);

/// 获胜顺序和简写的来源是两件事。待代入的过渡简写要在替换变量后逐项提取。
pub(crate) struct Cascaded {
    pub name: String,
    pub value: String,
    pub from_shorthand: bool,
}

/// 样式表中的一条规则（供 `getComputedStyle` 级联）。
#[derive(Debug, Clone)]
struct CssRule {
    selector: String,
    decls: Vec<Declaration>,
}

/// 脚本变更 DOM 时的会话级上限（解析出的初始文档也计入）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DomLimits {
    /// 存活节点总数上限。
    pub max_nodes: usize,
    /// 脚本插入后的最大嵌套深度。
    pub max_depth: usize,
    /// 标签名、属性名与值、文本 / 注释数据的 UTF-8 字节总量上限。
    pub max_string_bytes: usize,
    /// 属性总条数上限。
    pub max_attributes: usize,
}

impl DomLimits {
    /// 不设任何上限。
    pub const UNLIMITED: DomLimits = DomLimits {
        max_nodes: usize::MAX,
        max_depth: usize::MAX,
        max_string_bytes: usize::MAX,
        max_attributes: usize::MAX,
    };
}

/// 同一页面（一个脚本会话的全部框架 realm）里各文档共用的 DOM 配额记账：存活节点数、字符串字节数、
/// 属性条数三项的合计。加入同一记账的文档（[`ScriptDom::join_pool`]）按 [`DomLimits`] 检查的是合计，
/// 所以子框架不会各自再拿一整份配额。
#[derive(Debug, Default)]
pub struct DomPool {
    used: [AtomicUsize; 3],
}

impl DomPool {
    /// 当前合计 `[节点数, 字符串字节数, 属性条数]`。
    pub fn usage(&self) -> [usize; 3] {
        self.used.each_ref().map(|u| u.load(Ordering::Relaxed))
    }

    /// 把一个文档上报的用量从 `old` 换成 `new`。
    fn replace(&self, old: [usize; 3], new: [usize; 3]) {
        for ((slot, old), new) in self.used.iter().zip(old).zip(new) {
            let cur = slot.load(Ordering::Relaxed);
            slot.store(
                cur.saturating_sub(old).saturating_add(new),
                Ordering::Relaxed,
            );
        }
    }
}

/// 文档与共用记账的连接：记下最近一次上报的用量。克隆出的文档（快照副本）不在记账里；
/// 文档析构时撤回上报的用量。
#[derive(Debug, Default)]
struct PoolLink {
    pool: Option<Arc<DomPool>>,
    published: [usize; 3],
}

impl Clone for PoolLink {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl Drop for PoolLink {
    fn drop(&mut self) {
        if let Some(pool) = &self.pool {
            pool.replace(self.published, [0; 3]);
        }
    }
}

/// 一个节点自身占用的字符串字节数与属性条数（不含子节点）。
pub(crate) fn kind_cost(kind: &NodeKind) -> (usize, usize) {
    match kind {
        NodeKind::Element { tag, attrs } => (tag.len() + attrs.byte_len(), attrs.len()),
        NodeKind::Text(s) | NodeKind::Comment(s) => (s.len(), 0),
        NodeKind::Document | NodeKind::DocumentFragment => (0, 0),
    }
}

/// 可变 HTML5 DOM 树。
#[derive(Debug, Clone)]
pub struct ScriptDom {
    /// 节点 Arena。已回收的槽位是无父无子的空注释节点，等待复用（见 [`ScriptDom::live_nodes`]）。
    pub nodes: Vec<DomNode>,
    pub document: NodeId,
    limits: DomLimits,
    /// 当前存活节点的字符串字节总量。
    string_bytes: usize,
    /// 当前存活节点的属性总条数。
    attributes: usize,
    /// 节点是否已交给脚本（垫片为它建过包装对象）；已暴露的节点永不回收。
    exposed: Vec<bool>,
    /// 已回收、可复用的槽位。
    free: Vec<NodeId>,
    /// 槽位是否处于回收状态（在 `free` 中待复用，或代际用完已退役）。
    freed: Vec<bool>,
    /// 每个槽位的代际：回收时加一，使旧句柄失效（见 [`NodeHandle`]）。
    generations: Vec<u32>,
    /// 代际用完、永不复用的槽位个数。
    retired: usize,
    /// 文档是否启用脚本（HTML「scripting flag」）：决定 `<noscript>` 的内容按原始文本还是按标记解析，
    /// 序列化时也据此决定 `<noscript>` 的文本是否原样输出。禁用脚本的沙箱子框架为假。
    scripting: bool,
    /// 解析时遇到的 DOCTYPE（名, 公共标识符, 系统标识符）；没有 DOCTYPE 时为 None。
    doctype: Option<(String, String, String)>,
    /// 解析器按 HTML §13.2.6.4.1 判定的文档模式。
    quirks_mode: QuirksMode,
    /// `<template>` → 它的模板内容片段（不是子节点，见 `node_state.rs`）。
    pub(crate) template_contents: BTreeMap<NodeId, NodeId>,
    /// 滚动容器 → 脚本写入的滚动偏移 `(x, y)`（见 `node_state.rs`）。
    pub(crate) scroll_offsets: BTreeMap<NodeId, [f64; 2]>,
    /// 禁用状态从属于当前样式表。样式块重建或节点被摘除后清除。
    pub(crate) disabled_styles: BTreeSet<NodeId>,
    /// 仅登记已由宿主发现的 iframe。元素句柄在再次插入后不变，文档身份必须变化。
    pub(crate) frame_revisions: BTreeMap<NodeId, u64>,
    next_frame_revision: u64,
    /// 页面级共用的配额记账（[`ScriptDom::join_pool`]）；不在记账里时只按本文档计。
    pool: PoolLink,
}

/// 按原样写回 DOCTYPE（含公共 / 系统标识符），使重新解析得到同一文档模式。
/// HTML 片段序列化算法只写 `<!DOCTYPE name>`，会把 `HTML 4.01 Transitional` 等怪异 / 有限怪异
/// DOCTYPE 变成标准模式，所以快照不能用它。
fn doctype_markup(name: &str, public_id: &str, system_id: &str) -> String {
    let quote = |id: &str| {
        if id.contains('"') {
            format!("'{id}'")
        } else {
            format!("\"{id}\"")
        }
    };
    let mut out = format!("<!DOCTYPE {name}");
    if !public_id.is_empty() {
        out.push_str(" PUBLIC ");
        out.push_str(&quote(public_id));
        if !system_id.is_empty() {
            out.push(' ');
            out.push_str(&quote(system_id));
        }
    } else if !system_id.is_empty() {
        out.push_str(" SYSTEM ");
        out.push_str(&quote(system_id));
    }
    out.push('>');
    out
}

#[cfg(test)]
thread_local! {
 pub(crate) static STYLE_BUILDS: std::cell::Cell<usize>= const{std::cell::Cell::new(0)};
}

impl ScriptDom {
    /// 主文档是否处于完整 quirks 模式（`document.compatMode` 为 `BackCompat`）。
    /// limited-quirks 的 compatMode 仍是 `CSS1Compat`（DOM §4.5）。
    pub fn in_quirks_mode(&self) -> bool {
        self.quirks_mode == QuirksMode::Quirks
    }

    /// 解析完整 HTML5 文档（不设任何上限，见 [`ScriptDom::set_dom_limits`]）。
    pub fn parse_document(html: &str) -> Self {
        Self::parse_with(html, &DomLimits::UNLIMITED, false)
            .expect("不设上限、不询问中断时解析不会失败")
    }

    /// 解析完整 HTML5 文档，解析期间检查节点 / 字节 / 属性上限（初始文档不限深度）与中断。
    /// 成功时上限已设置为 `limits`。
    pub fn parse_document_limited(html: &str, limits: &DomLimits) -> Result<Self, DomError> {
        Self::parse_document_limited_scripting(html, limits, true)
    }

    /// 同 [`Self::parse_document_limited`]，`scripting` 为假时按「脚本禁用」解析（`<noscript>` 的内容是标记）。
    pub fn parse_document_limited_scripting(
        html: &str,
        limits: &DomLimits,
        scripting: bool,
    ) -> Result<Self, DomError> {
        let mut dom = Self::parse_with_scripting(html, limits, true, scripting)?;
        dom.scripting = scripting;
        Ok(dom)
    }

    fn parse_with(html: &str, limits: &DomLimits, poll: bool) -> Result<Self, DomError> {
        Self::parse_with_scripting(html, limits, poll, true)
    }

    fn parse_with_scripting(
        html: &str,
        limits: &DomLimits,
        poll: bool,
        scripting: bool,
    ) -> Result<Self, DomError> {
        let status = Rc::new(SinkStatus::default());
        let sink = ArenaSink::new(
            NodeKind::Document,
            SinkLimits {
                max_nodes: limits.max_nodes,
                max_bytes: limits.max_string_bytes,
                max_attrs: limits.max_attributes,
                max_depth: usize::MAX,
                depth_offset: 0,
            },
            Rc::clone(&status),
        );
        let opts = ParseOpts {
            tree_builder: TreeBuilderOpts {
                scripting_enabled: scripting,
                ..TreeBuilderOpts::default()
            },
            ..ParseOpts::default()
        };
        let parser = parse_document(sink, opts);
        let mut dom = feed_in_chunks(parser, html, &status, poll)?;
        dom.set_dom_limits(*limits);
        Ok(dom)
    }

    /// 设置脚本变更时的节点总数与嵌套深度上限（解析阶段不受限，脚本增长受限）。
    pub fn set_limits(&mut self, max_nodes: usize, max_depth: usize) {
        self.limits.max_nodes = max_nodes;
        self.limits.max_depth = max_depth;
    }

    /// 设置全部会话级上限。
    pub fn set_dom_limits(&mut self, limits: DomLimits) {
        self.limits = limits;
    }

    /// 当前上限。
    pub fn limits(&self) -> DomLimits {
        self.limits
    }

    /// 加入页面级共用的配额记账：此后 [`DomLimits`] 的节点数、字符串字节与属性条数上限按记账里全部
    /// 文档的合计检查（深度仍按本文档）。
    pub fn join_pool(&mut self, pool: Arc<DomPool>) {
        if let Some(old) = &self.pool.pool {
            old.replace(self.pool.published, [0; 3]);
        }
        self.pool = PoolLink {
            pool: Some(pool),
            published: [0; 3],
        };
        self.sync_pool();
    }

    /// 本文档自身的用量 `[节点数, 字符串字节数, 属性条数]`。
    fn own_usage(&self) -> [usize; 3] {
        [self.live_nodes(), self.string_bytes, self.attributes]
    }

    /// 配额检查用的用量：在共用记账里时是全部文档的合计（本文档取实时值），否则是本文档的用量。
    fn quota_usage(&self) -> [usize; 3] {
        let own = self.own_usage();
        match &self.pool.pool {
            Some(pool) => {
                let total = pool.usage();
                std::array::from_fn(|i| {
                    total[i]
                        .saturating_sub(self.pool.published[i])
                        .saturating_add(own[i])
                })
            }
            None => own,
        }
    }

    /// 把本文档当前的用量上报给共用记账（每次改动记账之后调用）。
    fn sync_pool(&mut self) {
        let own = self.own_usage();
        if let Some(pool) = &self.pool.pool {
            pool.replace(self.pool.published, own);
            self.pool.published = own;
        }
    }

    /// 存活节点数（不含已回收待复用或已退役的槽位）。
    pub fn live_nodes(&self) -> usize {
        self.nodes.len() - self.free.len() - self.retired
    }

    /// 存活节点的字符串（标签名、属性、文本）UTF-8 字节总量。
    pub fn string_bytes(&self) -> usize {
        self.string_bytes
    }

    /// 存活节点的属性总条数。
    pub fn attribute_count(&self) -> usize {
        self.attributes
    }

    /// 标记节点已交给脚本（垫片建了包装对象，脚本可能长期持有它）：此后永不回收。
    pub fn mark_exposed(&mut self, id: NodeId) {
        if let Some(flag) = self.exposed.get_mut(id) {
            *flag = true;
        }
    }

    /// 节点是否已交给脚本。
    pub fn is_exposed(&self, id: NodeId) -> bool {
        self.exposed.get(id).copied().unwrap_or(false)
    }

    /// 由 Arena 内容重新统计字节 / 属性记账（解析产物用）。
    fn recount(&mut self) {
        let (mut bytes, mut attrs) = (0usize, 0usize);
        for node in &self.nodes {
            let (b, a) = kind_cost(&node.kind);
            bytes += b;
            attrs += a;
        }
        self.string_bytes = bytes;
        self.attributes = attrs;
        self.exposed = vec![false; self.nodes.len()];
        self.free.clear();
        self.freed = vec![false; self.nodes.len()];
        self.generations = vec![0; self.nodes.len()];
        self.retired = 0;
    }

    /// 在现有记账上再加 `nodes` 个节点、`bytes` 字节、`attrs` 条属性是否仍在上限内。
    fn check_room(&self, nodes: usize, bytes: usize, attrs: usize) -> Result<(), DomError> {
        let [used_nodes, used_bytes, used_attrs] = self.quota_usage();
        if used_nodes.saturating_add(nodes) > self.limits.max_nodes {
            return Err(DomError::NodeLimit(self.limits.max_nodes));
        }
        if used_bytes.saturating_add(bytes) > self.limits.max_string_bytes {
            return Err(DomError::StringLimit(self.limits.max_string_bytes));
        }
        if used_attrs.saturating_add(attrs) > self.limits.max_attributes {
            return Err(DomError::AttributeLimit(self.limits.max_attributes));
        }
        Ok(())
    }

    /// 校验节点 ID 指向存活节点（不越界、槽位未回收）。
    pub fn check_id(&self, id: NodeId) -> Result<NodeId, DomError> {
        if id < self.nodes.len() && !self.freed.get(id).copied().unwrap_or(false) {
            Ok(id)
        } else {
            Err(DomError::InvalidNode(id))
        }
    }

    /// 存活节点当前的句柄（槽位 + 代际），交给脚本时使用。
    pub fn handle_of(&self, id: NodeId) -> NodeHandle {
        let generation = self.generations.get(id).copied().unwrap_or(0);
        (u64::from(generation) << HANDLE_SLOT_BITS) | id as u64
    }

    /// 把脚本传回的句柄解析为节点 ID：槽位越界、已回收或代际不符（槽位被回收后复用）都拒绝。
    pub fn resolve(&self, handle: NodeHandle) -> Result<NodeId, DomError> {
        let generation = handle >> HANDLE_SLOT_BITS;
        let slot = usize::try_from(handle & (MAX_SLOTS - 1)).unwrap_or(usize::MAX);
        self.check_id(slot)?;
        if u64::from(self.generations[slot]) != generation {
            return Err(DomError::InvalidNode(slot));
        }
        Ok(slot)
    }

    /// 解析 HTML5 片段（用于 `element.innerHTML = ...`），返回导入到本 Arena 的顶层节点。
    ///
    /// 解析期间按剩余配额检查节点 / 字节 / 属性；任何一项超限或被中断都在导入前返回错误，
    /// 不留下半截子树。
    pub fn parse_fragment_into(
        &mut self,
        context_tag: &str,
        html: &str,
    ) -> Result<Vec<NodeId>, DomError> {
        self.parse_fragment_limited(context_tag, html, usize::MAX)
    }

    /// 同 [`ScriptDom::parse_fragment_into`]，另要求片段高度（顶层节点为 1）不超过 `max_height`，
    /// 超过时在解析途中就停止。
    fn parse_fragment_limited(
        &mut self,
        context_tag: &str,
        html: &str,
        max_height: usize,
    ) -> Result<Vec<NodeId>, DomError> {
        let status = Rc::new(SinkStatus::default());
        let [used_nodes, used_bytes, used_attrs] = self.quota_usage();
        // 片段 Arena 自带根节点与隐式 `<html>` 容器（不导入），配额上为它们多留余量。
        let sink = ArenaSink::new(
            NodeKind::DocumentFragment,
            SinkLimits {
                max_nodes: self
                    .limits
                    .max_nodes
                    .saturating_sub(used_nodes)
                    .saturating_add(2),
                max_bytes: self
                    .limits
                    .max_string_bytes
                    .saturating_sub(used_bytes)
                    .saturating_add(4),
                max_attrs: self.limits.max_attributes.saturating_sub(used_attrs),
                max_depth: max_height,
                depth_offset: 1,
            },
            Rc::clone(&status),
        );
        let context_name = QualName::new(None, ns!(html), LocalName::from(context_tag));
        let parser = parse_fragment(sink, ParseOpts::default(), context_name, Vec::new());
        // 汇报错误时用会话配置的上限值，而不是片段解析用的剩余量。
        let limits = self.limits;
        let frag = feed_in_chunks(parser, html, &status, true).map_err(|e| match e {
            DomError::NodeLimit(_) => DomError::NodeLimit(limits.max_nodes),
            DomError::StringLimit(_) => DomError::StringLimit(limits.max_string_bytes),
            DomError::AttributeLimit(_) => DomError::AttributeLimit(limits.max_attributes),
            DomError::DepthLimit(_) => DomError::DepthLimit(limits.max_depth),
            other => other,
        })?;

        // html5ever `parse_fragment` 会在根下生成一个隐式 `<html>` 容器，子节点位于其下。
        let top_children = frag.nodes[frag.document].children.clone();
        let source_ids: Vec<NodeId> = if top_children.len() == 1
            && matches!(
                &frag.nodes[top_children[0]].kind,
                NodeKind::Element { tag, .. } if tag == "html"
            ) {
            frag.nodes[top_children[0]].children.clone()
        } else {
            top_children
        };

        // 先整体核算要导入的节点 / 字节 / 属性，避免半途失败留下孤儿。
        let (mut nodes, mut bytes, mut attrs) = (0usize, 0usize, 0usize);
        for &src in &source_ids {
            frag.walk_polled(src, true, &mut |nid| {
                let (b, a) = kind_cost(&frag.nodes[nid].kind);
                nodes += 1;
                bytes += b;
                attrs += a;
                true
            })?;
        }
        // 模板内容不是子节点，单独核算（片段里的模板都在要导入的子树中）。
        let (tn, tb, ta) = Self::template_contents_cost(&frag)?;
        self.check_room(nodes + tn, bytes + tb, attrs + ta)?;
        let mut imported = Vec::with_capacity(source_ids.len());
        for src_id in source_ids {
            imported.push(self.import_subtree(&frag, src_id)?);
        }
        Ok(imported)
    }

    /// 从另一棵 Arena 导入子树（连同子树里模板元素的模板内容）。
    pub(crate) fn import_subtree(
        &mut self,
        other: &ScriptDom,
        src_root: NodeId,
    ) -> Result<NodeId, DomError> {
        let new_root = self.alloc(other.nodes[src_root].kind.clone())?;
        let mut stack = vec![(src_root, new_root)];
        let mut templates: Vec<(NodeId, NodeId)> = Vec::new();
        let mut poll = Poller::new();
        while let Some((src, dst)) = stack.pop() {
            if poll.tick() {
                return Err(DomError::Interrupted);
            }
            if other.template_contents.contains_key(&src) {
                templates.push((src, dst));
            }
            for &c in &other.nodes[src].children {
                let new_c = self.alloc(other.nodes[c].kind.clone())?;
                self.nodes[new_c].parent = Some(dst);
                self.nodes[dst].children.push(new_c);
                stack.push((c, new_c));
            }
        }
        self.import_template_contents(other, &templates)?;
        Ok(new_root)
    }

    /// 分配新节点（受节点总数、字符串字节与属性条数上限约束；优先复用已回收槽位）。
    pub fn alloc(&mut self, kind: NodeKind) -> Result<NodeId, DomError> {
        let (bytes, attrs) = kind_cost(&kind);
        self.check_room(1, bytes, attrs)?;
        if self.free.is_empty() && self.nodes.len() as u64 >= MAX_SLOTS {
            return Err(DomError::NodeLimit(self.limits.max_nodes));
        }
        self.string_bytes += bytes;
        self.attributes += attrs;
        let id = match self.free.pop() {
            Some(id) => {
                // 代际已在回收时加一：复用后旧句柄全部失效。
                self.freed[id] = false;
                id
            }
            None => {
                self.nodes.push(DomNode {
                    id: self.nodes.len(),
                    parent: None,
                    children: Vec::new(),
                    kind: NodeKind::Document,
                });
                self.exposed.push(false);
                self.freed.push(false);
                self.generations.push(0);
                self.nodes.len() - 1
            }
        };
        self.nodes[id] = DomNode {
            id,
            parent: None,
            children: Vec::new(),
            kind,
        };
        self.exposed[id] = false;
        self.sync_pool();
        Ok(id)
    }

    /// 回收脱离树的子树：子树里没有已暴露给脚本的节点、也没有 `<script>` 元素（运行时按节点 ID
    /// 记录脚本执行状态）时，整棵子树的槽位与记账一并释放；否则原样保留。
    ///
    /// 回收的槽位代际加一（此前发出的句柄全部失效）；代际用完的槽位退役，不再复用。
    /// 收集阶段被中断时整棵子树保留（不留下半回收状态）。
    fn release_if_unreachable(&mut self, root: NodeId) {
        if self.check_id(root).is_err() || self.nodes[root].parent.is_some() {
            return;
        }
        let mut ids = Vec::new();
        let mut stack = vec![root];
        let mut poll = Poller::new();
        while let Some(id) = stack.pop() {
            if poll.tick() || self.exposed[id] || self.tag_name(id) == Some("script") {
                return;
            }
            ids.push(id);
            stack.extend(self.nodes[id].children.iter().copied());
            // 模板内容随模板一起回收（片段本身已暴露给脚本时整棵保留）。
            if let Some(&content) = self.template_contents.get(&id) {
                stack.push(content);
            }
        }
        for id in ids {
            self.forget_node_state(id);
            let (bytes, attrs) = kind_cost(&self.nodes[id].kind);
            // 记账与 Arena 内容一致（父子关系无环、每个存活节点只计一次），不会下溢；
            // 万一失配也只饱和到 0，不 panic。
            self.string_bytes = self.string_bytes.saturating_sub(bytes);
            self.attributes = self.attributes.saturating_sub(attrs);
            self.nodes[id] = DomNode {
                id,
                parent: None,
                children: Vec::new(),
                kind: NodeKind::Comment(String::new()),
            };
            self.freed[id] = true;
            if self.generations[id] >= MAX_GENERATION {
                self.retired += 1;
            } else {
                self.generations[id] += 1;
                self.free.push(id);
            }
        }
        self.sync_pool();
    }

    pub fn node(&self, id: NodeId) -> Option<&DomNode> {
        self.nodes.get(id)
    }

    pub fn create_element(&mut self, tag: &str) -> Result<NodeId, DomError> {
        self.alloc(NodeKind::Element {
            tag: tag.to_ascii_lowercase(),
            attrs: Attributes::default(),
        })
    }

    pub fn create_text(&mut self, data: &str) -> Result<NodeId, DomError> {
        self.alloc(NodeKind::Text(data.to_owned()))
    }

    pub fn create_comment(&mut self, data: &str) -> Result<NodeId, DomError> {
        self.alloc(NodeKind::Comment(data.to_owned()))
    }

    pub fn create_fragment(&mut self) -> Result<NodeId, DomError> {
        self.alloc(NodeKind::DocumentFragment)
    }

    /// 创建独立的子 HTML 文档（支持 `document.implementation.createHTMLDocument("")`，jQuery 必需）。
    pub fn create_sub_document(&mut self) -> Result<NodeId, DomError> {
        let doc = self.alloc(NodeKind::Document)?;
        let html = self.create_element("html")?;
        let head = self.create_element("head")?;
        let body = self.create_element("body")?;
        self.append_child(doc, html)?;
        self.append_child(html, head)?;
        self.append_child(html, body)?;
        Ok(doc)
    }

    fn is_element(&self, id: NodeId) -> bool {
        matches!(
            self.nodes.get(id).map(|n| &n.kind),
            Some(NodeKind::Element { .. })
        )
    }

    fn find_child_element(&self, parent: NodeId, name: &str) -> Option<NodeId> {
        self.nodes
            .get(parent)?
            .children
            .iter()
            .copied()
            .find(|&id| {
                matches!(
                    &self.nodes[id].kind,
                    NodeKind::Element { tag, .. } if tag == name
                )
            })
    }

    pub fn special_node(&self, doc_id: NodeId, name: &str) -> Option<NodeId> {
        let html = self.find_child_element(doc_id, "html")?;
        if name == "html" {
            return Some(html);
        }
        self.find_child_element(html, name)
    }

    pub fn sibling(&self, id: NodeId, delta: i32, elements_only: bool) -> Option<NodeId> {
        let parent = self.nodes.get(id)?.parent?;
        let siblings = &self.nodes[parent].children;
        let pos = siblings.iter().position(|&c| c == id)?;
        let pick = |c: &NodeId| !elements_only || self.is_element(*c);
        if delta < 0 {
            siblings[..pos].iter().rev().copied().find(pick)
        } else {
            siblings[pos + 1..].iter().copied().find(pick)
        }
    }

    /// 按 W3C DOM 规范计算 `a.compareDocumentPosition(b)` 位掩码（供 jQuery Sizzle 排序）。
    pub fn compare_document_position(&self, a: NodeId, b: NodeId) -> u16 {
        if a == b {
            return 0;
        }
        if self.contains(a, b) {
            return 16 | 4; // CONTAINED_BY | FOLLOWING
        }
        if self.contains(b, a) {
            return 8 | 2; // CONTAINS | PRECEDING
        }
        let path_a = self.ancestor_chain(a);
        let path_b = self.ancestor_chain(b);
        if path_a.first() != path_b.first() {
            return 1 | 32 | if a < b { 4 } else { 2 }; // DISCONNECTED
        }
        let mut common = 0usize;
        while common + 1 < path_a.len()
            && common + 1 < path_b.len()
            && path_a[common + 1] == path_b[common + 1]
        {
            common += 1;
        }
        let lca = path_a[common];
        let child_a = path_a[common + 1];
        let child_b = path_b[common + 1];
        let children = &self.nodes[lca].children;
        let pos_a = children.iter().position(|&c| c == child_a).unwrap_or(0);
        let pos_b = children.iter().position(|&c| c == child_b).unwrap_or(0);
        if pos_a < pos_b {
            4 // FOLLOWING
        } else {
            2 // PRECEDING
        }
    }

    fn ancestor_chain(&self, id: NodeId) -> Vec<NodeId> {
        let mut chain = Vec::new();
        let mut cur = Some(id);
        while let Some(nid) = cur {
            chain.push(nid);
            cur = self.nodes.get(nid).and_then(|n| n.parent);
        }
        chain.reverse();
        chain
    }

    pub fn document_element(&self) -> Option<NodeId> {
        self.find_child_element(self.document, "html")
    }

    pub fn head(&self) -> Option<NodeId> {
        self.find_child_element(self.document_element()?, "head")
    }

    pub fn body(&self) -> Option<NodeId> {
        self.find_child_element(self.document_element()?, "body")
    }

    pub fn tag_name(&self, id: NodeId) -> Option<&str> {
        match &self.nodes.get(id)?.kind {
            NodeKind::Element { tag, .. } => Some(tag.as_str()),
            _ => None,
        }
    }

    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        let key = name.to_ascii_lowercase();
        match &self.nodes.get(id)?.kind {
            NodeKind::Element { attrs, .. } => attrs.get(&key),
            _ => None,
        }
    }

    pub(crate) fn frame_revision(&mut self, id: NodeId) -> u64 {
        *self.frame_revisions.entry(id).or_insert_with(|| {
            self.next_frame_revision += 1;
            self.next_frame_revision
        })
    }

    /// HTML iframe attribute change steps：srcdoc 遮蔽 src，sandbox 由下次导航读取。
    /// 同值重写也会重新处理属性。失效的旧文档不能在下一轮任务中复活。
    fn frame_attribute_changed(&mut self, id: NodeId, key: &str) {
        if key == "srcdoc" || (key == "src" && !self.has_attr(id, "srcdoc")) {
            self.frame_revisions.remove(&id);
        }
    }

    /// 设置属性（受字符串字节与属性条数上限约束；超限时属性保持原值）。非元素节点忽略。
    pub fn set_attr(&mut self, id: NodeId, name: &str, value: &str) -> Result<(), DomError> {
        self.set_attribute_data(id, name, value, None)
    }

    pub(crate) fn inline_groups(&self, id: NodeId) -> Option<&[Entry]> {
        let NodeKind::Element { attrs, .. } = &self.nodes.get(id)?.kind else {
            return None;
        };
        attrs.groups.as_deref()
    }

    pub(crate) fn set_attribute_data(
        &mut self,
        id: NodeId,
        name: &str,
        value: &str,
        entries: Option<Box<[Entry]>>,
    ) -> Result<(), DomError> {
        let key = name.to_ascii_lowercase();
        let entries = entries.filter(|_| key == "style");
        let size = value.len() + inline_group_bytes(entries.as_deref());
        let old_len = match self.nodes.get(id).map(|n| &n.kind) {
            Some(NodeKind::Element { attrs, .. }) => attrs.stored_value_len(&key),
            _ => return Ok(()),
        };
        let (add_bytes, add_attrs) = match old_len {
            Some(old) => (size.saturating_sub(old), 0),
            None => (key.len() + size, 1),
        };
        self.check_room(0, add_bytes, add_attrs)?;
        self.frame_attribute_changed(id, &key);
        if let NodeKind::Element { attrs, .. } = &mut self.nodes[id].kind {
            let style = key == "style";
            attrs.set(key, value.to_owned());
            if style {
                attrs.groups = entries;
            }
        }
        match old_len {
            Some(old) => self.string_bytes = self.string_bytes - old + size,
            None => {
                self.string_bytes += add_bytes;
                self.attributes += 1;
            }
        }
        self.sync_pool();
        Ok(())
    }

    pub fn remove_attr(&mut self, id: NodeId, name: &str) {
        let key = name.to_ascii_lowercase();
        if let Some(NodeKind::Element { attrs, .. }) = self.nodes.get_mut(id).map(|n| &mut n.kind) {
            if let Some(old) = attrs.stored_value_len(&key) {
                attrs.remove(&key);
                self.frame_attribute_changed(id, &key);
                self.string_bytes -= key.len() + old;
                self.attributes -= 1;
                self.sync_pool();
            }
        }
    }

    pub fn has_attr(&self, id: NodeId, name: &str) -> bool {
        self.attr(id, name).is_some()
    }

    /// 按书写顺序返回属性对。
    pub fn attrs_pairs(&self, id: NodeId) -> Vec<(String, String)> {
        match self.nodes.get(id).map(|n| &n.kind) {
            Some(NodeKind::Element { attrs, .. }) => attrs
                .iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
            _ => Vec::new(),
        }
    }

    pub fn detach(&mut self, child: NodeId) {
        if let Some(old_parent) = self.nodes.get_mut(child).and_then(|n| n.parent.take()) {
            self.nodes[old_parent].children.retain(|&c| c != child);
            self.disabled_styles.remove(&old_parent);
            self.forget_detached_state(child);
        }
    }

    /// 在 `parent` 下挂入高度为 `inserted_height()` 的子树后是否超出深度上限。
    /// 未设上限时不做任何遍历；祖先链只走到上限为止。
    fn exceeds_depth_limit(&self, parent: NodeId, inserted_height: impl FnOnce() -> usize) -> bool {
        if self.limits.max_depth == usize::MAX {
            return false;
        }
        let mut depth = 0usize;
        let mut cur = self.nodes.get(parent).and_then(|n| n.parent);
        while let Some(p) = cur {
            depth += 1;
            if depth > self.limits.max_depth {
                return true;
            }
            cur = self.nodes.get(p).and_then(|n| n.parent);
        }
        depth.saturating_add(inserted_height()) > self.limits.max_depth
    }

    /// 子树高度（单节点为 1）。被中断时返回 `usize::MAX`（调用方按超深处理，会话随即作废）。
    fn subtree_height(&self, id: NodeId) -> usize {
        let mut max = 0usize;
        let mut stack = vec![(id, 1usize)];
        let mut poll = Poller::new();
        while let Some((nid, h)) = stack.pop() {
            if poll.tick() {
                return usize::MAX;
            }
            max = max.max(h);
            for &c in &self.nodes[nid].children {
                stack.push((c, h + 1));
            }
        }
        max
    }

    /// DOM 规范「ensure pre-insert validity」：拒绝成环、非法父节点、错误的参考节点与超深嵌套。
    fn ensure_pre_insert_validity(
        &self,
        parent: NodeId,
        node: NodeId,
        child: Option<NodeId>,
    ) -> Result<(), DomError> {
        self.check_id(parent)?;
        self.check_id(node)?;
        if let Some(c) = child {
            self.check_id(c)?;
        }
        if !matches!(
            self.nodes[parent].kind,
            NodeKind::Document | NodeKind::DocumentFragment | NodeKind::Element { .. }
        ) {
            return Err(DomError::HierarchyRequest(
                "该类型节点不能拥有子节点".to_owned(),
            ));
        }
        // node 是 parent 的同一或祖先节点时插入会成环。
        if self.contains(node, parent) {
            return Err(DomError::HierarchyRequest(
                "新子节点是父节点的祖先（插入会成环）".to_owned(),
            ));
        }
        if let Some(c) = child {
            if self.nodes[c].parent != Some(parent) {
                return Err(DomError::NotFound(
                    "参考节点不是该父节点的子节点".to_owned(),
                ));
            }
        }
        match self.nodes[node].kind {
            NodeKind::Document => {
                return Err(DomError::HierarchyRequest(
                    "Document 不能作为子节点插入".to_owned(),
                ));
            }
            NodeKind::Text(_) if matches!(self.nodes[parent].kind, NodeKind::Document) => {
                return Err(DomError::HierarchyRequest(
                    "Document 不能直接包含文本节点".to_owned(),
                ));
            }
            _ => {}
        }
        let is_fragment = matches!(self.nodes[node].kind, NodeKind::DocumentFragment);
        if self.exceeds_depth_limit(parent, || {
            let h = self.subtree_height(node);
            if is_fragment {
                h.saturating_sub(1)
            } else {
                h
            }
        }) {
            return Err(DomError::DepthLimit(self.limits.max_depth));
        }
        Ok(())
    }

    /// 无校验地把 `node`（非片段）插到 `parent` 的 `before` 之前（`None` 为末尾）。
    fn insert_raw(&mut self, parent: NodeId, node: NodeId, before: Option<NodeId>) {
        self.detach(node);
        let pos = before
            .and_then(|r| self.nodes[parent].children.iter().position(|&c| c == r))
            .unwrap_or(self.nodes[parent].children.len());
        self.nodes[node].parent = Some(parent);
        self.nodes[parent].children.insert(pos, node);
        self.disabled_styles.remove(&parent);
    }

    /// 插入并返回实际挂到树上的节点（片段展开为其子节点）。
    fn insert_checked(
        &mut self,
        parent: NodeId,
        node: NodeId,
        child: Option<NodeId>,
    ) -> Result<Vec<NodeId>, DomError> {
        self.ensure_pre_insert_validity(parent, node, child)?;
        let mut reference = child;
        if reference == Some(node) {
            reference = self.sibling(node, 1, false);
        }
        if matches!(self.nodes[node].kind, NodeKind::DocumentFragment) {
            let moved = std::mem::take(&mut self.nodes[node].children);
            for &c in &moved {
                self.nodes[c].parent = None;
                self.insert_raw(parent, c, reference);
            }
            return Ok(moved);
        }
        self.insert_raw(parent, node, reference);
        Ok(vec![node])
    }

    /// `parent.appendChild(child)`，返回实际插入的节点列表。
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> Result<Vec<NodeId>, DomError> {
        self.insert_checked(parent, child, None)
    }

    /// `parent.insertBefore(new_child, ref_child)`，返回实际插入的节点列表。
    pub fn insert_before(
        &mut self,
        parent: NodeId,
        new_child: NodeId,
        ref_child: Option<NodeId>,
    ) -> Result<Vec<NodeId>, DomError> {
        self.insert_checked(parent, new_child, ref_child)
    }

    /// `parent.removeChild(child)`。
    pub fn remove_child(&mut self, parent: NodeId, child: NodeId) -> Result<NodeId, DomError> {
        self.check_id(parent)?;
        self.check_id(child)?;
        if self.nodes[child].parent != Some(parent) {
            return Err(DomError::NotFound(
                "要删除的节点不是该父节点的子节点".to_owned(),
            ));
        }
        self.detach(child);
        Ok(child)
    }

    /// `parent.replaceChild(new_child, old_child)`，返回实际插入的节点列表。
    pub fn replace_child(
        &mut self,
        parent: NodeId,
        new_child: NodeId,
        old_child: NodeId,
    ) -> Result<Vec<NodeId>, DomError> {
        self.check_id(old_child)?;
        if self.nodes[old_child].parent != Some(parent) {
            return Err(DomError::NotFound(
                "被替换节点不是该父节点的子节点".to_owned(),
            ));
        }
        // 校验时把 old_child 当作参考节点（它确实是 parent 的子节点）。
        self.ensure_pre_insert_validity(parent, new_child, Some(old_child))?;
        if new_child == old_child {
            return Ok(Vec::new());
        }
        let mut reference = self.sibling(old_child, 1, false);
        if reference == Some(new_child) {
            reference = self.sibling(new_child, 1, false);
        }
        self.detach(old_child);
        self.insert_checked(parent, new_child, reference)
    }

    /// 克隆节点（`deep` 时克隆整棵子树），迭代实现。先整体核算配额，不留下半截克隆。
    pub fn clone_node(&mut self, id: NodeId, deep: bool) -> Result<NodeId, DomError> {
        self.check_id(id)?;
        let (mut nodes, mut bytes, mut attrs) = (0usize, 0usize, 0usize);
        let mut count = |nid: NodeId| {
            let (b, a) = kind_cost(&self.nodes[nid].kind);
            nodes += 1;
            bytes += b;
            attrs += a;
        };
        if deep {
            self.walk_polled(id, true, &mut |nid| {
                count(nid);
                true
            })?;
        } else {
            count(id);
        }
        self.check_room(nodes, bytes, attrs)?;
        let root = self.alloc(self.nodes[id].kind.clone())?;
        if deep {
            let mut stack = vec![(id, root)];
            let mut templates: Vec<(NodeId, NodeId)> = Vec::new();
            let mut poll = Poller::new();
            while let Some((src, dst)) = stack.pop() {
                if poll.tick() {
                    return Err(DomError::Interrupted);
                }
                if self.template_contents.contains_key(&src) {
                    templates.push((src, dst));
                }
                let children = self.nodes[src].children.clone();
                for c in children {
                    let cc = self.alloc(self.nodes[c].kind.clone())?;
                    self.nodes[cc].parent = Some(dst);
                    self.nodes[dst].children.push(cc);
                    stack.push((c, cc));
                }
            }
            // HTML 模板的克隆步骤：深克隆时模板内容也复制一份。
            self.clone_template_contents(&templates)?;
        }
        Ok(root)
    }

    pub fn text_content(&self, id: NodeId) -> String {
        match self.nodes.get(id).map(|n| &n.kind) {
            Some(NodeKind::Text(s) | NodeKind::Comment(s)) => s.clone(),
            Some(NodeKind::Element { .. } | NodeKind::DocumentFragment) => {
                let mut out = String::new();
                self.walk_descendants(id, false, &mut |nid| {
                    if let NodeKind::Text(s) = &self.nodes[nid].kind {
                        out.push_str(s);
                    }
                });
                out
            }
            Some(NodeKind::Document) | None => String::new(),
        }
    }

    /// `node.textContent = value`（文本 / 注释节点为改写数据）。
    ///
    /// 元素 / 片段：先回收被替换掉、脚本已无法触及的旧子树（见 [`ScriptDom::mark_exposed`]），
    /// 再建新文本节点（优先复用刚回收的槽位），所以反复改写 `textContent` 不会累积节点。
    /// 新文本超出字符串配额时报错，旧内容保持不变。
    pub fn set_text_content(&mut self, id: NodeId, value: &str) -> Result<(), DomError> {
        self.check_id(id)?;
        match &self.nodes[id].kind {
            NodeKind::Text(old) | NodeKind::Comment(old) => {
                let old_len = old.len();
                self.check_room(0, value.len().saturating_sub(old_len), 0)?;
                if let NodeKind::Text(s) | NodeKind::Comment(s) = &mut self.nodes[id].kind {
                    *s = value.to_owned();
                }
                if let Some(parent) = self.nodes[id].parent {
                    self.disabled_styles.remove(&parent);
                }
                self.string_bytes = self.string_bytes - old_len + value.len();
                self.sync_pool();
            }
            NodeKind::Element { .. } | NodeKind::DocumentFragment => {
                // 先确认新文本放得下：可回收的旧子树会腾出配额，但只有确认成功后才真正替换。
                let (mut reclaim_nodes, mut reclaim_bytes) = (0usize, 0usize);
                for &c in &self.nodes[id].children {
                    let (n, b) = self.reclaimable(c);
                    reclaim_nodes += n;
                    reclaim_bytes += b;
                }
                if !value.is_empty() {
                    self.check_room(
                        1usize.saturating_sub(reclaim_nodes),
                        value.len().saturating_sub(reclaim_bytes),
                        0,
                    )?;
                }
                self.drop_children(id);
                if !value.is_empty() {
                    let tid = self.create_text(value)?;
                    self.insert_raw(id, tid, None);
                }
            }
            NodeKind::Document => {}
        }
        Ok(())
    }

    /// 替换全部子节点的提交阶段。保持线性代价，并使持有脚本引用的旧子树也丢弃滚动状态。
    fn drop_children(&mut self, id: NodeId) {
        for child in std::mem::take(&mut self.nodes[id].children) {
            self.detach(child);
            self.release_if_unreachable(child);
        }
    }

    /// 子树若可回收（无已暴露节点、无 `<script>`），回收能腾出的 `(节点数, 字符串字节数)`；否则 `(0, 0)`。
    fn reclaimable(&self, root: NodeId) -> (usize, usize) {
        let (mut nodes, mut bytes) = (0usize, 0usize);
        let mut stack = vec![root];
        let mut poll = Poller::new();
        while let Some(id) = stack.pop() {
            if poll.tick() || self.exposed[id] || self.tag_name(id) == Some("script") {
                return (0, 0);
            }
            nodes += 1;
            bytes += kind_cost(&self.nodes[id].kind).0;
            stack.extend(self.nodes[id].children.iter().copied());
            if let Some(&content) = self.template_contents.get(&id) {
                stack.push(content);
            }
        }
        (nodes, bytes)
    }

    /// `element.innerHTML = html`，返回新插入的顶层节点。
    pub fn set_inner_html(&mut self, id: NodeId, html: &str) -> Result<Vec<NodeId>, DomError> {
        self.check_id(id)?;
        if !matches!(
            self.nodes[id].kind,
            NodeKind::Element { .. } | NodeKind::DocumentFragment
        ) {
            return Err(DomError::HierarchyRequest(
                "该类型节点不支持 innerHTML".to_owned(),
            ));
        }
        let context_tag = self.tag_name(id).unwrap_or("div").to_owned();
        // 模板元素的 innerHTML 写入它的模板内容（HTML §4.12.3），解析上下文仍是 template。
        let id = match self.template_content(id)? {
            Some(content) => content,
            None => id,
        };
        // 解析途中就按剩余深度截停（恶意输入如 `'<div>'.repeat(1e5)` 不会先完整解析再报错）。
        let max_height = if self.limits.max_depth == usize::MAX {
            usize::MAX
        } else {
            self.limits
                .max_depth
                .saturating_sub(self.ancestor_count(id).min(self.limits.max_depth))
        };
        let parsed = self.parse_fragment_limited(&context_tag, html, max_height)?;
        if self.exceeds_depth_limit(id, || {
            parsed
                .iter()
                .map(|&c| self.subtree_height(c))
                .max()
                .unwrap_or(0)
        }) {
            return Err(DomError::DepthLimit(self.limits.max_depth));
        }
        self.drop_children(id);
        for &c in &parsed {
            self.insert_raw(id, c, None);
        }
        Ok(parsed)
    }

    /// 祖先个数（与 [`ScriptDom::exceeds_depth_limit`] 的计法一致：不含自身）。
    fn ancestor_count(&self, id: NodeId) -> usize {
        let mut n = 0usize;
        let mut cur = self.nodes.get(id).and_then(|node| node.parent);
        while let Some(p) = cur {
            n += 1;
            cur = self.nodes.get(p).and_then(|node| node.parent);
        }
        n
    }

    pub fn inner_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        // 模板元素序列化它的模板内容（HTML 片段序列化算法）。
        if let Some(children) = self.serialization_children_of(id) {
            for &c in children {
                self.serialize_node(c, &mut out);
            }
        }
        out
    }

    pub fn outer_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.serialize_node(id, &mut out);
        out
    }

    /// 序列化完整文档 HTML，即交给排版引擎的排版快照。DOCTYPE 按解析时的原样写回（没有 DOCTYPE
    /// 就不写），使排版端重新解析快照时得到与原文档相同的文档模式；连入文档、
    /// 滚动偏移非零的元素带保留属性 [`crate::node_state::SCROLL_OFFSET_ATTR`]，视口滚动位置
    /// 非零时根元素带 [`crate::node_state::VIEWPORT_SCROLL_ATTR`]（脚本可见的 `innerHTML` /
    /// `outerHTML` 不带）。保留属性的实际名字带进程级随机后缀（[`crate::node_state::reserved_name`]），
    /// 页面自己写的同名属性不输出，所以页面伪造不了它们。
    pub fn serialize_document(&self) -> String {
        self.serialize_document_with(None)
    }

    /// 同 [`Self::serialize_document`]，`marker` 为一段要放进 `<head>` 的标记（动画快照标记）：
    /// 在遍历到 `<head>` 的结束标签时写入，所以 `<head>` 里内联脚本 / 样式 / 注释的文本不影响它的位置。
    /// 文档没有 `<head>` 时写在根元素开始标签之后（重新解析时进入隐式的 `<head>`）；连根元素都没有时
    /// 写在末尾（DOCTYPE 之后）。
    pub fn serialize_document_with(&self, marker: Option<&str>) -> String {
        self.serialize_snapshot(marker).into_html()
    }

    pub(crate) fn serialize_snapshot(&self, marker: Option<&str>) -> SerializedDocument {
        let mut out = match &self.doctype {
            Some((name, public_id, system_id)) => doctype_markup(name, public_id, system_id),
            None => String::new(),
        };
        let mut snapshot = Snapshot {
            viewport: None,
            marker,
            head: self.head(),
            root: self.document_element(),
        };
        for &c in &self.nodes[self.document].children {
            self.serialize_node_with(c, &mut out, Some(&mut snapshot));
        }
        if let Some(marker) = snapshot.marker.take() {
            out.push_str(marker);
        }
        SerializedDocument {
            offset: snapshot
                .viewport
                .as_ref()
                .map(|_| self.viewport_scroll())
                .unwrap_or_default(),
            html: out,
            viewport: snapshot.viewport,
        }
    }

    /// HTML 重解析会拼接相邻文本并丢弃空节点。仅在确实需要时记录各直接子节点的
    /// UTF-8 长度，非文本用分号占位。普通 innerHTML / outerHTML 不经过此处。
    fn snapshot_text_runs(&self, id: NodeId) -> Option<String> {
        use std::fmt::Write;
        let children = self.serialization_children_of(id)?;
        let mut previous = false;
        let mut poll = Poller::new();
        let needed = children.iter().any(|&child| {
            if poll.tick() {
                return true;
            }
            let NodeKind::Text(text) = &self.nodes[child].kind else {
                previous = false;
                return false;
            };
            let split = previous || text.is_empty();
            previous = true;
            split
        });
        if !needed {
            return None;
        }
        let mut value = String::new();
        for &child in children {
            if poll.tick() {
                return None;
            }
            if let NodeKind::Text(text) = &self.nodes[child].kind {
                if !value.is_empty() && !value.ends_with(';') {
                    value.push(',');
                }
                write!(value, "{}", text.len()).ok()?;
            } else {
                value.push(';');
            }
        }
        Some(value)
    }

    fn serialize_node(&self, root: NodeId, out: &mut String) {
        self.serialize_node_with(root, out, None);
    }

    /// 显式栈序列化（不递归），深嵌套文档不会耗尽调用栈。每 1024 步询问一次中断检查，
    /// 被中断时停止（输出不完整，调用方随即因会话作废而丢弃）。`snapshot` 时附带滚动偏移属性、
    /// 写入快照标记（写入后从 `snapshot.marker` 取走）。
    fn serialize_node_with(
        &self,
        root: NodeId,
        out: &mut String,
        mut snapshot: Option<&mut Snapshot<'_>>,
    ) {
        enum Step {
            Open(NodeId),
            Close(NodeId),
        }
        let mut stack = vec![Step::Open(root)];
        let mut poll = Poller::new();
        while let Some(step) = stack.pop() {
            if poll.tick() {
                return;
            }
            let id = match step {
                Step::Close(id) => {
                    if let Some(snap) = snapshot.as_deref_mut() {
                        if snap.head == Some(id) {
                            if let Some(marker) = snap.marker.take() {
                                out.push_str(marker);
                            }
                        }
                    }
                    if let Some(tag) = self.tag_name(id) {
                        out.push_str("</");
                        out.push_str(tag);
                        out.push('>');
                    }
                    continue;
                }
                Step::Open(id) => id,
            };
            let Some(node) = self.nodes.get(id) else {
                continue;
            };
            match &node.kind {
                NodeKind::Document | NodeKind::DocumentFragment => {
                    stack.extend(node.children.iter().rev().map(|&c| Step::Open(c)));
                }
                NodeKind::Text(s) => {
                    let raw_parent =
                        node.parent
                            .and_then(|p| self.tag_name(p))
                            .is_some_and(|tag| {
                                is_raw_text_element(tag) || (tag == "noscript" && self.scripting)
                            });
                    if raw_parent {
                        out.push_str(s);
                    } else {
                        escape_html_text(s, out);
                    }
                }
                NodeKind::Comment(s) => {
                    out.push_str("<!--");
                    out.push_str(s);
                    out.push_str("-->");
                }
                NodeKind::Element { tag, attrs } => {
                    out.push('<');
                    out.push_str(tag);
                    let reserved_names = snapshot.is_some().then(|| {
                        [
                            crate::node_state::reserved_name(crate::node_state::SCROLL_OFFSET_ATTR),
                            crate::node_state::reserved_name(
                                crate::node_state::VIEWPORT_SCROLL_ATTR,
                            ),
                            crate::node_state::reserved_name(crate::node_state::TEXT_RUNS_ATTR),
                            crate::node_state::reserved_name(
                                crate::node_state::SHEET_DISABLED_ATTR,
                            ),
                            crate::node_state::reserved_name(
                                crate::node_state::SCROLL_DECLARATIONS_ATTR,
                            ),
                        ]
                    });
                    for (k, v) in attrs.iter() {
                        // 页面自己写的保留名属性不进快照：保留属性只能由这里按节点状态写出。
                        if reserved_names.is_some_and(|names| names.contains(&k)) {
                            continue;
                        }
                        out.push(' ');
                        out.push_str(k);
                        out.push_str("=\"");
                        escape_html_attr(v, out);
                        out.push('"');
                    }
                    if let Some(names) = reserved_names {
                        let reserved = [
                            (names[0], self.scroll_offset_attr(id)),
                            (names[1], self.viewport_scroll_attr(id)),
                            (names[2], self.snapshot_text_runs(id)),
                            (
                                names[3],
                                self.disabled_styles.contains(&id).then(String::new),
                            ),
                            (
                                names[4],
                                attrs
                                    .groups
                                    .as_deref()
                                    .and_then(crate::scroll_view::boundary::snapshot),
                            ),
                        ];
                        for (name, value) in reserved {
                            if let Some(value) = value {
                                let start = out.len();
                                out.push(' ');
                                out.push_str(name);
                                out.push_str("=\"");
                                escape_html_attr(&value, out);
                                out.push('"');
                                if name == names[1] {
                                    if let Some(snap) = snapshot.as_deref_mut() {
                                        snap.viewport = Some(start..out.len());
                                    }
                                }
                            }
                        }
                    }
                    out.push('>');
                    if let Some(snap) = snapshot.as_deref_mut() {
                        if snap.head.is_none() && snap.root == Some(id) {
                            if let Some(marker) = snap.marker.take() {
                                out.push_str(marker);
                            }
                        }
                    }
                    if !is_void_element(tag) {
                        stack.push(Step::Close(id));
                        let children = self.serialization_children_of(id).unwrap_or(&[]);
                        stack.extend(children.iter().rev().map(|&c| Step::Open(c)));
                    }
                }
            }
        }
    }

    pub fn element_children(&self, id: NodeId) -> Vec<NodeId> {
        self.nodes
            .get(id)
            .map(|n| {
                n.children
                    .iter()
                    .copied()
                    .filter(|&c| self.is_element(c))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// `ancestor` 是否为 `target` 的同一或祖先节点（父链无环由插入校验保证）。
    pub fn contains(&self, ancestor: NodeId, target: NodeId) -> bool {
        let mut cur = Some(target);
        while let Some(id) = cur {
            if id == ancestor {
                return true;
            }
            cur = self.nodes.get(id).and_then(|n| n.parent);
        }
        false
    }

    pub fn is_connected(&self, id: NodeId) -> bool {
        self.contains(self.document, id)
    }

    pub fn get_element_by_id(&self, root: NodeId, target_id: &str) -> Option<NodeId> {
        if target_id.is_empty() {
            return None;
        }
        let mut found = None;
        self.walk_descendant_elements(root, false, &mut |nid| {
            if found.is_none() && self.attr(nid, "id") == Some(target_id) {
                found = Some(nid);
            }
        });
        found
    }

    pub fn get_elements_by_tag_name(&self, root: NodeId, tag: &str) -> Vec<NodeId> {
        let want_all = tag == "*";
        let lower = tag.to_ascii_lowercase();
        let mut out = Vec::new();
        self.walk_descendant_elements(root, false, &mut |nid| {
            if want_all || self.tag_name(nid) == Some(lower.as_str()) {
                out.push(nid);
            }
        });
        out
    }

    pub fn get_elements_by_class_name(&self, root: NodeId, class_list: &str) -> Vec<NodeId> {
        let required: Vec<&str> = class_list.split_ascii_whitespace().collect();
        if required.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.walk_descendant_elements(root, false, &mut |nid| {
            let classes = self.attr(nid, "class").unwrap_or("");
            let matched = required
                .iter()
                .all(|req| classes.split_ascii_whitespace().any(|c| c == *req));
            if matched {
                out.push(nid);
            }
        });
        out
    }

    /// 树序中第一个匹配的后代元素。整次查询共用一个匹配上下文（记忆化 + 中断轮询），
    /// 被中断时返回错误。
    pub fn query_selector(&self, root: NodeId, selector: &str) -> Result<Option<NodeId>, String> {
        let compiled = SelectorList::parse(selector)?;
        // `:scope` 是调用查询的节点（元素、文档或片段）。
        let mut cx = MatchContext::with_scope(root);
        let mut found = None;
        let walked = self.walk_polled(root, false, &mut |nid| {
            if self.is_element(nid) && compiled.matches_in(self, nid, &mut cx) {
                found = Some(nid);
                return false;
            }
            !cx.aborted()
        });
        if walked.is_err() || cx.aborted() {
            return Err(DomError::Interrupted.to_string());
        }
        Ok(found)
    }

    /// 全部匹配的后代元素（树序）。整次查询共用一个匹配上下文（记忆化 + 中断轮询）。
    pub fn query_selector_all(&self, root: NodeId, selector: &str) -> Result<Vec<NodeId>, String> {
        let compiled = SelectorList::parse(selector)?;
        // `:scope` 是调用查询的节点（元素、文档或片段）。
        let mut cx = MatchContext::with_scope(root);
        let mut out = Vec::new();
        let walked = self.walk_polled(root, false, &mut |nid| {
            if self.is_element(nid) && compiled.matches_in(self, nid, &mut cx) {
                out.push(nid);
            }
            !cx.aborted()
        });
        if walked.is_err() || cx.aborted() {
            return Err(DomError::Interrupted.to_string());
        }
        Ok(out)
    }

    /// 先序遍历（显式栈）；`f` 返回 `false` 时提前结束。每 1024 步询问一次中断检查，
    /// 被中断时停止并返回 [`DomError::Interrupted`]。
    fn walk_polled(
        &self,
        id: NodeId,
        include_self: bool,
        f: &mut impl FnMut(NodeId) -> bool,
    ) -> Result<(), DomError> {
        let Some(node) = self.nodes.get(id) else {
            return Ok(());
        };
        let mut stack: Vec<NodeId> = Vec::new();
        if include_self {
            stack.push(id);
        } else {
            stack.extend(node.children.iter().rev());
        }
        let mut poll = Poller::new();
        while let Some(nid) = stack.pop() {
            if poll.tick() {
                return Err(DomError::Interrupted);
            }
            if !f(nid) {
                return Ok(());
            }
            stack.extend(self.nodes[nid].children.iter().rev());
        }
        Ok(())
    }

    /// 先序遍历；`f` 返回 `false` 时提前结束。被中断时静默停止（结果由调用方的会话作废丢弃）。
    fn walk_until(&self, id: NodeId, include_self: bool, f: &mut impl FnMut(NodeId) -> bool) {
        // 中断已由 Poller 记入会话状态，原生桥返回后作废会话；这里只需尽快停下。
        let _ = self.walk_polled(id, include_self, f);
    }

    /// 先序遍历 `id` 的后代（`include_self` 时含自身），显式栈实现。
    /// 被中断时静默停止（同 [`ScriptDom::walk_until`]）。
    pub fn walk_descendants(&self, id: NodeId, include_self: bool, f: &mut impl FnMut(NodeId)) {
        self.walk_until(id, include_self, &mut |nid| {
            f(nid);
            true
        });
    }

    /// 先序遍历 `id` 的后代元素（`include_self` 时含自身）。
    pub fn walk_descendant_elements(
        &self,
        id: NodeId,
        include_self: bool,
        f: &mut impl FnMut(NodeId),
    ) {
        self.walk_descendants(id, include_self, &mut |nid| {
            if self.is_element(nid) {
                f(nid);
            }
        });
    }

    /// 收集 `root`（含自身）子树中按树序出现的 `<script>` 元素 ID。
    pub fn script_elements_in(&self, root: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        self.walk_descendant_elements(root, true, &mut |nid| {
            if self.tag_name(nid) == Some("script") {
                out.push(nid);
            }
        });
        out
    }

    /// 计算节点在 UA 默认值 + 文档 `<style>` + 行内 `style` 下的基础计算样式（供 `getComputedStyle`）。
    ///
    /// 级联顺序：普通声明 < 行内普通声明 < `!important` 样式表声明 < 行内 `!important`；
    /// 同层按选择器特异性、再按书写顺序。
    pub fn computed_style_map(&self, id: NodeId) -> BTreeMap<String, String> {
        let rules = self.compiled_stylesheet_rules();
        let mut cx = MatchContext::new();
        self.computed_style_with(id, &rules, &mut cx, false)
    }

    /// 同一级联，但简写按层叠顺序展开成长属性、补齐初始值（见 [`crate::shorthand`]），
    /// 供 `getComputedStyle` 读长属性与序列化简写。表里不含简写本身；`currentcolor` 尚未解析。
    pub fn computed_longhand_map(&self, id: NodeId) -> BTreeMap<String, String> {
        self.longhands_for(id, None)
    }

    pub(crate) fn longhands_for(
        &self,
        id: NodeId,
        provider: Option<&dyn crate::LayoutProvider>,
    ) -> BTreeMap<String, String> {
        let rules = self.rules_for(provider);
        let mut cx = MatchContext::new();
        let mut map = self.computed_style_with(id, &rules, &mut cx, true);
        crate::shorthand::add_initial_longhands(&mut map);
        map
    }

    /// 节点是否「被渲染」：已连入文档，且自身与祖先元素都不是 `display: none`
    /// （供 `getBoundingClientRect` 等几何查询；样式表只解析一次，整条祖先链共用匹配上下文）。
    pub fn is_rendered(&self, id: NodeId) -> bool {
        let rules = self.compiled_stylesheet_rules();
        let mut cx = MatchContext::new();
        self.is_rendered_with(id, &rules, &mut cx)
    }

    /// 同 [`ScriptDom::is_rendered`]，用调用方预先编译的样式表与匹配上下文（需要对多个节点反复
    /// 判定时可共用一份）。`cx` 应是样式表语义（无作用域）的上下文。
    pub(crate) fn is_rendered_with(
        &self,
        id: NodeId,
        rules: &[CompiledRule],
        cx: &mut MatchContext,
    ) -> bool {
        if !self.is_connected(id) {
            return false;
        }
        let mut cur = Some(id);
        while let Some(nid) = cur {
            if self.tag_name(nid).is_some() {
                let cs = self.computed_style_with(nid, rules, cx, false);
                if cs.get("display").map(String::as_str) == Some("none") {
                    return false;
                }
            }
            if cx.aborted() {
                return false;
            }
            cur = self.nodes.get(nid).and_then(|n| n.parent);
        }
        true
    }

    pub(crate) fn computed_style_with(
        &self,
        id: NodeId,
        rules: &[CompiledRule],
        cx: &mut MatchContext,
        expand_shorthands: bool,
    ) -> BTreeMap<String, String> {
        let declarations = self.ordered_declarations(id, rules, cx);
        self.style_from_declarations(id, rules, cx, declarations, expand_shorthands)
    }

    /// 返回样式和能否仅由标签及命中规则决定。仅供同一次只读遍历使用。
    pub(crate) fn style_for_matches(
        &self,
        id: NodeId,
        rules: &[CompiledRule],
        cx: &mut MatchContext,
        matched: &[(usize, Specificity)],
    ) -> (BTreeMap<String, String>, bool) {
        let declarations = self.declarations_for_matches(id, rules, matched.iter().copied());
        let independent = self.attr(id, "style").is_none()
            && !declarations
                .iter()
                .any(|d| crate::transition::depends_on_parent(&d.name, &d.value));
        (
            self.style_from_declarations(id, rules, cx, declarations, true),
            independent,
        )
    }

    fn style_from_declarations(
        &self,
        id: NodeId,
        rules: &[CompiledRule],
        cx: &mut MatchContext,
        rules_here: Vec<Cascaded>,
        expand_shorthands: bool,
    ) -> BTreeMap<String, String> {
        #[cfg(test)]
        STYLE_BUILDS.set(STYLE_BUILDS.get() + 1);
        let mut map = BTreeMap::new();
        let tag = self.tag_name(id).unwrap_or("");
        map.insert("display".to_owned(), ua_default_display(tag).to_owned());
        map.insert("visibility".to_owned(), "visible".to_owned());
        map.insert("position".to_owned(), "static".to_owned());
        map.insert("opacity".to_owned(), "1".to_owned());

        self.transition_fields(id, rules, cx, &rules_here, &mut map);
        for Cascaded {
            name: k, value: v, ..
        } in rules_here
        {
            if crate::transition::canonical(&k).is_some() {
                continue;
            }
            if expand_shorthands {
                crate::shorthand::apply_declaration(&mut map, &k, &v);
            } else {
                map.insert(k, v);
            }
        }
        map
    }

    fn transition_fields(
        &self,
        id: NodeId,
        rules: &[CompiledRule],
        cx: &mut MatchContext,
        declarations: &[Cascaded],
        map: &mut BTreeMap<String, String>,
    ) {
        use crate::transition::{canonical, depends_on_parent, Inherited};
        if !declarations.iter().any(|d| canonical(&d.name).is_some()) {
            return;
        }
        let mut style = Inherited::default();
        if declarations
            .iter()
            .any(|d| depends_on_parent(&d.name, &d.value))
        {
            // 只在显式继承或变量代入时访问祖先。迭代到根避免深 DOM 占满工作线程栈。
            let mut ancestors = Vec::new();
            let mut current = self.nodes[id].parent;
            while let Some(parent) = current {
                if self.tag_name(parent).is_some() {
                    ancestors.push(parent);
                }
                current = self.nodes[parent].parent;
            }
            for parent in ancestors.into_iter().rev() {
                style.cascade(&self.ordered_declarations(parent, rules, cx));
            }
        }
        style.cascade(declarations);
        style.publish(map);
    }

    fn ordered_declarations(
        &self,
        id: NodeId,
        rules: &[CompiledRule],
        cx: &mut MatchContext,
    ) -> Vec<Cascaded> {
        self.declarations_for_matches(id, rules, self.matching_rules(id, rules, cx))
    }

    /// 逐元素执行选择器，保留列表中实际命中分支的特异性。
    pub(crate) fn matching_rules<'a>(
        &'a self,
        id: NodeId,
        rules: &'a [CompiledRule],
        cx: &'a mut MatchContext,
    ) -> impl Iterator<Item = (usize, Specificity)> + 'a {
        rules.iter().enumerate().filter_map(move |(i, rule)| {
            let selector = rule.selector.as_ref()?;
            selector
                .matching_specificity_in(self, id, cx)
                .map(|spec| (i, spec))
        })
    }

    fn declarations_for_matches(
        &self,
        id: NodeId,
        rules: &[CompiledRule],
        matched: impl Iterator<Item = (usize, Specificity)>,
    ) -> Vec<Cascaded> {
        // (层, 特异性, 顺序, 属性, 值)；层：0 样式表普通、1 行内普通、2 样式表 important、3 行内 important。
        let mut cascade: Vec<(u8, Specificity, usize, Cascaded)> = Vec::new();
        let mut order = 0usize;
        for (index, spec) in matched {
            let rule = &rules[index];
            for (k, v, important) in &rule.decls {
                cascade.push((
                    if *important { 2 } else { 0 },
                    spec,
                    order,
                    Cascaded {
                        name: k.clone(),
                        value: v.clone(),
                        from_shorthand: false,
                    },
                ));
                order += 1;
            }
        }
        if let Some(inline) = self.attr(id, "style") {
            let saved = self.inline_groups(id);
            let mut push = |name, value, important, from_shorthand| {
                cascade.push((
                    if important { 3 } else { 1 },
                    INLINE_SPECIFICITY,
                    order,
                    Cascaded {
                        name,
                        value,
                        from_shorthand,
                    },
                ));
                order += 1;
            };
            for (k, v, important) in parse_declarations(inline) {
                if saved.is_none()
                    || (crate::transition::canonical(&k).is_none()
                        && crate::scroll_view::boundary::axes(&k, false).is_none())
                {
                    push(k, v, important, false);
                }
            }
            for entry in saved.unwrap_or_default() {
                push(
                    entry.name.clone(),
                    entry.value.clone(),
                    entry.important,
                    entry.pending,
                );
            }
        }
        cascade.sort_by_key(|a| (a.0, a.1, a.2));
        cascade.into_iter().map(|(_, _, _, d)| d).collect()
    }

    fn collect_inline_css_rules(
        &self,
        provider: Option<&dyn crate::LayoutProvider>,
    ) -> Vec<CssRule> {
        let mut rules = Vec::new();
        self.walk_descendant_elements(self.document, false, &mut |nid| {
            if self.tag_name(nid) == Some("style")
                && !self.disabled_styles.contains(&nid)
                && crate::node_state::css_style_block(self.attr(nid, "type"))
                && stylesheet::media(self.attr(nid, "media").unwrap_or_default(), provider)
            {
                let css = self.text_content(nid);
                stylesheet::parse(&css, provider, &mut rules);
            }
        });
        rules
    }

    /// 文档样式表规则，选择器按标准 CSS（`fl_selectors`，与样式侧同一解析器）
    /// 预先编译（非法选择器记为 `None`，整条规则丢弃）。
    pub(crate) fn compiled_stylesheet_rules(&self) -> Vec<CompiledRule> {
        self.rules_for(None)
    }

    pub(crate) fn rules_for(
        &self,
        provider: Option<&dyn crate::LayoutProvider>,
    ) -> Vec<CompiledRule> {
        Self::compile_rules(self.collect_inline_css_rules(provider))
    }

    fn compile_rules(raw: Vec<CssRule>) -> Vec<CompiledRule> {
        let mut poll = Poller::new();
        let mut out = Vec::new();
        for rule in raw {
            if poll.tick() {
                break;
            }
            out.push(CompiledRule {
                selector: SelectorList::parse(&rule.selector).ok(),
                decls: rule.decls,
            });
        }
        out
    }
}

/// 选择器已编译的样式规则。
#[derive(Debug)]
pub(crate) struct CompiledRule {
    selector: Option<SelectorList>,
    decls: Vec<Declaration>,
}

/// 供共用选择器层（`fl_selectors`）的元素谓词读取的只读树接口。
///
/// - 文档与 DocumentFragment 不是元素（`local_name` 为 `None`），但作为父节点参与结构伪类；
/// - 本 DOM 在解析与 `createElement` 时把标签名、属性名一律转成小写（含 SVG 的 `foreignObject`、
///   `viewBox`），所以把所有元素都报告为 HTML 命名空间：类型 / 属性选择器按小写名比较，
///   否则外来元素的原样书写名字（`foreignObject`）永远对不上已小写化的存储。
impl fl_selectors::tree::Tree for ScriptDom {
    type Id = NodeId;

    fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.nodes.get(id).and_then(|n| n.parent)
    }

    fn children(&self, id: NodeId) -> &[NodeId] {
        match self.nodes.get(id) {
            Some(n) => &n.children,
            None => &[],
        }
    }

    fn local_name(&self, id: NodeId) -> Option<&str> {
        self.tag_name(id)
    }

    fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        ScriptDom::attr(self, id, name)
    }

    fn text(&self, id: NodeId) -> Option<&str> {
        match &self.nodes.get(id)?.kind {
            NodeKind::Text(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn is_html_element(&self, _id: NodeId) -> bool {
        true
    }
}

/// 解析声明块为有序 `(property, value, important)` 列表（同名后者覆盖前者）。
fn parse_declarations(raw: &str) -> Vec<Declaration> {
    let mut out: Vec<Declaration> = Vec::new();
    // 属性名 → `out` 下标，同名查找 O(1)（恶意的超长声明块不会退化成平方复杂度）。
    let mut index: HashMap<String, usize> = HashMap::new();
    let raw = stylesheet::without_comments(raw);
    for part in stylesheet::declarations(&raw) {
        let Some((k, v)) = part.trim().split_once(':') else {
            continue;
        };
        let k = k.trim();
        let key = if k.starts_with("--") {
            k.to_owned()
        } else {
            k.to_ascii_lowercase()
        };
        let value = v.trim();
        // 按 ASCII 分隔符定位，不能假设末尾十个字节从 UTF-8 字符边界开始。
        let (val, important) = match value.rsplit_once('!') {
            Some((prefix, suffix)) if suffix.trim().eq_ignore_ascii_case("important") => {
                (prefix.trim_end(), true)
            }
            _ => (value, false),
        };
        if key.is_empty() || val.is_empty() {
            continue;
        }
        // 过渡的简写和长写相互覆盖。保留书写顺序，避免无效后值抹掉有效前值。
        if crate::transition::canonical(&key).is_some() {
            out.push((key, val.to_owned(), important));
            continue;
        }
        if let Some(&idx) = index.get(&key) {
            // 同一声明块内：important 不被后来的普通声明覆盖。
            if !important && out[idx].2 {
                continue;
            }
            out[idx].0.clear();
        }
        index.insert(key.clone(), out.len());
        out.push((key, val.to_owned(), important));
    }
    out.retain(|(name, _, _)| !name.is_empty());
    out
}

/// 解析内联 `style="..."` 为有序 `(property, value)` 列表（丢弃 `!important` 标记）。
pub fn parse_inline_style(raw: &str) -> Vec<(String, String)> {
    parse_declarations(raw)
        .into_iter()
        .map(|(k, v, _)| (k, v))
        .collect()
}

fn ua_default_display(tag: &str) -> &'static str {
    match tag {
        "head" | "title" | "meta" | "link" | "style" | "script" | "template" | "noscript"
        | "rp" => "none",
        "html" | "body" | "div" | "p" | "ul" | "ol" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
        | "section" | "article" | "main" | "header" | "footer" | "blockquote" | "pre" | "form"
        | "dl" | "dt" | "dd" | "hr" => "block",
        "li" => "list-item",
        "table" => "table",
        "tr" => "table-row",
        "td" | "th" => "table-cell",
        "tbody" => "table-row-group",
        "thead" => "table-header-group",
        "ruby" => "ruby",
        "rt" => "ruby-text",
        _ => "inline",
    }
}

/// HTML 片段序列化算法：这些元素的文本子节点原样输出（`noscript` 另看文档是否启用脚本）。
fn is_raw_text_element(tag: &str) -> bool {
    matches!(
        tag,
        "script" | "style" | "xmp" | "iframe" | "noembed" | "noframes" | "plaintext"
    )
}

fn is_void_element(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn escape_html_text(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

/// 同一时刻序列化的活动文档和视口。只有序列化器亲自写入的视口属性可从比较中排除，
/// 其余内容（含脚本的字符串、样式状态、动画、嵌套滚动和文本节点边界）逐字节比较。
pub struct SerializedDocument {
    html: String,
    offset: [f64; 2],
    viewport: Option<std::ops::Range<usize>>,
}

impl SerializedDocument {
    pub fn html(&self) -> &str {
        &self.html
    }

    pub fn into_html(self) -> String {
        self.html
    }

    /// 同一文档上次发布的排版输入。移动原有缓冲区，无须保留第二份 HTML。
    pub fn into_content(mut self) -> String {
        if let Some(span) = self.viewport {
            self.html.replace_range(span, "");
        }
        self.html
    }

    pub fn is_scroll_of(&self, previous: &str, to: [f64; 2]) -> bool {
        if self.offset != to {
            return false;
        }
        let Some(span) = &self.viewport else {
            return self.html == previous;
        };
        previous.strip_prefix(&self.html[..span.start]) == Some(&self.html[span.end..])
    }
}

/// 完整文档序列化（排版快照）的附加状态：要写进 `<head>` 的标记与它的落点。
struct Snapshot<'a> {
    viewport: Option<std::ops::Range<usize>>,
    marker: Option<&'a str>,
    head: Option<NodeId>,
    root: Option<NodeId>,
}

/// 转义属性值（`&`、`"`、`<`、`>`）。
pub(crate) fn escape_html_attr(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

/// 每次喂给 `html5ever` 的输入块大小（字节）。块间检查超限标记与中断，解析器在恶意输入上
/// 最多多做一块的工作。
const PARSE_CHUNK_BYTES: usize = 1024;

/// 按块解析：每块之后检查 sink 的超限标记，`poll` 时再询问中断检查。
fn feed_in_chunks(
    mut parser: html5ever::driver::Parser<ArenaSink>,
    html: &str,
    status: &SinkStatus,
    poll: bool,
) -> Result<ScriptDom, DomError> {
    let mut rest = html;
    while !rest.is_empty() {
        let mut end = rest.len().min(PARSE_CHUNK_BYTES);
        while !rest.is_char_boundary(end) {
            end += 1;
        }
        parser.process(StrTendril::from_slice(&rest[..end]));
        rest = &rest[end..];
        if let Some(e) = status.overflow.take() {
            return Err(e);
        }
        // 每块按字节数计入执行步预算（确定性），再询问墙钟 / 取消。
        if poll && interrupt::charge_and_check(end as u64) {
            return Err(DomError::Interrupted);
        }
    }
    let dom = parser.finish();
    match status.overflow.take() {
        Some(e) => Err(e),
        None => Ok(dom),
    }
}

/// 解析期间的上限（片段解析时为会话剩余配额）。
#[derive(Debug, Clone, Copy)]
struct SinkLimits {
    max_nodes: usize,
    max_bytes: usize,
    max_attrs: usize,
    /// 节点深度减去 `depth_offset` 后允许的最大值（片段：顶层节点为 1）。
    max_depth: usize,
    depth_offset: usize,
}

/// 解析期间的记账与超限标记（sink 与驱动循环共享）。
#[derive(Default)]
struct SinkStatus {
    bytes: Cell<usize>,
    attrs: Cell<usize>,
    overflow: Cell<Option<DomError>>,
}

impl SinkStatus {
    fn tripped(&self) -> bool {
        let e = self.overflow.take();
        let tripped = e.is_some();
        self.overflow.set(e);
        tripped
    }

    fn trip(&self, e: DomError) {
        if !self.tripped() {
            self.overflow.set(Some(e));
        }
    }
}

struct ArenaSink {
    nodes: RefCell<Vec<DomNode>>,
    qual_names: RefCell<Vec<Option<QualName>>>,
    /// 每个节点到根的深度（根为 0）；只在追加时维护，用于解析途中的深度截停。
    depths: RefCell<Vec<usize>>,
    limits: SinkLimits,
    status: Rc<SinkStatus>,
    doctype: RefCell<Option<(String, String, String)>>,
    quirks_mode: Cell<QuirksMode>,
    /// `<template>` → 模板内容片段（解析器把模板里的标记放进片段，不挂在模板下）。
    template_contents: RefCell<BTreeMap<NodeId, NodeId>>,
}

impl ArenaSink {
    fn new(root_kind: NodeKind, limits: SinkLimits, status: Rc<SinkStatus>) -> Self {
        let root = DomNode {
            id: 0,
            parent: None,
            children: Vec::new(),
            kind: root_kind,
        };
        Self {
            nodes: RefCell::new(vec![root]),
            qual_names: RefCell::new(vec![None]),
            depths: RefCell::new(vec![0]),
            limits,
            status,
            doctype: RefCell::new(None),
            quirks_mode: Cell::new(QuirksMode::NoQuirks),
            template_contents: RefCell::new(BTreeMap::new()),
        }
    }

    /// 分配节点并记账。超限时置标记并改发「虚拟句柄」：只登记元素名（tree builder 仍要用
    /// `elem_name` / `same_node` 区分它们），不建节点；此后的树操作全部忽略，输出整体丢弃。
    /// 解析在下一个分块边界停下，虚拟句柄最多一块输入的量。
    fn alloc(&self, kind: NodeKind, qname: Option<QualName>) -> NodeId {
        if self.status.tripped() {
            return self.virtual_handle(qname);
        }
        let (bytes, attrs) = kind_cost(&kind);
        let mut nodes = self.nodes.borrow_mut();
        if nodes.len() >= self.limits.max_nodes {
            self.status.trip(DomError::NodeLimit(self.limits.max_nodes));
            drop(nodes);
            return self.virtual_handle(qname);
        }
        if !self.charge(bytes, attrs) {
            drop(nodes);
            return self.virtual_handle(qname);
        }
        let id = nodes.len();
        nodes.push(DomNode {
            id,
            parent: None,
            children: Vec::new(),
            kind,
        });
        self.qual_names.borrow_mut().push(qname);
        self.depths.borrow_mut().push(0);
        id
    }

    /// 超限后的句柄：与已有句柄互不相同（编号接在 `qual_names` 之后），不对应任何节点。
    fn virtual_handle(&self, qname: Option<QualName>) -> NodeId {
        let mut names = self.qual_names.borrow_mut();
        names.push(qname);
        names.len() - 1
    }

    /// 记入字符串字节与属性条数；超限时置标记并返回 `false`。
    fn charge(&self, bytes: usize, attrs: usize) -> bool {
        let b = self.status.bytes.get().saturating_add(bytes);
        if b > self.limits.max_bytes {
            self.status
                .trip(DomError::StringLimit(self.limits.max_bytes));
            return false;
        }
        let a = self.status.attrs.get().saturating_add(attrs);
        if a > self.limits.max_attrs {
            self.status
                .trip(DomError::AttributeLimit(self.limits.max_attrs));
            return false;
        }
        self.status.bytes.set(b);
        self.status.attrs.set(a);
        true
    }

    /// 记录 `child` 挂到 `parent` 下后的深度（连同它已有的后代一起平移），超过上限时置标记。
    fn track_depth(&self, parent: NodeId, child: NodeId) {
        let nodes = self.nodes.borrow();
        let mut depths = self.depths.borrow_mut();
        let mut stack = vec![(child, depths[parent] + 1)];
        let mut poll = Poller::new();
        while let Some((id, d)) = stack.pop() {
            if poll.tick() {
                self.status.trip(DomError::Interrupted);
                return;
            }
            depths[id] = d;
            if d.saturating_sub(self.limits.depth_offset) > self.limits.max_depth {
                self.status
                    .trip(DomError::DepthLimit(self.limits.max_depth));
                return;
            }
            stack.extend(nodes[id].children.iter().map(|&c| (c, d + 1)));
        }
    }

    fn detach(&self, child: NodeId) {
        let mut nodes = self.nodes.borrow_mut();
        if let Some(old_parent) = nodes[child].parent.take() {
            nodes[old_parent].children.retain(|&c| c != child);
        }
    }

    fn attributes_from(&self, attrs: Vec<Attribute>) -> Attributes {
        let mut list = Attributes::default();
        for a in attrs {
            list.set_if_absent(
                a.name.local.as_ref().to_ascii_lowercase(),
                a.value.to_string(),
            );
        }
        list
    }
}

impl TreeSink for ArenaSink {
    type Handle = NodeId;
    type Output = ScriptDom;
    type ElemName<'a>
        = Ref<'a, QualName>
    where
        Self: 'a;

    fn finish(self) -> Self::Output {
        let mut dom = ScriptDom {
            nodes: self.nodes.into_inner(),
            document: 0,
            limits: DomLimits::UNLIMITED,
            string_bytes: 0,
            attributes: 0,
            exposed: Vec::new(),
            free: Vec::new(),
            freed: Vec::new(),
            generations: Vec::new(),
            retired: 0,
            scripting: true,
            doctype: self.doctype.into_inner(),
            quirks_mode: self.quirks_mode.get(),
            template_contents: self.template_contents.into_inner(),
            scroll_offsets: BTreeMap::new(),
            disabled_styles: BTreeSet::new(),
            frame_revisions: BTreeMap::new(),
            next_frame_revision: 0,
            pool: PoolLink::default(),
        };
        dom.recount();
        dom
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> Self::Handle {
        0
    }

    fn elem_name<'a>(&'a self, target: &'a Self::Handle) -> Self::ElemName<'a> {
        let idx = *target;
        Ref::map(self.qual_names.borrow(), |names| {
            names[idx].as_ref().expect("elem_name 仅对元素节点调用")
        })
    }

    fn create_element(
        &self,
        name: QualName,
        attrs: Vec<Attribute>,
        _flags: ElementFlags,
    ) -> Self::Handle {
        if self.status.tripped() {
            return self.virtual_handle(Some(name));
        }
        let tag = name.local.as_ref().to_ascii_lowercase();
        let list = self.attributes_from(attrs);
        self.alloc(NodeKind::Element { tag, attrs: list }, Some(name))
    }

    fn create_comment(&self, text: StrTendril) -> Self::Handle {
        self.alloc(NodeKind::Comment(text.to_string()), None)
    }

    fn create_pi(&self, _target: StrTendril, data: StrTendril) -> Self::Handle {
        self.alloc(NodeKind::Comment(data.to_string()), None)
    }

    fn append(&self, parent: &Self::Handle, child: NodeOrText<Self::Handle>) {
        if self.status.tripped() {
            return;
        }
        match child {
            NodeOrText::AppendNode(id) => {
                self.detach(id);
                {
                    let mut nodes = self.nodes.borrow_mut();
                    nodes[id].parent = Some(*parent);
                    nodes[*parent].children.push(id);
                }
                self.track_depth(*parent, id);
            }
            NodeOrText::AppendText(text) => {
                {
                    let mut nodes = self.nodes.borrow_mut();
                    if let Some(&last_id) = nodes[*parent].children.last() {
                        if let NodeKind::Text(ref mut existing) = nodes[last_id].kind {
                            if self.charge(text.len(), 0) {
                                existing.push_str(&text);
                            }
                            return;
                        }
                    }
                }
                let id = self.alloc(NodeKind::Text(text.to_string()), None);
                if self.status.tripped() {
                    return;
                }
                {
                    let mut nodes = self.nodes.borrow_mut();
                    nodes[id].parent = Some(*parent);
                    nodes[*parent].children.push(id);
                }
                self.track_depth(*parent, id);
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &Self::Handle,
        prev_element: &Self::Handle,
        child: NodeOrText<Self::Handle>,
    ) {
        if self.status.tripped() {
            return;
        }
        let has_parent = self.nodes.borrow()[*element].parent.is_some();
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        name: StrTendril,
        public_id: StrTendril,
        system_id: StrTendril,
    ) {
        // 树构造器只在 initial 插入模式接受 DOCTYPE，因此至多一个。
        *self.doctype.borrow_mut() = Some((
            name.to_string(),
            public_id.to_string(),
            system_id.to_string(),
        ));
    }

    /// 模板内容是独立的文档片段（HTML §4.12.3），首次需要时为该模板建一个。超限后的虚拟句柄
    /// 原样返回（此后的树操作全部忽略）。
    fn get_template_contents(&self, target: &Self::Handle) -> Self::Handle {
        if let Some(&frag) = self.template_contents.borrow().get(target) {
            return frag;
        }
        if *target >= self.nodes.borrow().len() {
            return *target;
        }
        let frag = self.alloc(NodeKind::DocumentFragment, None);
        if frag < self.nodes.borrow().len() {
            self.template_contents.borrow_mut().insert(*target, frag);
        }
        frag
    }

    fn same_node(&self, x: &Self::Handle, y: &Self::Handle) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.quirks_mode.set(mode);
    }

    fn append_before_sibling(&self, sibling: &Self::Handle, new_node: NodeOrText<Self::Handle>) {
        if self.status.tripped() {
            return;
        }
        let Some(parent) = self.nodes.borrow()[*sibling].parent else {
            return;
        };
        match new_node {
            NodeOrText::AppendNode(id) => {
                self.detach(id);
                {
                    let mut nodes = self.nodes.borrow_mut();
                    let pos = nodes[parent]
                        .children
                        .iter()
                        .position(|&c| c == *sibling)
                        .unwrap_or(nodes[parent].children.len());
                    nodes[id].parent = Some(parent);
                    nodes[parent].children.insert(pos, id);
                }
                self.track_depth(parent, id);
            }
            NodeOrText::AppendText(text) => {
                {
                    let mut nodes = self.nodes.borrow_mut();
                    let pos = nodes[parent]
                        .children
                        .iter()
                        .position(|&c| c == *sibling)
                        .unwrap_or(nodes[parent].children.len());
                    if pos > 0 {
                        let prev_id = nodes[parent].children[pos - 1];
                        if let NodeKind::Text(ref mut existing) = nodes[prev_id].kind {
                            if self.charge(text.len(), 0) {
                                existing.push_str(&text);
                            }
                            return;
                        }
                    }
                }
                let id = self.alloc(NodeKind::Text(text.to_string()), None);
                if self.status.tripped() {
                    return;
                }
                {
                    let mut nodes = self.nodes.borrow_mut();
                    let pos = nodes[parent]
                        .children
                        .iter()
                        .position(|&c| c == *sibling)
                        .unwrap_or(nodes[parent].children.len());
                    nodes[id].parent = Some(parent);
                    nodes[parent].children.insert(pos, id);
                }
                self.track_depth(parent, id);
            }
        }
    }

    fn add_attrs_if_missing(&self, target: &Self::Handle, attrs: Vec<Attribute>) {
        if self.status.tripped() {
            return;
        }
        let mut nodes = self.nodes.borrow_mut();
        if let NodeKind::Element {
            attrs: ref mut list,
            ..
        } = nodes[*target].kind
        {
            for a in attrs {
                let name = a.name.local.as_ref().to_ascii_lowercase();
                if list.get(&name).is_some() {
                    continue;
                }
                if !self.charge(name.len() + a.value.len(), 1) {
                    return;
                }
                list.set_if_absent(name, a.value.to_string());
            }
        }
    }

    fn remove_from_parent(&self, target: &Self::Handle) {
        if self.status.tripped() {
            return;
        }
        self.detach(*target);
    }

    fn reparent_children(&self, node: &Self::Handle, new_parent: &Self::Handle) {
        if self.status.tripped() {
            return;
        }
        let children = {
            let mut nodes = self.nodes.borrow_mut();
            std::mem::take(&mut nodes[*node].children)
        };
        {
            let mut nodes = self.nodes.borrow_mut();
            for &c in &children {
                nodes[c].parent = Some(*new_parent);
                nodes[*new_parent].children.push(c);
            }
        }
        for c in children {
            self.track_depth(*new_parent, c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declaration_priority_respects_multibyte_values() {
        for value in ["日本語です", "汉字字体", "🍎🍐🍊", "日本!語です", "ééééééa"]
        {
            let css = format!("font-family:{value}; color: red !ImPoRtAnT; color: blue; --x:{value}!IMPORTANT; --x: fallback");
            let decls = parse_declarations(&css);
            assert_eq!(
                decls,
                vec![
                    ("font-family".into(), value.into(), false),
                    ("color".into(), "red".into(), true),
                    ("--x".into(), value.into(), true),
                ]
            );
        }
    }

    /// 人为构造父子环（公开 API 会拒绝成环，这里直接改 Arena）并装上「立即中断」的检查函数：
    /// 序列化、克隆与各树遍历都必须在轮询点停下，而不是无限循环、输出无限增长。
    #[test]
    fn long_walks_stop_at_poll_points_even_on_cyclic_arena() {
        let mut dom = ScriptDom::parse_document("<html><body><div id=a></div></body></html>");
        let body = dom.body().unwrap();
        let a = dom.get_element_by_id(dom.document, "a").unwrap();
        dom.nodes[a].children.push(body); // body → div → body
        interrupt::install(Some(Rc::new(|_| true)));
        let html = dom.outer_html(body);
        let inner = dom.inner_html(a);
        let text = dom.text_content(body);
        let mut visited = 0usize;
        dom.walk_descendants(body, true, &mut |_| visited += 1);
        let query = dom.query_selector_all(body, "div");
        let cloned = dom.clone_node(body, true);
        interrupt::install(None);
        assert!(html.len() < 64 * 1024, "outerHTML 长度 {}", html.len());
        assert!(inner.len() < 64 * 1024, "innerHTML 长度 {}", inner.len());
        assert!(text.is_empty());
        assert!(visited <= 1024, "遍历了 {visited} 步");
        assert!(query.is_err());
        assert_eq!(cloned, Err(DomError::Interrupted));
    }
}
