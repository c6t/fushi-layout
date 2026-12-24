//! 原生分页的对外类型与 `@page` 页盒解析（CSS Paged Media 3）。
//!
//! **新增 API，需 Maintainer 评审**：本模块的公开类型与 [`crate::render_html_paged`] 都以加法方式
//! 新增，不改动 [`crate::RenderOptions`] 等已有类型的字段（见 docs/pagination.md「页盒（分页上下文）」）。
//!
//! 坐标约定：所有页排成一条胶片带。第 0 页的页盒左上角在原点；第 i 页的页盒在页面推进方向上
//! 偏移 i ×（页盒宽 + 页间距）。横排 LTR 与 `vertical-lr` 向右推进，横排 RTL 与 `vertical-rl`
//! 向左推进（x 为负）。页面区域是页盒减去页边距。布局树、显示列表都用这套坐标，
//! 所以第 i 页的内容与「页面区域等大的分栏容器」第 i 栏的内容相差同一个平移。

use crate::css_math::{eval_length_px, LengthContext};
use crate::dom::{DomTree, NodeId};
use crate::fragments::Rect;
use crate::layout::LayoutOutput;
use crate::page_margins::MarginSlot;
use crate::style::{ComputedStyle, Direction, Display};
use std::collections::BTreeMap;

/// 原生分页的调用选项。
///
/// 以后可能加字段，所以标了 `#[non_exhaustive]`：crate 外用 [`PageOptions::new`]（或 `Default`）
/// 再链式调用 `with_*` 构造，不能写结构体字面量。
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct PageOptions {
    /// 相邻两页页盒之间的间距（CSS px）。缺省 0：页盒首尾相接。
    pub page_gap: f64,
    /// 覆盖 `@page` 的页边距 `[上, 右, 下, 左]`（CSS px）。`None` 时取 `@page` 的 `margin`，
    /// 文档没有声明时为 0（阅读器通常由宿主样式提供版心边距）。
    pub margin: Option<[f64; 4]>,
}

impl PageOptions {
    /// 缺省选项：页间距 0，页边距取 `@page`。
    pub fn new() -> Self {
        Self::default()
    }

    /// 设定相邻两页页盒之间的间距（CSS px）。
    #[must_use]
    pub fn with_page_gap(mut self, page_gap: f64) -> Self {
        self.page_gap = page_gap;
        self
    }

    /// 设定覆盖 `@page` 的页边距 `[上, 右, 下, 左]`（CSS px）；`None` 取 `@page` 的 `margin`。
    #[must_use]
    pub fn with_margin(mut self, margin: Option<[f64; 4]>) -> Self {
        self.margin = margin;
        self
    }
}

/// 页在跨页展开里的一侧（css-page-3 §3.3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageSide {
    Left,
    Right,
}

/// 分页结果里的一页。以后可能加字段（`#[non_exhaustive]`），crate 外只读。
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Page {
    /// 页序号，从 0 起。
    pub index: usize,
    /// 左页或右页。照 Blink `PageRuleCollector::IsLeftPage` 只看根元素的 `direction`：
    /// ltr 时首页是右页，rtl 时首页是左页（与书写模式无关）。
    pub side: PageSide,
    /// 页盒（含页边距）。
    pub page_box: Rect,
    /// 页面区域（页盒减去页边距），即碎片容器。
    pub page_area: Rect,
    /// 页名（css-page-3 §4：页内第一个内容的起始页名，`page: auto` 时为 `None`）。
    pub name: Option<String>,
}

/// 原生分页的输出：与 [`crate::render_html`] 相同的显示列表与布局树，外加各页信息。
/// 以后可能加字段（`#[non_exhaustive]`），crate 外只读。
#[non_exhaustive]
pub struct PagedOutput {
    pub output: LayoutOutput,
    pub pages: Vec<Page>,
}

/// 页面选择器匹配所需的页面上下文（Blink `PageRuleCollector` 的输入）。Blink 不认 `:blank`。
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct PageKey {
    /// 页名；`None` 为无名页，只匹配不带页名的选择器。
    pub name: Option<String>,
    /// 第 0 页（`:first`）。与 Blink 相同，按页序号判断。
    pub first: bool,
    /// 左页（`:left`），否则为右页（`:right`）。
    pub left: bool,
}

/// 一个页边距盒：位置、层叠后的样式与生成内容（排版时按页码求值）。
#[derive(Debug, Clone)]
pub(crate) struct MarginBoxSpec {
    pub slot: MarginSlot,
    pub style: ComputedStyle,
    pub content: crate::style::generated::PageContent,
    /// `vertical-align`（top / middle / bottom）给出的内容块轴对齐比例：0、0.5、1。
    pub align: f64,
}

/// 一种页面上下文的层叠结果。
#[derive(Debug, Clone)]
pub(crate) struct PageEntry {
    pub setup: PageSetup,
    pub margins: Vec<MarginBoxSpec>,
}

/// 文档里可能出现的全部页面上下文（各页名 × `:first` × 左右）预先层叠的结果。
/// 碎片化逐页确定页名与左右后查表，排版阶段不再需要样式引擎。
#[derive(Debug, Clone)]
pub(crate) struct PageModel {
    pub(crate) entries: BTreeMap<PageKey, PageEntry>,
    pub(crate) image_bytes_left: Option<u64>,
    /// 查不到时使用的页盒（无名、非首页、右页）。
    pub(crate) fallback: PageSetup,
}

impl PageModel {
    pub(crate) fn setup(&self, key: &PageKey) -> PageSetup {
        self.entries.get(key).map_or(self.fallback, |e| e.setup)
    }

    pub(crate) fn margins(&self, key: &PageKey) -> &[MarginBoxSpec] {
        self.entries.get(key).map_or(&[], |e| e.margins.as_slice())
    }

    /// 是否有任何页边距盒需要排版。
    pub(crate) fn has_margin_boxes(&self) -> bool {
        self.entries.values().any(|e| !e.margins.is_empty())
    }
}

/// 首页是否为左页（Blink `PageRuleCollector::IsLeftPage`）：只看根元素计算样式的 `direction`，
/// rtl 时首页是左页。body 传播到视口的方向与书写模式（含 `vertical-rl`）都不参与。
pub(crate) fn first_page_left(root_style: &ComputedStyle) -> bool {
    root_style.direction == Direction::Rtl
}

/// 第 `index` 页（从 0 起）是否为左页：`(index + 首页为左页) % 2`。
pub(crate) fn is_left_page(index: usize, first_left: bool) -> bool {
    (index + usize::from(first_left)) % 2 == 1
}

/// 排版前估计首页的页面上下文，用来确定排版视口（首页页面区域）。页名取根元素的起始页名
/// （首个流内块子盒链上的 `page` 使用值），左右按根元素的 `direction`。碎片化时首页的页名
/// 由实际放进首页的内容确定（`column_layout.rs::PageChain`），一般与这里相同。
pub(crate) fn first_page_key(
    dom: &DomTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    root: NodeId,
) -> PageKey {
    PageKey {
        name: start_page(dom, styles, root),
        first: true,
        left: is_left_page(0, first_page_left(&styles[&root])),
    }
}

fn used_page(
    dom: &DomTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    id: NodeId,
) -> Option<String> {
    let mut current = Some(id);
    while let Some(n) = current {
        if let Some(name) = styles.get(&n).and_then(|s| s.columns.page.clone()) {
            return Some(name);
        }
        current = dom.node(n).parent;
    }
    None
}

fn start_page(
    dom: &DomTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    id: NodeId,
) -> Option<String> {
    let first = dom.node(id).children.iter().copied().find(|c| {
        styles.get(c).is_some_and(|s| {
            matches!(
                s.display,
                Display::Block | Display::ListItem | Display::Flex
            ) && s.float == crate::style::FloatSide::None
                && !s.position.out_of_flow()
        })
    });
    match first {
        Some(c) => start_page(dom, styles, c),
        None => used_page(dom, styles, id),
    }
}

/// 解析后的页盒：尺寸、页边距与页间距（CSS px）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PageSetup {
    /// 页盒 `[宽, 高]`。
    pub size: [f64; 2],
    /// 页边距 `[上, 右, 下, 左]`。
    pub margin: [f64; 4],
    pub gap: f64,
}

impl PageSetup {
    /// 页面区域 `[宽, 高]`。页边距超过页盒时页面区域至少保留 1px，保证排版有正的可用空间。
    pub(crate) fn area(&self) -> [f64; 2] {
        [
            libm::fmax(self.size[0] - self.margin[1] - self.margin[3], 1.),
            libm::fmax(self.size[1] - self.margin[0] - self.margin[2], 1.),
        ]
    }

    /// 按层叠顺序应用无伪类 `@page` 规则的声明（后者覆盖前者，非法声明整条忽略）。
    /// `default_size` 是 `size: auto` 时的页盒尺寸（调用方的视口），`font_size` 用于 `em` / `rem`。
    pub(crate) fn resolve(
        decls: &[(String, String)],
        default_size: [f64; 2],
        font_size: f64,
        options: &PageOptions,
    ) -> Self {
        let mut size = default_size;
        let mut raw: [Option<String>; 4] = Default::default();
        for (key, value) in decls {
            let value = value.trim();
            match key.as_str() {
                "size" => {
                    if let Some(s) = parse_size(value, default_size, font_size) {
                        size = s;
                    }
                }
                "margin" => {
                    if let Some(sides) = expand_sides(value) {
                        if sides.iter().all(|v| valid_margin(v, font_size)) {
                            raw = sides.map(Some);
                        }
                    }
                }
                side @ ("margin-top" | "margin-right" | "margin-bottom" | "margin-left")
                    if valid_margin(value, font_size) =>
                {
                    let i = match side {
                        "margin-top" => 0,
                        "margin-right" => 1,
                        "margin-bottom" => 2,
                        _ => 3,
                    };
                    raw[i] = Some(value.to_owned());
                }
                _ => {}
            }
        }
        // 页面上下文里，左右边距的百分比相对页盒宽度，上下边距相对页盒高度（css-page-3 §3.2）。
        let margin = options.margin.unwrap_or_else(|| {
            let mut m = [0.; 4];
            for (i, value) in raw.iter().enumerate() {
                let base = if i % 2 == 0 { size[1] } else { size[0] };
                m[i] = value
                    .as_deref()
                    .and_then(|v| margin_px(v, font_size, size, base))
                    .unwrap_or(0.);
            }
            m
        });
        Self {
            size,
            margin: margin.map(|v| if v.is_finite() { v } else { 0. }),
            gap: if options.page_gap.is_finite() {
                libm::fmax(options.page_gap, 0.)
            } else {
                0.
            },
        }
    }
}

fn context(font_size: f64, size: [f64; 2], base: Option<f64>) -> LengthContext {
    LengthContext {
        em: font_size,
        root_fs: font_size,
        viewport_w: size[0],
        viewport_h: size[1],
        percent_base: base,
    }
}

/// 页边距 `auto` 的使用值为 0。
fn margin_px(value: &str, font_size: f64, size: [f64; 2], base: f64) -> Option<f64> {
    if value.eq_ignore_ascii_case("auto") {
        return Some(0.);
    }
    eval_length_px(value, context(font_size, size, Some(base)))
}

fn valid_margin(value: &str, font_size: f64) -> bool {
    margin_px(value, font_size, [100., 100.], 100.).is_some()
}

/// 按顶层空白切分，括号内（`calc()` 等）的空白不切。
fn split_ws(value: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start: Option<usize> = None;
    for (i, ch) in value.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if ch.is_whitespace() && depth == 0 {
            if let Some(s) = start.take() {
                parts.push(&value[s..i]);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        parts.push(&value[s..]);
    }
    parts
}

/// 四边简写展开为 `[上, 右, 下, 左]`。
fn expand_sides(value: &str) -> Option<[String; 4]> {
    let parts: Vec<String> = split_ws(value).into_iter().map(str::to_owned).collect();
    Some(match parts.as_slice() {
        [a] => [a.clone(), a.clone(), a.clone(), a.clone()],
        [a, b] => [a.clone(), b.clone(), a.clone(), b.clone()],
        [a, b, c] => [a.clone(), b.clone(), c.clone(), b.clone()],
        [a, b, c, d] => [a.clone(), b.clone(), c.clone(), d.clone()],
        _ => return None,
    })
}

/// css-page-3 §7.1 的具名页面尺寸，单位 CSS px（纵向）。
fn named_size(name: &str) -> Option<[f64; 2]> {
    const MM: f64 = 96. / 25.4;
    const IN: f64 = 96.;
    Some(match name {
        "a5" => [148. * MM, 210. * MM],
        "a4" => [210. * MM, 297. * MM],
        "a3" => [297. * MM, 420. * MM],
        "b5" => [176. * MM, 250. * MM],
        "b4" => [250. * MM, 353. * MM],
        "jis-b5" => [182. * MM, 257. * MM],
        "jis-b4" => [257. * MM, 364. * MM],
        "letter" => [8.5 * IN, 11. * IN],
        "legal" => [8.5 * IN, 14. * IN],
        "ledger" => [11. * IN, 17. * IN],
        _ => return None,
    })
}

/// `size: auto | <length>{1,2} | [ <page-size> || [ portrait | landscape ] ]`（css-page-3 §7.1）。
/// 长度不接受百分比与非正值；只写方向时以缺省尺寸为基础。
fn parse_size(value: &str, default_size: [f64; 2], font_size: f64) -> Option<[f64; 2]> {
    let tokens: Vec<String> = split_ws(value)
        .into_iter()
        .map(str::to_ascii_lowercase)
        .collect();
    if let [only] = tokens.as_slice() {
        if only == "auto" {
            return Some(default_size);
        }
    }
    let ctx = context(font_size, default_size, None);
    let lengths: Option<Vec<f64>> = tokens
        .iter()
        .map(|t| eval_length_px(t, ctx).filter(|v| v.is_finite() && *v > 0.))
        .collect();
    if let Some(lengths) = lengths {
        return match lengths.as_slice() {
            [side] => Some([*side, *side]),
            [w, h] => Some([*w, *h]),
            _ => None,
        };
    }
    let mut named: Option<[f64; 2]> = None;
    let mut landscape: Option<bool> = None;
    for token in &tokens {
        if let Some(size) = named_size(token) {
            if named.replace(size).is_some() {
                return None;
            }
        } else if token == "portrait" || token == "landscape" {
            if landscape.replace(token == "landscape").is_some() {
                return None;
            }
        } else {
            return None;
        }
    }
    let [w, h] = named.unwrap_or(default_size);
    let (short, long) = (libm::fmin(w, h), libm::fmax(w, h));
    Some(match landscape {
        Some(true) => [long, short],
        Some(false) => [short, long],
        None => [w, h],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decls(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn size_keywords_lengths_and_orientation() {
        let d = [400., 600.];
        assert_eq!(parse_size("auto", d, 16.), Some(d));
        assert_eq!(parse_size("300px", d, 16.), Some([300., 300.]));
        assert_eq!(parse_size("300px 200px", d, 16.), Some([300., 200.]));
        assert_eq!(parse_size("landscape", d, 16.), Some([600., 400.]));
        assert_eq!(parse_size("letter", d, 16.), Some([816., 1056.]));
        assert_eq!(parse_size("letter landscape", d, 16.), Some([1056., 816.]));
        assert_eq!(parse_size("portrait letter", d, 16.), Some([816., 1056.]));
        assert_eq!(parse_size("10%", d, 16.), None);
        assert_eq!(parse_size("a4 a5", d, 16.), None);
        assert_eq!(parse_size("0px", d, 16.), None);
    }

    #[test]
    fn margins_cascade_and_resolve_percentages_against_the_page_box() {
        let setup = PageSetup::resolve(
            &decls(&[
                ("size", "400px 600px"),
                ("margin", "10% 5%"),
                ("margin-left", "2em"),
                ("margin-right", "bogus"),
            ]),
            [800., 800.],
            10.,
            &PageOptions::default(),
        );
        assert_eq!(setup.size, [400., 600.]);
        assert_eq!(setup.margin, [60., 20., 60., 20.]);
        assert_eq!(setup.area(), [360., 480.]);
        let fixed = PageSetup::resolve(
            &decls(&[("margin", "1in")]),
            [800., 800.],
            10.,
            &PageOptions {
                page_gap: 12.,
                margin: Some([1., 2., 3., 4.]),
            },
        );
        assert_eq!(fixed.margin, [1., 2., 3., 4.]);
        assert_eq!(fixed.gap, 12.);
    }
}
