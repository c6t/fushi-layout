//! WHATWG HTML5 解析与紧凑 Arena DOM 树。
//!
//! 直接使用 `html5ever` 解析 HTML，保证隐式 `<html>`/`<head>`/`<body>` 补全、自闭合标签、
//! 字符实体（如 `&shy;`）及子节点顺序与 Chromium DOM 完全一致，从而天然对齐 `fl-tree/2` 的
//! 元素 `path` 与文本 `node_index`。

use std::borrow::Cow;
use std::cell::{Cell, Ref, RefCell};
use std::collections::BTreeMap;

use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{parse_document, Attribute, ParseOpts, QualName};

/// DOM 节点在 Arena 中的索引。
pub type NodeId = usize;

/// DOM 节点类型。
#[derive(Debug, Clone)]
pub enum NodeKind {
    Document,
    Element {
        tag: String,
        attrs: BTreeMap<String, String>,
    },
    Text(String),
    Comment,
}

/// 文档内的一个样式来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StyleSource {
    /// `<link rel="stylesheet" href>`
    Link(String),
    /// `<style>` 的文本内容
    Inline(String),
}

/// Arena 中的单个 DOM 节点。
#[derive(Debug, Clone)]
pub struct DomNode {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub kind: NodeKind,
}

/// 完整的 HTML5 DOM 树。
#[derive(Debug, Clone)]
pub struct DomTree {
    pub nodes: Vec<DomNode>,
    pub document: NodeId,
    /// 文档级默认语种回退（已去空白并转为小写）；仅在祖先链无任何 `lang` 属性时生效。
    pub(crate) default_lang: Option<String>,
    /// 宿主排版矩阵附加 CSS 规则（由渲染流水线注入最低优先级宿主矩阵级联层，作者样式优先覆盖）。
    pub(crate) host_matrix_css: Option<String>,
}

/// 保存解析器判定的文档模式；既有 DomTree 字面构造和节点编号保持不变。
#[derive(Debug, Clone)]
pub struct ParsedDocument {
    pub dom: DomTree,
    pub(crate) mode: QuirksMode,
    /// 文档是否启用脚本（HTML「scripting flag」）。禁用时（不带 `allow-scripts` 的沙箱子框架）
    /// `<noscript>` 的内容按标记解析，`<noscript>` 照常生成盒（Blink `HTMLNoScriptElement::LayoutObjectIsNeeded`）；
    /// 启用时它的内容是原始文本、不生成盒。
    pub(crate) scripting: bool,
}

impl ParsedDocument {
    /// 写入命中后的元素滚动偏移。使用与脚本快照相同的私有属性，不能从协议指定属性名。
    pub fn set_element_scroll(&mut self, id: NodeId, offset: [f64; 2]) -> Result<(), String> {
        if !offset.iter().all(|v| v.is_finite()) {
            return Err("滚动坐标必须有限".into());
        }
        let node = self.dom.nodes.get_mut(id).ok_or("无效滚动容器")?;
        let NodeKind::Element { attrs, .. } = &mut node.kind else {
            return Err("滚动容器必须是元素".into());
        };
        let key = fl_script::reserved_name(fl_script::SCROLL_OFFSET_ATTR);
        if offset == [0.; 2] {
            attrs.remove(key);
        } else {
            attrs.insert(key.to_owned(), format!("{} {}", offset[0], offset[1]));
        }
        Ok(())
    }

    /// 宿主视口沿用脚本快照的滚动入口，排版时由 CSSOM View 范围夹取。
    pub fn set_viewport_scroll(&mut self, offset: [f64; 2]) -> Result<(), String> {
        if !offset.iter().all(|v| v.is_finite()) {
            return Err("滚动坐标必须有限".into());
        }
        let root = self.dom.document_element().ok_or("缺少文档根")?;
        let NodeKind::Element { attrs, .. } = &mut self.dom.nodes[root].kind else {
            return Err("缺少文档根".into());
        };
        let name = fl_script::reserved_name(fl_script::VIEWPORT_SCROLL_ATTR);
        attrs.insert(name.to_owned(), format!("{} {}", offset[0], offset[1]));
        Ok(())
    }
}

impl From<DomTree> for ParsedDocument {
    fn from(dom: DomTree) -> Self {
        Self {
            dom,
            mode: QuirksMode::NoQuirks,
            scripting: true,
        }
    }
}

impl DomTree {
    /// 只需要 DOM 结构时使用。排版请保留 parse_document 返回的模式。
    pub fn parse(html: &str) -> DomTree {
        Self::parse_document(html).dom
    }

    /// 使用 HTML5 树构建器判定的模式，避免从 doctype 字符串再次猜测。
    pub fn parse_document(html: &str) -> ParsedDocument {
        Self::parse_document_scripting(html, true)
    }

    /// 同 [`Self::parse_document`]，`scripting` 为假时按「脚本禁用」解析（`<noscript>` 的内容是标记）。
    pub fn parse_document_scripting(html: &str, scripting: bool) -> ParsedDocument {
        let normalized = if is_xhtml_document(html) {
            expand_xhtml_self_closing_tags(html)
        } else {
            Cow::Borrowed(html)
        };
        let sink = ArenaSink::new();
        let opts = ParseOpts {
            tree_builder: TreeBuilderOpts {
                scripting_enabled: scripting,
                ..TreeBuilderOpts::default()
            },
            ..ParseOpts::default()
        };
        let mut parsed = parse_document(sink, opts).one(normalized.as_ref());
        parsed.scripting = scripting;
        crate::style::animation::detach_marker(&mut parsed.dom);
        let name = fl_script::reserved_name(fl_script::TEXT_RUNS_ATTR);
        if normalized.contains(name) {
            for id in 0..parsed.dom.nodes.len() {
                if let NodeKind::Element { attrs, .. } = &mut parsed.dom.nodes[id].kind {
                    if let Some(record) = attrs.remove(name) {
                        parsed.dom.restore_text_runs(id, &record);
                    }
                }
            }
        }
        parsed
    }

    /// 只接收同进程脚本快照的边界信息。先验证整份子节点记录，HTML 纠错、换行
    /// 规范化或不合法的 UTF-8 边界导致无法对应时保留原解析结果，不部分恢复。
    fn restore_text_runs(&mut self, parent: NodeId, record: &str) -> Option<()> {
        let mut children = self.nodes[parent].children.iter().copied().peekable();
        let mut plan = Vec::new();
        for (i, group) in record.split(';').enumerate() {
            if i > 0 {
                let id = children.next()?;
                if matches!(self.nodes[id].kind, NodeKind::Text(_)) {
                    return None;
                }
                plan.push((Some(id), None));
            }
            if group.is_empty() {
                continue;
            }
            let mut original = None;
            let mut text = "";
            if let Some(&id) = children.peek() {
                if let NodeKind::Text(s) = &self.nodes[id].kind {
                    original = children.next();
                    text = s;
                }
            }
            for len in group.split(',') {
                let len = len.parse::<usize>().ok()?;
                let part = text.get(..len)?;
                text = text.get(len..)?;
                plan.push((original.take(), Some(part.to_owned())));
            }
            if !text.is_empty() {
                return None;
            }
        }
        if children.next().is_some() {
            return None;
        }
        let mut restored = Vec::with_capacity(plan.len());
        for (existing, part) in plan {
            let id = match (existing, part) {
                (Some(id), text) => {
                    if let Some(s) = text {
                        self.nodes[id].kind = NodeKind::Text(s);
                    }
                    id
                }
                (None, Some(s)) => {
                    let id = self.nodes.len();
                    self.nodes.push(DomNode {
                        id,
                        parent: Some(parent),
                        children: Vec::new(),
                        kind: NodeKind::Text(s),
                    });
                    id
                }
                (None, None) => unreachable!("只有文本片段会新增节点"),
            };
            restored.push(id);
        }
        self.nodes[parent].children = restored;
        Some(())
    }

    pub fn node(&self, id: NodeId) -> &DomNode {
        &self.nodes[id]
    }

    /// 查找文档根 `<html>` 元素。
    pub fn document_element(&self) -> Option<NodeId> {
        self.nodes[self.document]
            .children
            .iter()
            .copied()
            .find(|&id| {
                matches!(
                    &self.nodes[id].kind,
                    NodeKind::Element { tag, .. } if tag == "html"
                )
            })
    }

    /// 按文档顺序收集样式来源（`<link rel="stylesheet">` 与 `<style>` 交错时保持原顺序，
    /// 这是 CSS 层叠「出现顺序」的依据）。
    pub fn stylesheet_sources(&self) -> Vec<StyleSource> {
        self.stylesheet_owners()
            .into_iter()
            .map(|(_, source)| source)
            .collect()
    }

    /// 同 [`Self::stylesheet_sources`]，并给出所属元素（`<link>` / `<style>`）：读 `media`
    /// 属性、求无前导 `@scope` 的作用域根用。
    pub fn stylesheet_owners(&self) -> Vec<(NodeId, StyleSource)> {
        let mut out: Vec<(NodeId, StyleSource)> = Vec::new();
        self.walk_elements(self.document, &mut |id| {
            let NodeKind::Element { tag, attrs } = &self.nodes[id].kind else {
                return;
            };
            if tag == "link"
                && !attrs.contains_key("disabled")
                && attrs.get("rel").is_some_and(|r| {
                    r.split_ascii_whitespace()
                        .any(|t| t.eq_ignore_ascii_case("stylesheet"))
                })
            {
                if let Some(href) = attrs.get("href") {
                    out.push((id, StyleSource::Link(href.clone())));
                }
            } else if tag == "style"
                && fl_script::node_state::css_style_block(attrs.get("type").map(String::as_str))
                && !attrs.contains_key(fl_script::reserved_name(
                    fl_script::node_state::SHEET_DISABLED_ATTR,
                ))
            {
                let mut text = String::new();
                for &c in &self.nodes[id].children {
                    if let NodeKind::Text(t) = &self.nodes[c].kind {
                        text.push_str(t);
                    }
                }
                out.push((id, StyleSource::Inline(text)));
            }
        });
        out
    }

    /// 在 `<head>` 的最前面插入一个 `<style>` 元素（与 DOM `head.prepend(style)` 等价）。
    /// 返回新元素的 id；文档没有 `<head>` 时返回 `None`。
    pub fn prepend_style_to_head(&mut self, css: &str) -> Option<NodeId> {
        let root = self.document_element()?;
        let head = self.nodes[root]
            .children
            .iter()
            .copied()
            .find(|&c| self.tag_name(c) == Some("head"))?;
        let style_id = self.nodes.len();
        self.nodes.push(DomNode {
            id: style_id,
            parent: Some(head),
            children: Vec::new(),
            kind: NodeKind::Element {
                tag: "style".to_owned(),
                attrs: BTreeMap::new(),
            },
        });
        let text_id = self.nodes.len();
        self.nodes.push(DomNode {
            id: text_id,
            parent: Some(style_id),
            children: Vec::new(),
            kind: NodeKind::Text(css.to_owned()),
        });
        self.nodes[style_id].children.push(text_id);
        self.nodes[head].children.insert(0, style_id);
        Some(style_id)
    }

    fn walk_elements(&self, id: NodeId, f: &mut impl FnMut(NodeId)) {
        if matches!(self.nodes[id].kind, NodeKind::Element { .. }) {
            f(id);
        }
        for &child in &self.nodes[id].children {
            self.walk_elements(child, f);
        }
    }

    pub fn tag_name(&self, id: NodeId) -> Option<&str> {
        match &self.nodes[id].kind {
            NodeKind::Element { tag, .. } => Some(tag.as_str()),
            _ => None,
        }
    }

    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        match &self.nodes[id].kind {
            NodeKind::Element { attrs, .. } => attrs.get(name).map(String::as_str),
            _ => None,
        }
    }

    pub fn has_class(&self, id: NodeId, class_name: &str) -> bool {
        self.attr(id, "class")
            .is_some_and(|c| c.split_ascii_whitespace().any(|t| t == class_name))
    }

    /// 设置文档级默认语种回退（供无 `lang` 属性的词典条目或卡面激活 `locl` 等语种排版规则）。
    /// 存入前去除首尾空白并转为 ASCII 小写；`None` 或纯空白字符串清空为 `None`。
    pub fn set_default_lang(&mut self, lang: Option<&str>) {
        self.default_lang = lang
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
    }

    /// 文档级默认语种回退（小写），未设置时返回 `None`。
    pub fn default_lang(&self) -> Option<&str> {
        self.default_lang.as_deref()
    }

    /// 设置宿主排版矩阵附加 CSS 规则（将注入低优先级宿主矩阵级联层，作者显式 CSS 始终优先覆盖）。
    /// `None`、空串或纯空白字符串归一为 `None`。
    pub fn set_host_matrix_css(&mut self, css: Option<&str>) {
        self.host_matrix_css = css.filter(|s| !s.trim().is_empty()).map(str::to_owned);
    }

    /// 宿主排版矩阵附加 CSS 规则，未设置时返回 `None`。
    pub fn host_matrix_css(&self) -> Option<&str> {
        self.host_matrix_css.as_deref()
    }

    /// 沿祖先链解析生效的 `xml:lang` / `lang` 属性（小写，`xml:lang` 优先于同元素 `lang`）。
    /// 显式空值 `xml:lang=""` 或 `lang=""` 表示声明语言未知，直接返回 `None`（不回退到 [`Self::default_lang`]）；
    /// 仅当整条祖先链均未设置语种属性时，回退到文档级默认语种 [`Self::default_lang`]。
    pub fn effective_lang(&self, id: NodeId) -> Option<String> {
        let mut cur = Some(id);
        while let Some(nid) = cur {
            if let Some(lang) = self
                .attr(nid, "xml:lang")
                .or_else(|| self.attr(nid, "lang"))
            {
                let trimmed = lang.trim();
                return (!trimmed.is_empty()).then(|| trimmed.to_ascii_lowercase());
            }
            cur = self.nodes[nid].parent;
        }
        self.default_lang.clone()
    }
}

struct ArenaSink {
    mode: Cell<QuirksMode>,
    nodes: RefCell<Vec<DomNode>>,
    qual_names: RefCell<Vec<Option<QualName>>>,
    /// `<template>` → 它的模板内容片段（HTML §4.12.3：解析器把模板里的标记放进一个游离的
    /// DocumentFragment，不作为模板元素的子节点；Blink `HTMLTemplateElement::content`）。
    template_contents: RefCell<BTreeMap<NodeId, NodeId>>,
}

impl ArenaSink {
    fn new() -> Self {
        let doc = DomNode {
            id: 0,
            parent: None,
            children: Vec::new(),
            kind: NodeKind::Document,
        };
        Self {
            mode: Cell::new(QuirksMode::NoQuirks),
            nodes: RefCell::new(vec![doc]),
            qual_names: RefCell::new(vec![None]),
            template_contents: RefCell::new(BTreeMap::new()),
        }
    }

    fn alloc(&self, kind: NodeKind, qname: Option<QualName>) -> NodeId {
        let mut nodes = self.nodes.borrow_mut();
        let id = nodes.len();
        nodes.push(DomNode {
            id,
            parent: None,
            children: Vec::new(),
            kind,
        });
        self.qual_names.borrow_mut().push(qname);
        id
    }

    fn detach(&self, child: NodeId) {
        let mut nodes = self.nodes.borrow_mut();
        if let Some(old_parent) = nodes[child].parent.take() {
            nodes[old_parent].children.retain(|&c| c != child);
        }
    }
}

impl TreeSink for ArenaSink {
    type Handle = NodeId;
    type Output = ParsedDocument;
    type ElemName<'a>
        = Ref<'a, QualName>
    where
        Self: 'a;

    fn finish(self) -> Self::Output {
        ParsedDocument {
            dom: DomTree {
                nodes: self.nodes.into_inner(),
                document: 0,
                default_lang: None,
                host_matrix_css: None,
            },
            mode: self.mode.get(),
            scripting: true,
        }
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
        let tag = name.local.as_ref().to_ascii_lowercase();
        let mut map: BTreeMap<String, String> = BTreeMap::new();
        insert_attrs(&mut map, attrs);
        self.alloc(NodeKind::Element { tag, attrs: map }, Some(name))
    }

    fn create_comment(&self, _text: StrTendril) -> Self::Handle {
        self.alloc(NodeKind::Comment, None)
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> Self::Handle {
        self.alloc(NodeKind::Comment, None)
    }

    fn append(&self, parent: &Self::Handle, child: NodeOrText<Self::Handle>) {
        match child {
            NodeOrText::AppendNode(id) => {
                self.detach(id);
                let mut nodes = self.nodes.borrow_mut();
                nodes[id].parent = Some(*parent);
                nodes[*parent].children.push(id);
            }
            NodeOrText::AppendText(text) => {
                {
                    let mut nodes = self.nodes.borrow_mut();
                    if let Some(&last_id) = nodes[*parent].children.last() {
                        if let NodeKind::Text(ref mut existing) = nodes[last_id].kind {
                            existing.push_str(&text);
                            return;
                        }
                    }
                }
                let id = self.alloc(NodeKind::Text(text.to_string()), None);
                let mut nodes = self.nodes.borrow_mut();
                nodes[id].parent = Some(*parent);
                nodes[*parent].children.push(id);
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &Self::Handle,
        prev_element: &Self::Handle,
        child: NodeOrText<Self::Handle>,
    ) {
        let has_parent = self.nodes.borrow()[*element].parent.is_some();
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        _name: StrTendril,
        _public_id: StrTendril,
        _system_id: StrTendril,
    ) {
    }

    fn get_template_contents(&self, target: &Self::Handle) -> Self::Handle {
        if let Some(&content) = self.template_contents.borrow().get(target) {
            return content;
        }
        // 模板内容是不连入文档树的片段（没有父节点，也不在任何节点的 children 里）：
        // 排版、样式与 fl-tree 转储都从文档根往下走，自然看不到它，与 Chromium 的 DOM 一致。
        let content = self.alloc(NodeKind::Document, None);
        self.template_contents.borrow_mut().insert(*target, content);
        content
    }

    fn same_node(&self, x: &Self::Handle, y: &Self::Handle) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.mode.set(mode);
    }

    fn append_before_sibling(&self, sibling: &Self::Handle, new_node: NodeOrText<Self::Handle>) {
        let parent = self.nodes.borrow()[*sibling]
            .parent
            .expect("append_before_sibling 要求 sibling 有父节点");
        match new_node {
            NodeOrText::AppendNode(id) => {
                self.detach(id);
                let mut nodes = self.nodes.borrow_mut();
                let pos = nodes[parent]
                    .children
                    .iter()
                    .position(|&c| c == *sibling)
                    .expect("sibling 必在父节点子列表中");
                nodes[id].parent = Some(parent);
                nodes[parent].children.insert(pos, id);
            }
            NodeOrText::AppendText(text) => {
                {
                    let mut nodes = self.nodes.borrow_mut();
                    let pos = nodes[parent]
                        .children
                        .iter()
                        .position(|&c| c == *sibling)
                        .expect("sibling 必在父节点子列表中");
                    if pos > 0 {
                        let prev_id = nodes[parent].children[pos - 1];
                        if let NodeKind::Text(ref mut existing) = nodes[prev_id].kind {
                            existing.push_str(&text);
                            return;
                        }
                    }
                }
                let id = self.alloc(NodeKind::Text(text.to_string()), None);
                let mut nodes = self.nodes.borrow_mut();
                let pos = nodes[parent]
                    .children
                    .iter()
                    .position(|&c| c == *sibling)
                    .expect("sibling 必在父节点子列表中");
                nodes[id].parent = Some(parent);
                nodes[parent].children.insert(pos, id);
            }
        }
    }

    fn add_attrs_if_missing(&self, target: &Self::Handle, attrs: Vec<Attribute>) {
        let mut nodes = self.nodes.borrow_mut();
        if let NodeKind::Element {
            attrs: ref mut map, ..
        } = nodes[*target].kind
        {
            insert_attrs(map, attrs);
        }
    }

    fn remove_from_parent(&self, target: &Self::Handle) {
        self.detach(*target);
    }

    fn reparent_children(&self, node: &Self::Handle, new_parent: &Self::Handle) {
        let children: Vec<NodeId> = {
            let mut nodes = self.nodes.borrow_mut();
            std::mem::take(&mut nodes[*node].children)
        };
        let mut nodes = self.nodes.borrow_mut();
        for c in children {
            nodes[c].parent = Some(*new_parent);
            nodes[*new_parent].children.push(c);
        }
    }
}

/// 将 `html5ever` 属性列表写入元素属性表：无前缀属性（如 SVG 2 `href`）优先于带前缀属性
/// （如 `xlink:href`），避免后者覆盖前者；带前缀外来属性保留 `prefix:local` 全名，
/// 仅对 `xlink:href` 在缺少无前缀 `href` 时兼容回填本地名 `href`（避免 `xlink:type` 等
/// 其他带前缀属性泄漏到无前缀属性名并误命中无前缀属性选择器）。
fn insert_attrs(map: &mut BTreeMap<String, String>, attrs: Vec<Attribute>) {
    let mut prefixed = Vec::new();
    for a in attrs {
        if let Some(prefix) = a.name.prefix.as_deref() {
            prefixed.push((
                prefix.to_ascii_lowercase(),
                a.name.local.as_ref().to_ascii_lowercase(),
                a.value.to_string(),
            ));
        } else {
            map.entry(a.name.local.as_ref().to_ascii_lowercase())
                .or_insert_with(|| a.value.to_string());
        }
    }
    for (prefix, local, value) in prefixed {
        let full = format!("{prefix}:{local}");
        if prefix == "xlink" && local == "href" {
            map.entry(full).or_insert_with(|| value.clone());
            map.entry(local).or_insert(value);
        } else {
            map.entry(full).or_insert(value);
        }
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn contains_ascii_case_insensitive(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

/// 检查 `<html ...>` 开始标签的属性段中是否包含 `xmlns="http://www.w3.org/1999/xhtml"`。
fn html_start_tag_has_xhtml_xmlns(attrs_slice: &str) -> bool {
    let bytes = attrs_slice.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'=' | b'/' | b'>')
        {
            i += 1;
        }
        let name = &bytes[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            if name.is_empty() {
                i += 1;
            }
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let Some(&first) = bytes.get(i) else {
            break;
        };
        let val = if matches!(first, b'"' | b'\'') {
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != first {
                i += 1;
            }
            let slice = &bytes[val_start..i];
            if i < bytes.len() {
                i += 1;
            }
            slice
        } else {
            let val_start = i;
            while i < bytes.len()
                && !bytes[i].is_ascii_whitespace()
                && !matches!(bytes[i], b'/' | b'>')
            {
                i += 1;
            }
            &bytes[val_start..i]
        };
        if name.eq_ignore_ascii_case(b"xmlns") && val == b"http://www.w3.org/1999/xhtml" {
            return true;
        }
    }
    false
}

/// 判断文档头部（去前导 BOM / 空白，跳过任意长度注释、处理指令与 DOCTYPE）是否为 XHTML 文档。
/// 普通 HTML5 文档在首个起始标签处即返回 `false`，保持字节级零改动。
fn is_xhtml_document(html: &str) -> bool {
    let trimmed = html.strip_prefix('\u{FEFF}').unwrap_or(html).trim_start();
    let bytes = trimmed.as_bytes();
    if bytes
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"<?xml"))
    {
        return true;
    }
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'<' {
            return false;
        }
        if bytes[i..].starts_with(b"<!--") {
            let Some(rel) = find_subslice(&bytes[i + 4..], b"-->") else {
                return false;
            };
            i += 4 + rel + 3;
            continue;
        }
        if bytes[i..].starts_with(b"<?") {
            let Some(rel) = find_subslice(&bytes[i + 2..], b"?>") else {
                return false;
            };
            i += 2 + rel + 2;
            continue;
        }
        if bytes[i..].starts_with(b"<!") {
            let is_doctype = bytes
                .get(i..i + 9)
                .is_some_and(|p| p.eq_ignore_ascii_case(b"<!doctype"))
                && bytes
                    .get(i + 9)
                    .is_none_or(|b| b.is_ascii_whitespace() || *b == b'>');
            let start = i;
            let mut j = i + 2;
            let mut quote: Option<u8> = None;
            let mut bracket_depth: usize = 0;
            let mut end = None;
            while j < bytes.len() {
                let b = bytes[j];
                if let Some(q) = quote {
                    if b == q {
                        quote = None;
                    }
                } else {
                    match b {
                        b'"' | b'\'' => quote = Some(b),
                        b'[' => bracket_depth += 1,
                        b']' => bracket_depth = bracket_depth.saturating_sub(1),
                        b'>' if bracket_depth == 0 => {
                            end = Some(j + 1);
                            break;
                        }
                        _ => {}
                    }
                }
                j += 1;
            }
            let Some(next) = end else {
                return is_doctype && contains_ascii_case_insensitive(&bytes[start..], b"xhtml");
            };
            if is_doctype && contains_ascii_case_insensitive(&bytes[start..next], b"xhtml") {
                return true;
            }
            i = next;
            continue;
        }
        if bytes
            .get(i..i + 5)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"<html"))
            && bytes
                .get(i + 5)
                .is_none_or(|b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/'))
        {
            let mut j = i + 5;
            let mut quote: Option<u8> = None;
            while j < bytes.len() {
                let b = bytes[j];
                if let Some(q) = quote {
                    if b == q {
                        quote = None;
                    }
                } else if matches!(b, b'"' | b'\'') {
                    quote = Some(b);
                } else if b == b'>' {
                    break;
                }
                j += 1;
            }
            return html_start_tag_has_xhtml_xmlns(&trimmed[i + 5..j]);
        }
        return false;
    }
    false
}

fn is_html_void_tag(tag_lower: &str) -> bool {
    matches!(
        tag_lower,
        "area"
            | "base"
            | "basefont"
            | "bgsound"
            | "br"
            | "col"
            | "embed"
            | "frame"
            | "hr"
            | "img"
            | "input"
            | "keygen"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// 在 `<script>` / `<style>` 原始文本块中查找匹配的结束标签 `</tag ...>`，返回其 `>` 后的位置。
fn find_raw_text_end(bytes: &[u8], start: usize, tag: &[u8]) -> usize {
    let mut i = start;
    while i + 2 + tag.len() <= bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1] == b'/'
            && bytes[i + 2..i + 2 + tag.len()].eq_ignore_ascii_case(tag)
        {
            let after = i + 2 + tag.len();
            if bytes
                .get(after)
                .is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'>'))
            {
                let mut j = after;
                while j < bytes.len() && bytes[j] != b'>' {
                    j += 1;
                }
                return if j < bytes.len() { j + 1 } else { bytes.len() };
            }
        }
        i += 1;
    }
    bytes.len()
}

/// 将 XHTML 文档中位于 `<svg>` / `<math>` 之外的非 void 自闭合标签（如 `<a id="p12"/>`、
/// `<div class="pagebreak"/>`、`<script src="..."/>`）展开为 `<tag ...></tag>`，
/// 防止 HTML5 解析器忽略 `/>` 导致后续正文被吞入未闭合元素。
/// 若整篇文档无需展开任何标签，返回 [`Cow::Borrowed`] 零拷贝。
fn expand_xhtml_self_closing_tags(html: &str) -> Cow<'_, str> {
    let bytes = html.as_bytes();
    let mut out: Option<String> = None;
    let mut copy_from: usize = 0;
    let mut svg_depth: usize = 0;
    let mut math_depth: usize = 0;
    let mut i: usize = 0;

    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        // 注释 `<!-- ... -->`
        if bytes[i..].starts_with(b"<!--") {
            let Some(rel) = find_subslice(&bytes[i + 4..], b"-->") else {
                break;
            };
            i += 4 + rel + 3;
            continue;
        }
        // CDATA `<![CDATA[ ... ]]>`：`<svg>` / `<math>` 外会被 HTML5 解析器当成错误注释丢弃，
        // 需在非外部内容中转义为普通文本保留原内容。
        if bytes[i..].starts_with(b"<![CDATA[") {
            let Some(rel) = find_subslice(&bytes[i + 9..], b"]]>") else {
                break;
            };
            let cdata_start = i + 9;
            let cdata_end = cdata_start + rel;
            let end = cdata_end + 3;
            if svg_depth == 0 && math_depth == 0 {
                let buf = out.get_or_insert_with(|| String::with_capacity(html.len() + 64));
                buf.push_str(&html[copy_from..i]);
                for ch in html[cdata_start..cdata_end].chars() {
                    match ch {
                        '&' => buf.push_str("&amp;"),
                        '<' => buf.push_str("&lt;"),
                        '>' => buf.push_str("&gt;"),
                        _ => buf.push(ch),
                    }
                }
                copy_from = end;
            }
            i = end;
            continue;
        }
        // 处理指令 `<? ... ?>`
        if bytes[i..].starts_with(b"<?") {
            let Some(rel) = find_subslice(&bytes[i + 2..], b"?>") else {
                break;
            };
            i += 2 + rel + 2;
            continue;
        }
        // 声明 `<! ... >`（含 DOCTYPE 内部子集 `[ ... ]`）
        if bytes[i..].starts_with(b"<!") {
            let mut j = i + 2;
            let mut quote: Option<u8> = None;
            let mut bracket_depth: usize = 0;
            let mut end = None;
            while j < bytes.len() {
                let b = bytes[j];
                if let Some(q) = quote {
                    if b == q {
                        quote = None;
                    }
                } else {
                    match b {
                        b'"' | b'\'' => quote = Some(b),
                        b'[' => bracket_depth += 1,
                        b']' => bracket_depth = bracket_depth.saturating_sub(1),
                        b'>' if bracket_depth == 0 => {
                            end = Some(j + 1);
                            break;
                        }
                        _ => {}
                    }
                }
                j += 1;
            }
            let Some(next) = end else {
                break;
            };
            i = next;
            continue;
        }
        // 结束标签 `</tagName ...>`
        if bytes.get(i + 1) == Some(&b'/') {
            let name_start = i + 2;
            let mut name_end = name_start;
            while name_end < bytes.len()
                && !bytes[name_end].is_ascii_whitespace()
                && !matches!(bytes[name_end], b'/' | b'>' | b'<')
            {
                name_end += 1;
            }
            let end_name = &html[name_start..name_end];
            if end_name.eq_ignore_ascii_case("svg") {
                svg_depth = svg_depth.saturating_sub(1);
            } else if end_name.eq_ignore_ascii_case("math") {
                math_depth = math_depth.saturating_sub(1);
            }
            let mut j = name_end;
            while j < bytes.len() && !matches!(bytes[j], b'>' | b'<') {
                j += 1;
            }
            i = if bytes.get(j) == Some(&b'>') {
                j + 1
            } else {
                j
            };
            continue;
        }
        // 开始标签 `<tagName ...>`
        let Some(&first) = bytes.get(i + 1) else {
            break;
        };
        if !(first.is_ascii_alphabetic() || first == b'_' || first == b':' || first >= 0x80) {
            i += 1;
            continue;
        }
        let name_start = i + 1;
        let mut name_end = name_start;
        while name_end < bytes.len()
            && !bytes[name_end].is_ascii_whitespace()
            && !matches!(bytes[name_end], b'/' | b'>' | b'<')
        {
            name_end += 1;
        }
        let tag_name = &html[name_start..name_end];

        let mut j = name_end;
        let mut quote: Option<u8> = None;
        let mut gt_pos = None;
        while j < bytes.len() {
            let b = bytes[j];
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
            } else if matches!(b, b'"' | b'\'') {
                quote = Some(b);
            } else if b == b'>' {
                gt_pos = Some(j);
                break;
            }
            j += 1;
        }
        let Some(gt) = gt_pos else {
            break;
        };

        let self_closing = gt > name_end && bytes[gt - 1] == b'/';
        let in_foreign = svg_depth > 0 || math_depth > 0;
        let tag_lower = tag_name.to_ascii_lowercase();

        if tag_lower == "svg" {
            if !self_closing {
                svg_depth += 1;
            }
            i = gt + 1;
            continue;
        }
        if tag_lower == "math" {
            if !self_closing {
                math_depth += 1;
            }
            i = gt + 1;
            continue;
        }

        if !in_foreign && self_closing && !is_html_void_tag(&tag_lower) {
            let slash_pos = gt - 1;
            let buf = out.get_or_insert_with(|| String::with_capacity(html.len() + 64));
            buf.push_str(&html[copy_from..slash_pos]);
            buf.push_str("></");
            buf.push_str(tag_name);
            buf.push('>');
            copy_from = gt + 1;
            i = gt + 1;
            continue;
        }

        i = gt + 1;
        if !self_closing && (tag_lower == "script" || tag_lower == "style") {
            let raw_start = i;
            let raw_end = find_raw_text_end(bytes, raw_start, tag_lower.as_bytes());
            if !in_foreign {
                let mut k = raw_start;
                while k < raw_end {
                    let Some(rel) = find_subslice(&bytes[k..raw_end], b"<![CDATA[") else {
                        break;
                    };
                    let marker = k + rel;
                    let content_start = marker + 9;
                    let Some(close_rel) = find_subslice(&bytes[content_start..raw_end], b"]]>")
                    else {
                        break;
                    };
                    let content_end = content_start + close_rel;
                    let buf = out.get_or_insert_with(|| String::with_capacity(html.len() + 64));
                    buf.push_str(&html[copy_from..marker]);
                    buf.push_str(&html[content_start..content_end]);
                    copy_from = content_end + 3;
                    k = copy_from;
                }
            }
            i = raw_end;
        }
    }

    match out {
        None => Cow::Borrowed(html),
        Some(mut buf) => {
            buf.push_str(&html[copy_from..]);
            Cow::Owned(buf)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_contents_stay_out_of_the_tree() {
        // HTML §4.12.3：模板里的标记进游离的内容片段，模板元素本身没有子节点（Chromium 的 DOM 同样）。
        let dom = DomTree::parse(
            "<body><template id=t><div class=s><b>1</b></div></template><p>x</p></body>",
        );
        let template = (0..dom.nodes.len())
            .find(|&i| dom.tag_name(i) == Some("template"))
            .unwrap();
        assert!(dom.node(template).children.is_empty());
        let div = (0..dom.nodes.len())
            .find(|&i| dom.tag_name(i) == Some("div"))
            .unwrap();
        let content = dom.node(div).parent.unwrap();
        assert!(matches!(dom.node(content).kind, NodeKind::Document));
        assert_eq!(dom.node(content).parent, None);
        assert_ne!(content, dom.document);
    }

    #[test]
    fn default_lang_fallback_respects_explicit_and_empty_lang_attrs() {
        let mut dom = DomTree::parse(
            "<body><p id=plain>漢字</p><p id=en lang='EN-US'>Hello</p><div lang=''><span id=empty>未知</span></div><p id=blank lang='   '>空白</p></body>",
        );
        let by_id = |dom: &DomTree, target: &str| -> NodeId {
            (0..dom.nodes.len())
                .find(|&i| dom.attr(i, "id") == Some(target))
                .unwrap()
        };
        let plain = by_id(&dom, "plain");
        let en = by_id(&dom, "en");
        let empty = by_id(&dom, "empty");
        let blank = by_id(&dom, "blank");

        // 未设置默认语种时，无 lang 属性返回 None。
        assert_eq!(dom.default_lang(), None);
        assert_eq!(dom.effective_lang(plain), None);
        assert_eq!(dom.effective_lang(en).as_deref(), Some("en-us"));
        assert_eq!(dom.effective_lang(empty), None);
        assert_eq!(dom.effective_lang(blank), None);

        // 设置默认语种（含首尾空白与大写）后，归一化为小写并作为无 lang 祖先链的回退。
        dom.set_default_lang(Some("  ja-JP  "));
        assert_eq!(dom.default_lang(), Some("ja-jp"));
        assert_eq!(dom.effective_lang(plain).as_deref(), Some("ja-jp"));
        // 显式 lang 属性覆盖默认语种。
        assert_eq!(dom.effective_lang(en).as_deref(), Some("en-us"));
        // 显式空 lang="" 或纯空白 lang="   " 表示语言未知，不回退到 default_lang。
        assert_eq!(dom.effective_lang(empty), None);
        assert_eq!(dom.effective_lang(blank), None);

        // 传入纯空白或 None 时清空默认语种。
        dom.set_default_lang(Some("   "));
        assert_eq!(dom.default_lang(), None);
        assert_eq!(dom.effective_lang(plain), None);

        dom.set_default_lang(Some("zh-Hans"));
        assert_eq!(dom.default_lang(), Some("zh-hans"));
        dom.set_default_lang(None);
        assert_eq!(dom.default_lang(), None);
    }

    #[test]
    fn host_matrix_css_normalizes_empty_and_preserves_rules() {
        let mut dom = DomTree::parse("<body><p>测试</p></body>");
        assert_eq!(dom.host_matrix_css(), None);

        dom.set_host_matrix_css(Some(""));
        assert_eq!(dom.host_matrix_css(), None);

        dom.set_host_matrix_css(Some("   \n\t  "));
        assert_eq!(dom.host_matrix_css(), None);

        let rules = "  :where(body) { line-grid: create kihon-hanmen; line-snap: baseline; }";
        dom.set_host_matrix_css(Some(rules));
        assert_eq!(dom.host_matrix_css(), Some(rules));

        dom.set_host_matrix_css(None);
        assert_eq!(dom.host_matrix_css(), None);
    }

    #[test]
    fn xml_lang_inherits_and_blocks_fallback_when_empty() {
        let mut dom = DomTree::parse(
            r#"<?xml version="1.0" encoding="utf-8"?>
            <html xmlns="http://www.w3.org/1999/xhtml" xml:lang="JA-JP">
              <body>
                <p id="inherited">日本語</p>
                <div xml:lang=""><span id="blocked">未知</span></div>
                <p id="both" lang="en" xml:lang="zh-Hant">優先</p>
                <svg xml:lang="fr"><g id="svg_child"/><image id="img_both" xlink:href="old.png" href="new.png"/><image id="img_xlink" xlink:href="legacy.png"/></svg>
              </body>
            </html>"#,
        );
        dom.set_default_lang(Some("de"));
        let by_id = |dom: &DomTree, target: &str| -> NodeId {
            (0..dom.nodes.len())
                .find(|&i| dom.attr(i, "id") == Some(target))
                .unwrap()
        };
        assert_eq!(
            dom.effective_lang(by_id(&dom, "inherited")).as_deref(),
            Some("ja-jp")
        );
        assert_eq!(dom.effective_lang(by_id(&dom, "blocked")), None);
        assert_eq!(
            dom.effective_lang(by_id(&dom, "both")).as_deref(),
            Some("zh-hant")
        );
        assert_eq!(
            dom.effective_lang(by_id(&dom, "svg_child")).as_deref(),
            Some("fr")
        );
        // SVG 2 无前缀 href 优先于 xlink:href；仅写 xlink:href 时也可按 href 读到。
        let img_both = by_id(&dom, "img_both");
        assert_eq!(dom.attr(img_both, "href"), Some("new.png"));
        assert_eq!(dom.attr(img_both, "xlink:href"), Some("old.png"));
        let img_xlink = by_id(&dom, "img_xlink");
        assert_eq!(dom.attr(img_xlink, "href"), Some("legacy.png"));
        assert_eq!(dom.attr(img_xlink, "xlink:href"), Some("legacy.png"));
    }

    #[test]
    fn prefixed_foreign_attrs_do_not_leak_to_unprefixed_names() {
        let dom = DomTree::parse(
            r#"<!doctype html><style>
                @namespace xlink "http://www.w3.org/1999/xlink";
                [type="simple"] { color: rgb(255, 0, 0); }
                [xlink|type="simple"] { background-color: rgb(0, 128, 0); }
            </style><svg><a id="lnk" xlink:type="simple" xlink:href="x.svg"></a></svg>"#,
        );
        let lnk = (0..dom.nodes.len())
            .find(|&i| dom.attr(i, "id") == Some("lnk"))
            .unwrap();
        assert_eq!(dom.attr(lnk, "xlink:type"), Some("simple"));
        assert_eq!(dom.attr(lnk, "type"), None);
        assert_eq!(dom.attr(lnk, "xlink:href"), Some("x.svg"));
        assert_eq!(dom.attr(lnk, "href"), Some("x.svg"));

        // 选择器 `[type="simple"]` 不得误命中仅声明 `xlink:type="simple"` 的外来元素，
        // 而显式声明命名空间的 `[xlink|type="simple"]` 应正确命中。
        let mut fonts = crate::fonts::FontRegistry::new();
        let engine =
            crate::style::load_document_styles(&dom, std::path::Path::new("."), None, &mut fonts)
                .unwrap();
        let styles = engine.compute_tree_with_viewport(&dom, 320.0, 240.0);
        let st = &styles[&lnk];
        assert_ne!(st.color, [255, 0, 0, 255]);
        assert_eq!(st.background_color, [0, 128, 0, 255]);
    }

    #[test]
    fn xhtml_self_closing_tags_expand_without_touching_svg_or_html5() {
        // 普通 HTML5 不做任何展开：`<a id="p12"/>` 按 HTML5 规则吞入后续文本。
        let html5 = "<!doctype html><html><body><p><a id=\"p12\"/>正文</p></body></html>";
        assert!(!is_xhtml_document(html5));
        let dom5 = DomTree::parse(html5);
        let a5 = (0..dom5.nodes.len())
            .find(|&i| dom5.attr(i, "id") == Some("p12"))
            .unwrap();
        assert!(!dom5.node(a5).children.is_empty());

        // XHTML 中 `<a id="p12"/>`、`<div class="pb"/>`、`<script src="a.js"/>` 展开，
        // 避免吞掉正文；`<br/>`、`<svg>` 内 `<image .../>`、注释与 script/style 原始内容不被误伤。
        let xhtml = concat!(
            "\u{FEFF}<?xml version=\"1.0\" encoding=\"utf-8\"?>",
            "<html xmlns=\"http://www.w3.org/1999/xhtml\">",
            "<head><script src=\"a.js\"/><style>/* <div/> */</style></head>",
            "<body>",
            "<!-- <span id=\"in_comment\"/> -->",
            "<p><a id=\"p12\"/>正文<br/><div class=\"pb\"/>后段</p>",
            "<svg viewBox=\"0 0 10 10\"><image width=\"10\" height=\"10\" xlink:href=\"cover.jpg\"/></svg>",
            "<svg width=\"1\" height=\"1\"/><span id=\"after_self_svg\"/>尾",
            "<script>var s = \"<a id='raw'/>\";</script>",
            "</body></html>"
        );
        assert!(is_xhtml_document(xhtml));
        let expanded = expand_xhtml_self_closing_tags(xhtml);
        assert!(expanded.contains("<script src=\"a.js\"></script>"));
        assert!(expanded.contains("<a id=\"p12\"></a>正文"));
        assert!(expanded.contains("<br/>"));
        assert!(expanded.contains("<div class=\"pb\"></div>后段"));
        assert!(expanded.contains("<image width=\"10\" height=\"10\" xlink:href=\"cover.jpg\"/>"));
        assert!(expanded.contains("<span id=\"after_self_svg\"></span>尾"));
        assert!(expanded.contains("/* <div/> */"));
        assert!(expanded.contains("<!-- <span id=\"in_comment\"/> -->"));
        assert!(expanded.contains("var s = \"<a id='raw'/>\";"));

        let dom = DomTree::parse(xhtml);
        let a = (0..dom.nodes.len())
            .find(|&i| dom.attr(i, "id") == Some("p12"))
            .unwrap();
        assert!(dom.node(a).children.is_empty());
        let after_svg = (0..dom.nodes.len())
            .find(|&i| dom.attr(i, "id") == Some("after_self_svg"))
            .unwrap();
        assert!(dom.node(after_svg).children.is_empty());

        // 无需展开的 XHTML 零拷贝借用原串。
        let clean_xhtml =
            "<!DOCTYPE html><html xmlns='http://www.w3.org/1999/xhtml'><body><p>ok<br/></p></body></html>";
        assert!(is_xhtml_document(clean_xhtml));
        assert!(matches!(
            expand_xhtml_self_closing_tags(clean_xhtml),
            Cow::Borrowed(_)
        ));
    }
}
