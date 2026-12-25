//! CSS Pseudo 4 §2.2 `::first-letter`。
//!
//! 首字母的组成按规范（前置标点、一个排印字符单元、后随标点；标点类别与可夹的空格见下面各判定函数）；
//! 规范没有规定的部分按 Chrome 158 的可观察行为（对照用例与实测）：
//! - 找首字母的容器：跳过浮动、绝对定位与列表标记，进入首个流内块级子盒；遇到不能有首行的块
//!   （弹性、网格、表格、按钮、替换元素）或自身另有 `::first-letter` 的块即放弃（只采用最内层
//!   容器的规则）。
//! - 找文本：从首个行内后代按先序遍历，遇到 `<br>`、原子行内盒即放弃；只有前置标点的文本节点
//!   把进度带到下一个文本节点，首字母片段从最先出现标点的那个文本节点开始。
//! - 拆分：按同一行内格式化上下文的连续文字确定首字边界。首个排印单元
//!   在行内元素之间不可切断。对于分属不同元素的独立标点，按 §2.2.3 选择
//!   起始元素，与 Chrome 158 一致。开头可折叠的空白仍随首字母拆出。
//!
//! 排版树里的拆分方式：剩余文字保留原文本节点编号，
//! 首字母放进新建的 `::first-letter` 元素。排版结束后把两段的字素簇矩形并回源文本节点，
//! `fl-tree` 导出仍按原始文本逐簇对应。
use super::{ComputedStyle, Display, DomTree, FloatSide, NodeId, NodeKind, WhiteSpace};
use crate::dom::DomNode;
use crate::fragments::{Rect, TextNodeClusters};
use icu_properties::{maps, GeneralCategory as Gc};
use std::collections::BTreeMap;

/// 跨文本节点的首字母扫描进度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scan {
    /// 还没看到任何非空白字符。
    Fresh,
    /// 已收下前置标点，字母可能在后面的文本节点里。
    Punctuation,
    /// 已经越过前置标点（找到或确定找不到字母）。
    Settled,
}

fn category(c: char) -> Gc {
    maps::general_category().get(c)
}

/// 首字母之前允许的标点：P* 的全部七个类别。
fn is_preceding_punctuation(c: char) -> bool {
    matches!(
        category(c),
        Gc::ConnectorPunctuation
            | Gc::DashPunctuation
            | Gc::OpenPunctuation
            | Gc::ClosePunctuation
            | Gc::InitialPunctuation
            | Gc::FinalPunctuation
            | Gc::OtherPunctuation
    )
}

/// 前置标点之间的排版空格：Zs，U+3000 除外。
fn is_preceding_space(c: char) -> bool {
    category(c) == Gc::SpaceSeparator && c != '\u{3000}'
}

/// 首字母之后允许的标点：P* 去掉开标点 Ps 与连接号 Pd。
fn is_following_punctuation(c: char) -> bool {
    matches!(
        category(c),
        Gc::ConnectorPunctuation
            | Gc::ClosePunctuation
            | Gc::InitialPunctuation
            | Gc::FinalPunctuation
            | Gc::OtherPunctuation
    )
}

/// 首字母之后的排版空格：Zs，去掉 U+3000 与各文字的词分隔符。
fn is_following_space(c: char) -> bool {
    category(c) == Gc::SpaceSeparator
        && !matches!(
            c,
            '\u{3000}'
                | ' '
                | '\u{A0}'
                | '\u{1361}'
                | '\u{10100}'
                | '\u{10101}'
                | '\u{1039F}'
                | '\u{1091F}'
        )
}

fn is_newline(c: char) -> bool {
    matches!(c, '\n' | '\r')
}

/// WTF `IsSpaceOrNewline`：ASCII 段取 HTML 空白（含 VT），其余取双向类别 WS。
fn is_space_or_newline(c: char) -> bool {
    if c.is_ascii() {
        matches!(c, ' ' | '\t'..='\r')
    } else {
        unicode_bidi::bidi_class(c) == unicode_bidi::BidiClass::WS
    }
}

/// 计算首字母时视为（可折叠）空白的字符：NBSP 一律算；保留换行时换行符不算，其余按
/// [`is_space_or_newline`]。
fn is_space_for_first_letter(c: char, preserve_breaks: bool) -> bool {
    if c == '\u{A0}' {
        return true;
    }
    if preserve_breaks && is_newline(c) {
        return false;
    }
    is_space_or_newline(c)
}

/// 在一个文本节点里求 `::first-letter` 的长度（UTF-8 字节），按 CSS Pseudo 4 §2.2.1：
/// 前置标点（其间可夹空格）、一个正字法音节簇（Akshara，见 [`crate::akshara::first_akshara_len`]）
/// 与后随标点（其间可夹空格）。`scan` 在文本节点之间传递：
/// 文本只含前置标点时整段计入并停在 [`Scan::Punctuation`]，由下一个文本节点接着找字母。
/// 返回 0 表示这里没有首字母。开头会被折叠掉的空白算进返回长度（随首字母片段拆出），但不当作字母。
fn first_letter_length(text: &str, preserve_breaks: bool, scan: &mut Scan) -> usize {
    // 定位阶段只关心起点和是否遇到字母。语言定制不改变这两项。
    range_len(
        text,
        scan,
        Rules {
            preserve_breaks,
            dutch: false,
        },
        text.len(),
    )
}

#[derive(Clone, Copy)]
struct Rules {
    preserve_breaks: bool,
    dutch: bool,
}

/// 依据起始元素确定哪些单元参加首字。只限制单元的起点，必须完整
/// 读取最后一个单元及其后文，不能把 DOM 边界当成字素或音节边界。
fn range_len(text: &str, scan: &mut Scan, rules: Rules, scope: usize) -> usize {
    let Rules {
        preserve_breaks,
        dutch,
    } = rules;
    if text.is_empty() {
        return 0;
    }
    let char_at = |i: usize| text[i..].chars().next();
    let unit_len = |i: usize| crate::akshara::first_akshara_len(&text[i..]).max(1);
    let mut pos = 0;
    if *scan == Scan::Fresh {
        pos = text
            .char_indices()
            .find(|&(_, c)| !is_space_for_first_letter(c, preserve_breaks))
            .map_or(text.len(), |(i, _)| i);
        if pos == text.len() {
            return 0;
        }
    }
    // 前置标点；见过标点之后，标点之间的空格也一并计入。
    while let Some(c) = char_at(pos).filter(|_| pos < scope) {
        let in_punctuation = *scan == Scan::Punctuation;
        if !(is_preceding_punctuation(c) || (in_punctuation && is_preceding_space(c))) {
            break;
        }
        pos += unit_len(pos);
        *scan = Scan::Punctuation;
    }
    if pos >= scope && *scan == Scan::Punctuation {
        return pos;
    }
    *scan = Scan::Settled;
    // 字母本身：标点之后紧跟空白或换行就没有首字母。
    let Some(letter) = char_at(pos) else {
        return 0;
    };
    if is_newline(letter) || is_space_for_first_letter(letter, preserve_breaks) {
        return 0;
    }
    let mut end = pos + unit_len(pos);
    // CSS Pseudo 4 §2.2.1 明确举例：包含块为荷兰语时，词首 ij 算一个字母。
    if dutch && matches!(letter, 'i' | 'I') && end < text.len() {
        let next = end + unit_len(end);
        if crate::case_map::is_ij_pair(&text[pos..end], &text[end..next]) {
            end = next;
        }
    }
    // 后随标点：空格只有在其后还有标点时才计入。
    let mut probe = end;
    while let Some(c) = char_at(probe).filter(|_| probe < scope) {
        let is_punct = is_following_punctuation(c);
        if !is_punct && !is_following_space(c) {
            break;
        }
        probe += unit_len(probe);
        if is_punct {
            end = probe;
        }
    }
    end
}

/// Blink `ShouldPreserveBreaks`：`white-space-collapse` 为 preserve / preserve-breaks / break-spaces。
pub(crate) fn preserves_breaks(ws: WhiteSpace) -> bool {
    !matches!(ws, WhiteSpace::Normal | WhiteSpace::Nowrap)
}

/// Blink `LayoutObject::CanHaveFirstLineOrLetter`：块流容器（含行内块、表格单元格与标题），
/// 不含弹性、网格、表格、替换元素与表单控件。
pub(crate) fn can_have_first_line_or_letter(style: &ComputedStyle, tag: Option<&str>) -> bool {
    let block_flow = matches!(
        style.display,
        Display::Block | Display::ListItem | Display::InlineBlock
    ) || (style.float != FloatSide::None
        && !matches!(
            style.display,
            Display::None | Display::Contents | Display::Flex | Display::InlineFlex
        ));
    block_flow
        && !style.grid.active
        && matches!(
            style.table.role,
            crate::style::TableRole::Other
                | crate::style::TableRole::Cell
                | crate::style::TableRole::Caption
        )
        && !crate::images::is_replaced(tag)
        && !matches!(
            tag,
            Some("input" | "textarea" | "select" | "button" | "br" | "img" | "iframe" | "video")
        )
}

/// 定位用到的节点内容。
pub(crate) enum Item<'a> {
    Text(&'a str),
    Elem {
        style: &'a ComputedStyle,
        tag: Option<&'a str>,
        /// 该元素自身也有 `::first-letter` 样式。
        first_letter: bool,
    },
    Skip,
}

/// 样式阶段（生成内容尚是宿主样式里的文字）与排版树阶段共用同一套定位算法。
pub(crate) trait Tree {
    type N: Copy;
    fn kids(&self, n: Self::N) -> Vec<Self::N>;
    fn item(&self, n: Self::N) -> Item<'_>;
    fn style(&self, n: Self::N) -> Option<&ComputedStyle>;
}

fn out_of_line(style: &ComputedStyle) -> bool {
    style.float != FloatSide::None || style.position.out_of_flow()
}

/// 展开 `display: contents`：它不生成盒，子节点直接参与父级流。
fn flat<T: Tree>(t: &T, n: T::N) -> Vec<T::N> {
    let mut out = Vec::new();
    for c in t.kids(n) {
        match t.item(c) {
            Item::Elem { style, .. } if style.display == Display::Contents => {
                out.extend(flat(t, c))
            }
            _ => out.push(c),
        }
    }
    out
}

fn collapsible_blank<T: Tree>(t: &T, parent: T::N, text: &str) -> bool {
    let preserve = t.style(parent).is_some_and(|s| {
        !matches!(
            s.white_space,
            WhiteSpace::Normal | WhiteSpace::Nowrap | WhiteSpace::PreLine
        )
    });
    !preserve
        && text
            .chars()
            .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0C'))
}

enum Step<N> {
    Continue,
    Found(N, N),
    Fail,
}

fn visit<T: Tree>(
    t: &T,
    parent: T::N,
    nodes: &[T::N],
    state: &mut Scan,
    punctuation: &mut Option<(T::N, T::N)>,
) -> Step<T::N> {
    for &n in nodes {
        match t.item(n) {
            Item::Skip => {}
            Item::Text(text) => {
                let preserve = t
                    .style(parent)
                    .is_some_and(|s| preserves_breaks(s.white_space));
                let found = first_letter_length(text, preserve, state) > 0;
                match (*state, found) {
                    // 只有前置标点：记下最先出现标点的文本节点，首字母片段从那里开始。
                    (Scan::Punctuation, true) => {
                        punctuation.get_or_insert((n, parent));
                    }
                    (_, true) => {
                        let (node, owner) = punctuation.unwrap_or((n, parent));
                        return Step::Found(node, owner);
                    }
                    (Scan::Settled, false) => return Step::Fail,
                    _ => {}
                }
            }
            Item::Elem { style, tag, .. } => {
                if style.display == Display::None || out_of_line(style) {
                    continue;
                }
                if matches!(tag, Some("br" | "wbr")) {
                    return Step::Fail;
                }
                let inline_box = matches!(
                    style.display,
                    Display::Inline | Display::Contents | Display::Ruby | Display::RubyText
                ) && !crate::images::is_replaced(tag)
                    && !matches!(tag, Some("input" | "textarea" | "select" | "button"));
                if !inline_box {
                    // 原子行内盒（行内块、替换元素、控件）或行内里的块：没有可取的首字母。
                    return Step::Fail;
                }
                match visit(t, n, &flat(t, n), state, punctuation) {
                    Step::Continue => {}
                    found => return found,
                }
            }
        }
    }
    Step::Continue
}

/// 返回（首字母所在文本节点，它的父节点）。
pub(crate) fn locate<T: Tree>(t: &T, block: T::N) -> Option<(T::N, T::N)> {
    let mut parent = block;
    // FirstInFlowInlineDescendantForFirstLetter
    let (stay, start) = 'outer: loop {
        let kids = flat(t, parent);
        let mut next = None;
        for (i, &c) in kids.iter().enumerate() {
            match t.item(c) {
                Item::Skip => {}
                Item::Text(text) => {
                    // 块之间只含可折叠空白的文本不生成排版对象。
                    if !collapsible_blank(t, parent, text) {
                        break 'outer (parent, kids[i..].to_vec());
                    }
                }
                Item::Elem {
                    style,
                    tag,
                    first_letter,
                } => {
                    if style.display == Display::None || out_of_line(style) {
                        continue;
                    }
                    let inline_level = matches!(
                        style.display,
                        Display::Inline
                            | Display::InlineBlock
                            | Display::InlineFlex
                            | Display::Ruby
                            | Display::RubyText
                    );
                    if inline_level {
                        break 'outer (parent, kids[i..].to_vec());
                    }
                    if !can_have_first_line_or_letter(style, tag) || first_letter {
                        return None;
                    }
                    next = Some(c);
                    break;
                }
            }
        }
        parent = next?;
    };
    let mut state = Scan::Fresh;
    let mut punctuation = None;
    match visit(t, stay, &start, &mut state, &mut punctuation) {
        Step::Found(text, parent) => Some((text, parent)),
        _ => None,
    }
}

/// 排版树（`expand` 之后，生成内容已是真实节点）。
struct Layout<'a> {
    tree: &'a DomTree,
    styles: &'a BTreeMap<NodeId, ComputedStyle>,
}

impl Tree for Layout<'_> {
    type N = NodeId;
    fn kids(&self, n: NodeId) -> Vec<NodeId> {
        self.tree.node(n).children.clone()
    }
    fn item(&self, n: NodeId) -> Item<'_> {
        match &self.tree.node(n).kind {
            NodeKind::Text(text) => Item::Text(text),
            NodeKind::Element { .. } => match self.styles.get(&n) {
                Some(style) => Item::Elem {
                    style,
                    tag: self.tree.tag_name(n),
                    first_letter: style.first_letter_style().is_some(),
                },
                None => Item::Skip,
            },
            _ => Item::Skip,
        }
    }
    fn style(&self, n: NodeId) -> Option<&ComputedStyle> {
        self.styles.get(&n)
    }
}

/// 样式阶段的视图：块自身尚未写入 `out`，`::before` / `::after` 还只是宿主样式里的文字。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Virtual {
    Dom(NodeId),
    /// 宿主的生成内容盒（`true` 为 `::before`）。
    Gen(NodeId, bool),
    GenText(NodeId, bool),
}

pub(crate) struct Cascade<'a> {
    pub(crate) dom: &'a DomTree,
    pub(crate) out: &'a BTreeMap<NodeId, ComputedStyle>,
    pub(crate) block: NodeId,
    pub(crate) block_style: &'a ComputedStyle,
}

impl Cascade<'_> {
    fn host(&self, id: NodeId) -> Option<&ComputedStyle> {
        if id == self.block {
            Some(self.block_style)
        } else {
            self.out.get(&id)
        }
    }
    fn generated(
        &self,
        host: NodeId,
        before: bool,
    ) -> Option<&(super::Pseudo, super::generated::Text, ComputedStyle)> {
        let kind = if before {
            super::Pseudo::Before
        } else {
            super::Pseudo::After
        };
        self.host(host)?
            .generated
            .iter()
            .find(|(k, _, s)| *k == kind && s.display != Display::None)
    }
}

impl Tree for Cascade<'_> {
    type N = Virtual;
    fn kids(&self, n: Virtual) -> Vec<Virtual> {
        match n {
            Virtual::Dom(id) => {
                let mut kids = Vec::new();
                if self.generated(id, true).is_some() {
                    kids.push(Virtual::Gen(id, true));
                }
                kids.extend(self.dom.node(id).children.iter().map(|&c| Virtual::Dom(c)));
                if self.generated(id, false).is_some() {
                    kids.push(Virtual::Gen(id, false));
                }
                kids
            }
            Virtual::Gen(host, before) => vec![Virtual::GenText(host, before)],
            Virtual::GenText(..) => Vec::new(),
        }
    }
    fn item(&self, n: Virtual) -> Item<'_> {
        match n {
            Virtual::Dom(id) => match &self.dom.node(id).kind {
                NodeKind::Text(text) => Item::Text(text),
                NodeKind::Element { .. } => match self.host(id) {
                    Some(style) => Item::Elem {
                        style,
                        tag: self.dom.tag_name(id),
                        first_letter: id != self.block && style.first_letter_style().is_some(),
                    },
                    None => Item::Skip,
                },
                _ => Item::Skip,
            },
            Virtual::Gen(host, before) => match self.generated(host, before) {
                Some((_, _, style)) => Item::Elem {
                    style,
                    tag: None,
                    first_letter: false,
                },
                None => Item::Skip,
            },
            Virtual::GenText(host, before) => match self.generated(host, before) {
                Some((_, text, _)) => Item::Text(text.value()),
                None => Item::Skip,
            },
        }
    }
    fn style(&self, n: Virtual) -> Option<&ComputedStyle> {
        match n {
            Virtual::Dom(id) => self.host(id),
            Virtual::Gen(host, before) => self.generated(host, before).map(|g| &g.2),
            Virtual::GenText(..) => None,
        }
    }
}

/// 按同一个行内格式化上下文的文档顺序取后续文字。不能按标签截断字素或
/// 音节，也不能把另一行、原子行内盒或另一条注音轨的文字借来组成首字。
enum Next<'a> {
    Skip,
    Text(&'a str),
    Descend,
    Stop,
}

impl Layout<'_> {
    fn next(&self, id: NodeId) -> Next<'_> {
        match self.item(id) {
            Item::Skip => Next::Skip,
            Item::Text(text) => Next::Text(text),
            Item::Elem { style, .. } if style.display == Display::None || out_of_line(style) => {
                Next::Skip
            }
            Item::Elem {
                tag: Some("br" | "wbr" | "input" | "textarea" | "select" | "button"),
                ..
            } => Next::Stop,
            Item::Elem { style, tag, .. }
                if matches!(style.display, Display::Inline | Display::Contents)
                    && !crate::images::is_replaced(tag) =>
            {
                Next::Descend
            }
            Item::Elem { .. } => Next::Stop,
        }
    }

    // 从已找到的文本开始，先访问同级后缀，再回到各祖先后的兄弟。
    fn following(&self, mut id: NodeId, block: NodeId) -> Vec<&[NodeId]> {
        let mut levels = Vec::new();
        while id != block {
            let Some(parent) = self.tree.node(id).parent else {
                break;
            };
            let children = &self.tree.node(parent).children;
            let Some(pos) = children.iter().position(|&n| n == id) else {
                break;
            };
            if pos + 1 < children.len() {
                levels.push(&children[pos + 1..]);
            }
            if !matches!(self.next(parent), Next::Descend) {
                break;
            }
            id = parent;
        }
        levels.reverse();
        levels
    }

    fn contiguous(&self, id: NodeId, block: NodeId) -> impl Iterator<Item = (NodeId, &str)> {
        let mut levels = self.following(id, block);
        std::iter::from_fn(move || loop {
            let nodes = levels.pop()?;
            let Some((&node, rest)) = nodes.split_first() else {
                continue;
            };
            if !rest.is_empty() {
                levels.push(rest);
            }
            match self.next(node) {
                Next::Skip => (),
                Next::Stop => return None,
                Next::Descend => levels.push(&self.tree.node(node).children),
                Next::Text("") => (),
                Next::Text(text) => return Some((node, text)),
            }
        })
        .fuse()
    }

    fn parts(&self, id: NodeId, block: NodeId, preserve: bool) -> Vec<(NodeId, usize)> {
        let Item::Text(first) = self.item(id) else {
            return Vec::new();
        };
        // 通常首字与足够的后文都在首节点，无须遍历同级节点或复制整段。
        let dutch = crate::case_map::is_dutch(self.tree.effective_lang(block).as_deref());
        let rules = Rules {
            preserve_breaks: preserve,
            dutch,
        };
        if let Some(len) = settled_prefix(first, rules, first.len()) {
            return vec![(id, len)];
        }
        let parent = self.tree.node(id).parent;
        let following = self
            .contiguous(id, block)
            .map(|(node, text)| (node, text, self.tree.node(node).parent == parent));
        split_prefix(id, first, following, rules)
    }
}

/// 决定是否跨簇合并时，缅甸文和泰米尔文还要检查下一字素之后的首字符。
/// 还在收取后随标点之间的空格时，也不能过早确定终点。
fn settled_prefix(text: &str, rules: Rules, scope: usize) -> Option<usize> {
    let mut scan = Scan::Fresh;
    let end = range_len(text, &mut scan, rules, scope);
    if (scan != Scan::Settled && scope == text.len()) || end == 0 {
        return None;
    }
    let mut rest = &text[end..];
    while is_following_space(rest.chars().next()?) {
        rest = &rest[crate::akshara::first_akshara_len(rest)..];
    }
    (crate::grapheme::first_grapheme_len(rest) < rest.len()).then_some(end)
}

/// 只收集可能影响首字的前缀。加倍读取并重新检查，既不限制节点数或音节长度，
/// 也不因每个标点或组合符被单独包裹而反复扫描同一长串。
fn split_prefix<'a>(
    id: NodeId,
    first: &str,
    following: impl Iterator<Item = (NodeId, &'a str, bool)>,
    rules: Rules,
) -> Vec<(NodeId, usize)> {
    let mut parts = vec![(id, first.len())];
    let mut text = std::borrow::Cow::Borrowed(first);
    let mut target = first.len().saturating_mul(2).max(16);
    let mut end = None;
    let mut boundary = None;
    'outer: for (node, mut piece, same_parent) in following {
        if !same_parent {
            boundary.get_or_insert(text.len());
        }
        parts.push((node, piece.len()));
        while !piece.is_empty() {
            let mut n = (target - text.len()).min(piece.len());
            while !piece.is_char_boundary(n) {
                n += 1;
            }
            text.to_mut().push_str(&piece[..n]);
            piece = &piece[n..];
            if text.len() >= target {
                end = settled_prefix(&text, rules, boundary.unwrap_or(text.len()));
                if end.is_some() {
                    break 'outer;
                }
                target = text.len().saturating_mul(2);
            }
        }
    }
    let mut left = end.unwrap_or_else(|| {
        range_len(
            &text,
            &mut Scan::Fresh,
            rules,
            boundary.unwrap_or(text.len()),
        )
    });
    parts.retain_mut(|(_, n)| {
        *n = left.min(*n);
        left -= *n;
        *n != 0
    });
    parts
}

/// 把首字盒和正文中的几何还原到各自的 DOM 文本。字节位置先在整个首字
/// 中取值，再转为节点内的字素坐标。生成内容也要占用它实际参与整形的字节。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Split {
    letter: NodeId,
    sources: Vec<Source>,
    vertical: bool,
    rtl: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Source {
    id: NodeId,
    text: String,
    start: usize,
    len: usize,
}

impl Source {
    fn take(tree: &mut DomTree, id: NodeId, len: usize, combined: &mut String) -> Self {
        let NodeKind::Text(content) = &mut tree.nodes[id].kind else {
            unreachable!("首字段只能取自文本")
        };
        let text = std::mem::take(content);
        let start = combined.len();
        combined.push_str(&text[..len]);
        *content = text[len..].to_owned();
        Self {
            id,
            text,
            start,
            len,
        }
    }
}

impl Split {
    // 一个字素横跨多个文本节点时，前进量属于首段。后续节点仍保留原文字素
    // 与落在同一行末端的插入位置，宿主不能因缺少矩形而跳过它的 UTF-16 范围。
    fn trailing_edge(&self, mut rect: Rect) -> Rect {
        if self.vertical {
            if !self.rtl {
                rect.y += rect.height;
            }
            rect.height = 0.;
        } else {
            if !self.rtl {
                rect.x += rect.width;
            }
            rect.width = 0.;
        }
        rect
    }

    fn restore_source(
        &self,
        source: &Source,
        letter: Option<&TextNodeClusters>,
        rest: Option<TextNodeClusters>,
    ) -> TextNodeClusters {
        let slices = crate::text::segment_graphemes(&source.text);
        let mut rects = vec![Vec::new(); slices.len()];
        let index = |at: usize| {
            slices
                .partition_point(|s| s.byte_start <= at)
                .saturating_sub(1)
        };
        if let Some(first) = letter {
            let begin = first
                .slices
                .partition_point(|s| s.byte_start < source.start);
            let end = first
                .slices
                .partition_point(|s| s.byte_start < source.start + source.len);
            if begin > 0
                && first
                    .slices
                    .get(begin)
                    .is_none_or(|s| s.byte_start != source.start)
            {
                rects[0].extend(
                    first.rects[begin - 1]
                        .iter()
                        .map(|&r| self.trailing_edge(r)),
                );
            }
            for i in begin..end {
                let at = first.slices[i].byte_start - source.start;
                rects[index(at)].extend_from_slice(&first.rects[i]);
            }
        }
        if let Some(rest) = rest {
            for (slice, r) in rest.slices.iter().zip(rest.rects) {
                rects[index(source.len + slice.byte_start)].extend(r);
            }
        }
        TextNodeClusters { slices, rects }
    }
}

/// 跨节点的首字只生成一个文本片段。分段生成会分别吸附到布局网格，
/// 使泰语前置元音和后面的辅音即使选中了相同字形，也额外偏移一段距离。
pub(crate) fn split(
    tree: &mut DomTree,
    styles: &mut BTreeMap<NodeId, ComputedStyle>,
    block: NodeId,
    letter_style: &ComputedStyle,
) -> Option<Split> {
    let layout = Layout { tree, styles };
    let (start, owner) = locate(&layout, block)?;
    let preserve = preserves_breaks(styles.get(&owner)?.white_space);
    let parts = layout.parts(start, block, preserve);
    let &(first, _) = parts.first()?;
    // display:contents 的排版父盒和实际 DOM 父节点可以不同。
    let parent = tree.node(first).parent?;
    let at = tree
        .node(parent)
        .children
        .iter()
        .position(|&c| c == first)?;
    let mut combined = String::new();
    let sources = parts
        .into_iter()
        .map(|(id, len)| Source::take(tree, id, len, &mut combined))
        .collect();
    let elem = tree.nodes.len();
    let letter = elem + 1;
    tree.nodes.push(DomNode {
        id: elem,
        parent: Some(parent),
        children: vec![letter],
        kind: NodeKind::Element {
            tag: "::first-letter".into(),
            attrs: BTreeMap::new(),
        },
    });
    tree.nodes.push(DomNode {
        id: letter,
        parent: Some(elem),
        children: Vec::new(),
        kind: NodeKind::Text(combined),
    });
    tree.nodes[parent].children.insert(at, elem);
    styles.insert(elem, letter_style.clone());
    Some(Split {
        letter,
        sources,
        vertical: letter_style.writing_mode.is_vertical(),
        rtl: letter_style.direction == super::Direction::Rtl,
    })
}

pub(crate) fn merge_clusters(
    clusters: &mut BTreeMap<NodeId, TextNodeClusters>,
    splits: &[Split],
    source_len: usize,
) {
    for split in splits {
        let letter = clusters.remove(&split.letter);
        for source in &split.sources {
            if source.id < source_len {
                let rest = clusters.remove(&source.id);
                let geometry = split.restore_source(source, letter.as_ref(), rest);
                clusters.insert(source.id, geometry);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn len(text: &str) -> usize {
        first_letter_length(text, false, &mut Scan::Fresh)
    }

    #[test]
    fn leading_spaces_and_punctuation_join_the_letter() {
        assert_eq!(len("  Hello"), 3);
        assert_eq!(len("\u{201C}Hi"), "\u{201C}H".len());
        // 开引号 + 空格 + 字母 + 句点与闭引号。
        assert_eq!(len("( A.) b"), "( A.)".len());
        // 首字母之后的普通空格是词分隔符，不再继续收标点。
        assert_eq!(len("A ."), 1);
        // 后随标点不收开标点 Ps 与连接号 Pd。
        assert_eq!(len("A(b"), 1);
        assert_eq!(len("A-b"), 1);
        assert_eq!(len("   "), 0);
    }

    #[test]
    fn grapheme_cluster_is_one_letter() {
        // e + 组合尖音符是一个字素簇。
        assert_eq!(len("e\u{301}tude"), "e\u{301}".len());
        // 汉字与随后的句号。
        assert_eq!(len("永。字"), "永。".len());
    }

    #[test]
    fn punctuation_only_text_carries_state() {
        let mut state = Scan::Fresh;
        assert_eq!(first_letter_length("\u{300C}", false, &mut state), 3);
        assert_eq!(state, Scan::Punctuation);
        assert_eq!(first_letter_length("字", false, &mut state), 3);
        assert_eq!(state, Scan::Settled);
    }

    #[test]
    fn preserved_newline_blocks_the_letter() {
        assert_eq!(first_letter_length("\nA", true, &mut Scan::Fresh), 0);
        assert_eq!(first_letter_length("\nA", false, &mut Scan::Fresh), 2);
    }

    #[test]
    fn orthographic_akshara_is_one_first_letter() {
        // 天城文复合 Akshara：`क्षत्रिय` 首字取完整 `क्ष`。
        assert_eq!(len("क्षत्रिय"), "क्ष".len());
        // 带前置引号的婆罗米系首字下沉。
        assert_eq!(len("\u{201C}क्षत्रिय"), "\u{201C}क्ष".len());
        // 孟加拉文复合连写与 Khanda Ta 闭音节。
        assert_eq!(len("ক্ষ্মীবাংলা"), "ক্ষ্মী".len());
        assert_eq!(len("উৎসব"), "উৎ".len());
        // 泰米尔文合字 `க்ஷ` 与 `ஸ்ரீ` 保持完整。
        assert_eq!(len("க்ஷத்திரியன்"), "க்ஷ".len());
        assert_eq!(len("ஸ்ரீராம்"), "ஸ்ரீ".len());
        // 高棉文叠辅音簇 `ស្ត្រី` 保持完整。
        assert_eq!(len("ស្ត្រី ក្រុម"), "ស្ត្រី".len());
        // 缅甸文闭音节 `လိပ်` 与 Kinzi 叠字 `င်္ဂ` 不被拆开。
        assert_eq!(len("လိပ်ပြာ"), "လိပ်".len());
        assert_eq!(len("င်္ဂလိပ်"), "င်္ဂ".len());
        // 泰文前置元音 `เมือง` 不把 `เ` 单独劈下。
        assert_eq!(len("เมืองไทย"), "เมื".len());
        // 藏文音节 `བོད་` 保持完整首音节。
        assert_eq!(len("བོད་སྐད་"), "བོད་".len());
    }

    #[test]
    fn markup_split_at_every_scalar_does_not_change_the_unit() {
        for text in [
            "क्षत्रिय",
            "ক্ষ্মীবাংলা",
            "উৎসব",
            "ஸ்ரீராம்",
            "ස්\u{200d}රීලංකා",
            "ស្ត្រី ក្រុម",
            "လိပ်ပြာ",
            "င်္ဂလိပ်",
            "เมืองไทย",
            "ເມືອງ",
            "བོད་སྐད་",
            "e\u{301}t",
            "ب\u{650}ت",
            "🇪🇸ES",
            "👩\u{200d}🔬AB",
            "“\u{2009}ij.\u{2009}” ok",
        ] {
            let rules = Rules {
                preserve_breaks: false,
                dutch: true,
            };
            let expected = range_len(text, &mut Scan::Fresh, rules, text.len());
            for first in text.char_indices().map(|(i, c)| i + c.len_utf8()) {
                let pieces = text[first..].char_indices().enumerate().map(|(k, (i, c))| {
                    let slice = &text[first + i..first + i + c.len_utf8()];
                    (k + 1, slice, true)
                });
                let parts = split_prefix(0, &text[..first], pieces, rules);
                assert_eq!(
                    parts.iter().map(|p| p.1).sum::<usize>(),
                    expected,
                    "{text} {first}"
                );
            }
        }
    }

    #[test]
    fn lookahead_handles_unbounded_marks_without_reading_the_paragraph_tail() {
        let rules = Rules {
            preserve_breaks: false,
            dutch: false,
        };
        let pieces = (1..=4096).map(|k| (k, "\u{301}", false));
        let mut visited = 0;
        let result = split_prefix(
            0,
            "e",
            pieces
                .chain((4097..10000).map(|k| (k, "abcdefghijklmnopqrstuvwxyz", false)))
                .inspect(|_| visited += 1),
            rules,
        );
        assert_eq!(result.len(), 4097);
        assert_eq!(result[0], (0, 1));
        assert_eq!(result[4096], (4096, 2));
        assert!(
            visited < 5000,
            "已经读完首字后的长正文，访问了 {visited} 个节点"
        );
    }
}
