//! CSS Pseudo 4 §2.3 `::first-letter`。
//!
//! 首字母的组成按规范（前置标点、一个字素簇、后随标点；标点类别与可夹的空格见下面各判定函数）；
//! 规范没有规定的部分按 Chrome 158 的可观察行为（对照用例与实测）：
//! - 找首字母的容器：跳过浮动、绝对定位与列表标记，进入首个流内块级子盒；遇到不能有首行的块
//!   （弹性、网格、表格、按钮、替换元素）或自身另有 `::first-letter` 的块即放弃（只采用最内层
//!   容器的规则）。
//! - 找文本：从首个行内后代按先序遍历，遇到 `<br>`、原子行内盒即放弃；只有前置标点的文本节点
//!   把进度带到下一个文本节点，首字母片段从最先出现标点的那个文本节点开始。
//! - 拆分：选中文本按全新进度重算长度，拆成首字母片段与剩余片段；求不出字母而父盒是行内盒时
//!   整段文本都归首字母。开头的可折叠空白随首字母片段拆出。
//!
//! 排版树里的拆分方式：剩余文字保留原文本节点编号，
//! 首字母放进新建的 `::first-letter` 元素。排版结束后把两段的字素簇矩形并回源文本节点，
//! `fl-tree` 导出仍按原始文本逐簇对应。
use super::{ComputedStyle, Display, DomTree, FloatSide, NodeId, NodeKind, WhiteSpace};
use crate::dom::DomNode;
use crate::fragments::TextNodeClusters;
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

/// 在一个文本节点里求 `::first-letter` 的长度（UTF-8 字节），按 CSS Pseudo 4 §2.3：
/// 前置标点（其间可夹空格）、一个正字法音节簇（Akshara，见 [`crate::akshara::first_akshara_len`]）
/// 与后随标点（其间可夹空格）。`scan` 在文本节点之间传递：
/// 文本只含前置标点时整段计入并停在 [`Scan::Punctuation`]，由下一个文本节点接着找字母。
/// 返回 0 表示这里没有首字母。开头会被折叠掉的空白算进返回长度（随首字母片段拆出），但不当作字母。
pub(crate) fn first_letter_length(text: &str, preserve_breaks: bool, scan: &mut Scan) -> usize {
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
    while let Some(c) = char_at(pos) {
        let in_punctuation = *scan == Scan::Punctuation;
        if !(is_preceding_punctuation(c) || (in_punctuation && is_preceding_space(c))) {
            break;
        }
        pos += unit_len(pos);
        *scan = Scan::Punctuation;
    }
    if pos == text.len() && *scan == Scan::Punctuation {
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
    // 后随标点：空格只有在其后还有标点时才计入。
    let mut probe = end;
    while let Some(c) = char_at(probe) {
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
                if matches!(tag, Some("br" | "wbr")) {
                    return Step::Fail;
                }
                if style.display == Display::None || out_of_line(style) {
                    continue;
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

/// 一次首字母拆分：`source` 保留剩余文字，`letter` 是新建的首字母文本节点。
#[derive(Debug, Clone)]
pub(crate) struct Split {
    pub(crate) source: NodeId,
    pub(crate) letter: NodeId,
    /// 拆分前的完整文本。
    pub(crate) text: String,
    /// 首字母片段的字节长度。
    pub(crate) letter_len: usize,
}

/// 在排版树中为 `block` 拆出首字母；找不到合格文字时不改动树。
pub(crate) fn split(
    tree: &mut DomTree,
    styles: &mut BTreeMap<NodeId, ComputedStyle>,
    block: NodeId,
    letter_style: &ComputedStyle,
) -> Option<Split> {
    let (text_id, parent) = locate(
        &Layout {
            tree: &*tree,
            styles: &*styles,
        },
        block,
    )?;
    let NodeKind::Text(full) = &tree.node(text_id).kind else {
        return None;
    };
    let full = full.clone();
    let parent_style = styles.get(&parent)?;
    let preserve = preserves_breaks(parent_style.white_space);
    let mut state = Scan::Fresh;
    let mut len = first_letter_length(&full, preserve, &mut state);
    // 选中的文本重新求不出字母（只有标点）而父盒是行内盒时，Chrome 把整段文本当作首字母。
    if len == 0 && parent != block && parent_style.display == Display::Inline {
        len = full.len();
    }
    if len == 0 {
        return None;
    }
    let elem = tree.nodes.len();
    tree.nodes.push(DomNode {
        id: elem,
        parent: Some(parent),
        children: vec![elem + 1],
        kind: NodeKind::Element {
            tag: "::first-letter".into(),
            attrs: BTreeMap::new(),
        },
    });
    tree.nodes.push(DomNode {
        id: elem + 1,
        parent: Some(elem),
        children: Vec::new(),
        kind: NodeKind::Text(full[..len].to_owned()),
    });
    let siblings = &mut tree.nodes[parent].children;
    let at = siblings.iter().position(|&c| c == text_id)?;
    siblings.insert(at, elem);
    tree.nodes[text_id].kind = NodeKind::Text(full[len..].to_owned());
    styles.insert(elem, letter_style.clone());
    Some(Split {
        source: text_id,
        letter: elem + 1,
        text: full,
        letter_len: len,
    })
}

/// 把首字母片段与剩余片段的字素簇矩形并回源文本节点（只处理源 DOM 里的文本）。
pub(crate) fn merge_clusters(
    clusters: &mut BTreeMap<NodeId, TextNodeClusters>,
    splits: &[Split],
    source_len: usize,
) {
    for split in splits {
        let letter = clusters.remove(&split.letter);
        if split.source >= source_len {
            continue;
        }
        let rest = clusters.remove(&split.source);
        let slices = crate::text::segment_graphemes(&split.text);
        if slices.is_empty() {
            continue;
        }
        let mut rects = vec![Vec::new(); slices.len()];
        for (base, part) in [(0, letter), (split.letter_len, rest)] {
            let Some(part) = part else {
                continue;
            };
            for (slice, r) in part.slices.iter().zip(part.rects) {
                let at = base + slice.byte_start;
                let index = slices
                    .partition_point(|s| s.byte_start <= at)
                    .saturating_sub(1);
                rects[index].extend(r);
            }
        }
        clusters.insert(split.source, TextNodeClusters { slices, rects });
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
}
