//! 不属于属性、也不是子节点的节点内部状态：`<template>` 的模板内容与滚动容器的滚动偏移。
//!
//! - **模板内容**（HTML §4.12.3）：每个 `<template>` 有一个独立的 `DocumentFragment`
//!   （`template.content`），解析器把模板里的标记放进它，而不是放在模板元素下面。所以模板内容
//!   不是模板的子节点：选择器查不到它们（`querySelectorAll` 只走子节点），它们不连入文档、不参与
//!   布局，脚本也不执行。序列化（`innerHTML` / `outerHTML`）时按规范输出模板内容。Blink 的
//!   `HTMLTemplateElement::content()` 同样是独立片段（放在惰性的 template 文档里）。
//! - **滚动偏移**（CSSOM View `scrollTop` / `scrollLeft`）：Blink 把它存在元素的
//!   `PaintLayerScrollableArea` 上，不在 DOM 里。这里存一张「节点 → (x, y)」表。序列化完整文档
//!   交给排版引擎时（[`ScriptDom::serialize_document`]），在连入文档的滚动容器上写一个保留属性
//!   [`SCROLL_OFFSET_ATTR`]。引擎读到这个属性后夹取偏移、平移被滚动的内容，并在该容器的裁剪内
//!   绘制（`fl_engine` 的 `scroll_offset.rs`）。脚本可见的序列化（`innerHTML` / `outerHTML`）
//!   不带这个属性。节点脱离父节点时（移除或移动）偏移归零，与 Blink 销毁布局盒时丢弃滚动位置一致。
//!   偏移是 CSSOM 的滚动位置：滚动原点在右 / 下侧的容器（RTL、竖排）取非正值，引擎按书写模式夹取。
//! - **视口滚动**（`window.scrollTo`、`scrollX` / `scrollY`、`document.scrollingElement`）：Blink 存在
//!   `LayoutView` 的滚动区域上。这里以文档节点为键存在同一张表里，序列化排版快照时写在根元素的
//!   保留属性 [`VIEWPORT_SCROLL_ATTR`] 上（文档节点没有开始标签）。

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::OnceLock;

use crate::dom::{DomError, NodeId, NodeKind, ScriptDom};
use crate::interrupt::Poller;

/// 排版快照里携带滚动偏移的保留属性（值为 `"x y"`，CSS 像素）。须与 `fl_engine` 的
/// `scroll_offset::SCROLL_OFFSET_ATTR` 一致。
pub const SCROLL_OFFSET_ATTR: &str = "data-fl-scroll-offset";

/// 排版快照里携带视口滚动位置的保留属性（写在根元素上，值为 `"x y"`）。须与 `fl_engine` 的
/// `scroll_offset::VIEWPORT_SCROLL_ATTR` 一致。
pub const VIEWPORT_SCROLL_ATTR: &str = "data-fl-viewport-scroll";

/// 脚本构造的相邻文本及空文本节点的边界，仅供同进程的布局快照传递。
pub const TEXT_RUNS_ATTR: &str = "data-fl-text-runs";

/// CSSOM 中属于样式表的禁用标志。不是 HTMLStyleElement 上的内容属性。
pub const SHEET_DISABLED_ATTR: &str = "data-fl-sheet-disabled";
/// CSSOM 展开后无法仅从 cssText 还原的滚动边界声明。
pub const SCROLL_DECLARATIONS_ATTR: &str = "data-fl-scroll-declarations";

/// HTML §4.2.6 更新样式块时严格按 ASCII 大小写比较，不接受 MIME 参数。
pub fn css_style_block(mime: Option<&str>) -> bool {
    mime.is_none_or(|s| s.is_empty() || s.eq_ignore_ascii_case("text/css"))
}

/// 排版快照里由 fl_script 写出的保留名（滚动偏移属性、动画快照标记和文本边界）的实际名字：`base` 加进程级随机
/// 后缀 `-<32 位十六进制>`。后缀只在本进程内的快照字符串里出现，页面脚本读不到（`innerHTML` 等不带
/// 保留属性，标记不在脚本 DOM 里），所以页面写不出能被引擎当真的保留属性或标记；没有脚本的静态页
/// 同样无法注入。`fl_engine` 用同一个函数识别它们。
pub fn reserved_name(base: &str) -> &'static str {
    static NAMES: OnceLock<[String; 6]> = OnceLock::new();
    let names = NAMES.get_or_init(|| {
        let nonce = snapshot_nonce();
        [
            SCROLL_OFFSET_ATTR,
            VIEWPORT_SCROLL_ATTR,
            ANIMATION_MARKER_NAME,
            TEXT_RUNS_ATTR,
            SHEET_DISABLED_ATTR,
            SCROLL_DECLARATIONS_ATTR,
        ]
        .map(|b| format!("{b}-{nonce}"))
    });
    match base {
        SCROLL_OFFSET_ATTR => &names[0],
        VIEWPORT_SCROLL_ATTR => &names[1],
        ANIMATION_MARKER_NAME => &names[2],
        TEXT_RUNS_ATTR => &names[3],
        SHEET_DISABLED_ATTR => &names[4],
        SCROLL_DECLARATIONS_ATTR => &names[5],
        _ => "",
    }
}

/// 动画快照标记 `<meta name=…>` 的基础名（实际名字见 [`reserved_name`]）。
pub const ANIMATION_MARKER_NAME: &str = "fushi-layout-animations";

/// 进程级随机后缀：两个独立随机种子的 `RandomState`（操作系统随机数播种）各取 64 位。
fn snapshot_nonce() -> String {
    let a = RandomState::new().hash_one(0x006e_6f6e_6365_u64);
    let b = RandomState::new().hash_one(0x0066_6c5f_736e_6170_u64);
    format!("{a:016x}{b:016x}")
}

impl ScriptDom {
    /// 返回 None 表示该元素使用原来的 disabled 属性语义。尚未关联样式表时，对
    /// style.disabled 赋值不生效。已关联时只改变样式表状态，不发送属性变更记录。
    pub(crate) fn inline_style_disabled(&mut self, id: NodeId, set: Option<bool>) -> Option<bool> {
        if self.tag_name(id) != Some("style") {
            return None;
        }
        if !self.is_connected(id) || !css_style_block(self.attr(id, "type")) {
            return Some(false);
        }
        let was = self.disabled_styles.contains(&id);
        match set {
            Some(true) => {
                self.disabled_styles.insert(id);
            }
            Some(false) => {
                self.disabled_styles.remove(&id);
            }
            None => {}
        }
        Some(was)
    }

    /// `<template>` 的模板内容片段；元素不是模板时为 `None`，模板还没有内容片段时现建一个
    /// （脚本 `createElement('template')` 建出的模板）。
    pub fn template_content(&mut self, id: NodeId) -> Result<Option<NodeId>, DomError> {
        if self.tag_name(id) != Some("template") {
            return Ok(None);
        }
        if let Some(&frag) = self.template_contents.get(&id) {
            return Ok(Some(frag));
        }
        let frag = self.create_fragment()?;
        self.template_contents.insert(id, frag);
        Ok(Some(frag))
    }

    /// 已有的模板内容片段（只读，不新建）。
    pub fn existing_template_content(&self, id: NodeId) -> Option<NodeId> {
        self.template_contents.get(&id).copied()
    }

    /// 序列化时用来代替子节点的节点：模板元素序列化它的模板内容（HTML 片段序列化算法），
    /// 其余节点就是自身。模板还没有内容片段时返回 `None`（序列化为空）。
    pub(crate) fn serialization_children_of(&self, id: NodeId) -> Option<&[NodeId]> {
        if self.tag_name(id) == Some("template") {
            let frag = self.template_contents.get(&id)?;
            return self.nodes.get(*frag).map(|n| n.children.as_slice());
        }
        self.nodes.get(id).map(|n| n.children.as_slice())
    }

    /// 深克隆时把模板内容一并复制（HTML「模板的克隆步骤」：只在克隆子节点时复制）。
    pub(crate) fn clone_template_contents(
        &mut self,
        pairs: &[(NodeId, NodeId)],
    ) -> Result<(), DomError> {
        for &(src, dst) in pairs {
            let Some(content) = self.template_contents.get(&src).copied() else {
                continue;
            };
            let copy = self.clone_node(content, true)?;
            self.template_contents.insert(dst, copy);
        }
        Ok(())
    }

    /// 从另一棵 Arena（片段解析的结果）导入时，把模板内容一起导入。
    pub(crate) fn import_template_contents(
        &mut self,
        other: &ScriptDom,
        pairs: &[(NodeId, NodeId)],
    ) -> Result<(), DomError> {
        for &(src, dst) in pairs {
            let Some(&content) = other.template_contents.get(&src) else {
                continue;
            };
            let copy = self.import_subtree(other, content)?;
            self.template_contents.insert(dst, copy);
        }
        Ok(())
    }

    /// `other` 里所有模板内容片段的节点数、字符串字节与属性条数（导入前的配额核算）。
    pub(crate) fn template_contents_cost(
        other: &ScriptDom,
    ) -> Result<(usize, usize, usize), DomError> {
        let (mut nodes, mut bytes, mut attrs) = (0usize, 0usize, 0usize);
        let mut poll = Poller::new();
        for &frag in other.template_contents.values() {
            let mut stack = vec![frag];
            while let Some(id) = stack.pop() {
                if poll.tick() {
                    return Err(DomError::Interrupted);
                }
                let Some(node) = other.nodes.get(id) else {
                    continue;
                };
                let (b, a) = crate::dom::kind_cost(&node.kind);
                nodes += 1;
                bytes += b;
                attrs += a;
                stack.extend(node.children.iter().copied());
            }
        }
        Ok((nodes, bytes, attrs))
    }

    /// 元素当前的滚动偏移（没有记录时为 0）。
    pub fn scroll_offset(&self, id: NodeId) -> [f64; 2] {
        self.scroll_offsets.get(&id).copied().unwrap_or([0.0, 0.0])
    }

    /// 记录元素的滚动偏移（非有限值按 0）。两轴都为 0 时删掉记录，序列化不再带保留属性。
    pub fn set_scroll_offset(&mut self, id: NodeId, offset: [f64; 2]) {
        let clean = offset.map(|v| if v.is_finite() { v } else { 0.0 });
        if clean == [0.0, 0.0] {
            self.scroll_offsets.remove(&id);
        } else if matches!(
            self.nodes.get(id).map(|n| &n.kind),
            Some(NodeKind::Element { .. })
        ) {
            self.scroll_offsets.insert(id, clean);
        }
    }

    /// 平滑滚动沿用滚动口的偏移记录，即使起点为零也保留到动画结束。
    /// 节点只要摘下过，该滚动口记录就会被销毁，旧动画下一帧不能恢复已失效的位置。
    pub(crate) fn track_scroll(&mut self, id: NodeId, running: bool) {
        if running {
            self.scroll_offsets.entry(id).or_default();
        } else if self.scroll_offset(id) == [0.; 2] {
            self.scroll_offsets.remove(&id);
        }
    }

    pub(crate) fn step_scroll(&mut self, id: NodeId, offset: [f64; 2]) -> bool {
        let Some(current) = self.scroll_offsets.get_mut(&id) else {
            return false;
        };
        *current = offset.map(|v| if v.is_finite() { v } else { 0. });
        true
    }

    /// 视口当前的滚动位置（没有记录时为 0）。
    pub fn viewport_scroll(&self) -> [f64; 2] {
        self.scroll_offsets
            .get(&self.document)
            .copied()
            .unwrap_or([0.0, 0.0])
    }

    /// 记录视口滚动位置（非有限值按 0）。两轴都为 0 时删掉记录。
    pub fn set_viewport_scroll(&mut self, offset: [f64; 2]) {
        let clean = offset.map(|v| if v.is_finite() { v } else { 0.0 });
        if clean == [0.0, 0.0] {
            self.scroll_offsets.remove(&self.document);
        } else {
            self.scroll_offsets.insert(self.document, clean);
        }
    }

    /// 序列化排版快照时根元素开始标签里追加的视口滚动属性（只给主文档的根元素、位置非零时）。
    pub(crate) fn viewport_scroll_attr(&self, id: NodeId) -> Option<String> {
        let [x, y] = self.scroll_offsets.get(&self.document).copied()?;
        if self.document_element() != Some(id) {
            return None;
        }
        Some(format!("{} {}", css_number(x), css_number(y)))
    }

    /// 子树脱离父节点：子树里所有元素的滚动偏移归零（Blink 移除 / 移动元素时重建布局盒，滚动
    /// 位置随旧的 `PaintLayerScrollableArea` 一起丢弃）。
    /// iframe 被移除时销毁子可导航对象，不能因同一任务内重新插入而恢复旧文档。
    pub(crate) fn forget_detached_state(&mut self, root: NodeId) {
        if self.scroll_offsets.is_empty()
            && self.frame_revisions.is_empty()
            && self.disabled_styles.is_empty()
        {
            return;
        }
        let mut stack = vec![root];
        let mut poll = Poller::new();
        while let Some(id) = stack.pop() {
            if poll.tick() {
                return;
            }
            self.scroll_offsets.remove(&id);
            self.frame_revisions.remove(&id);
            self.disabled_styles.remove(&id);
            if let Some(node) = self.nodes.get(id) {
                stack.extend(node.children.iter().copied());
            }
        }
    }

    /// 序列化时在元素开始标签里追加的滚动偏移属性（只给连入主文档、偏移非零的元素）。
    pub(crate) fn scroll_offset_attr(&self, id: NodeId) -> Option<String> {
        let [x, y] = self.scroll_offsets.get(&id).copied()?;
        if [x, y] == [0.; 2] || !self.is_connected(id) {
            return None;
        }
        Some(format!("{} {}", css_number(x), css_number(y)))
    }

    /// 节点回收时清掉它的附属状态。
    pub(crate) fn forget_node_state(&mut self, id: NodeId) {
        self.template_contents.remove(&id);
        self.scroll_offsets.remove(&id);
        self.frame_revisions.remove(&id);
        self.disabled_styles.remove(&id);
    }
}

/// 偏移的序列化：整数不带小数点，其余用最短往返表示（两端都按 `f64` 解析，往返无损）。
fn css_number(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}
