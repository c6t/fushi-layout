//! 生成内容在选择器匹配后才生成排版子节点；导出一直使用原始文档的节点编号。
#[path = "generated_speech.rs"]
pub(crate) mod speech;

use super::image_style::{self, ImageValue};
use super::{ComputedStyle, Display, DomTree, NodeId, NodeKind};
use crate::dom::DomNode;
use crate::images::srcset::Selected;
use crate::style::quotes::QuoteKind;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pseudo {
    Before,
    After,
    Marker,
    /// file 输入 UA 影子里的上传按钮（CSS Pseudo 4 `::file-selector-button`；Blink 的
    /// `kPseudoIdFileSelectorButton`，影子元素的 pseudo id 为 `-webkit-file-upload-button`，
    /// 两个名字匹配同一个元素）。不生成内容，样式由 forms 影子展开使用。
    FileSelectorButton,
    /// `::first-line`：块容器首个格式化行的样式（见 pseudo_style.rs）。
    FirstLine,
    /// `::first-letter`：块容器首个排版字母（见 first_letter.rs）。
    FirstLetter,
    /// `::placeholder` / `::-webkit-input-placeholder`：空表单文本控件的占位文字。
    Placeholder,
    /// `::selection`：静态渲染没有选区。规则合法、参与级联，但从不生成样式或绘制。
    Selection,
    /// 不是选择器能写出的伪元素，对应 Blink `kPseudoIdFirstLineInherited`：
    /// 祖先有 `::first-line` 时，元素在首行上以首行样式为继承来源重新级联的结果。
    FirstLineInherited,
}

impl Pseudo {
    /// 共用解析器的伪元素映射到本引擎会生成样式的伪元素；其余返回 `None`。
    pub(super) fn from_element(pe: &fl_selectors::PseudoElement) -> Option<Self> {
        use fl_selectors::PseudoElement as E;
        match pe {
            E::Before => Some(Self::Before),
            E::After => Some(Self::After),
            E::Marker => Some(Self::Marker),
            E::FirstLine => Some(Self::FirstLine),
            E::FirstLetter => Some(Self::FirstLetter),
            E::Placeholder => Some(Self::Placeholder),
            E::Selection => Some(Self::Selection),
            E::FileSelectorButton => Some(Self::FileSelectorButton),
            _ => None,
        }
    }

    /// 是否在排版树里生成独立的盒（`expand` 插入元素节点）。
    fn generates_box(self) -> bool {
        matches!(self, Self::Before | Self::After)
    }
}

/// counter() 会生成独立的计数器文字盒。相邻字符串仍合并，但不能把标点与
/// 计数器并成同一个排版片段，否则前进量只量化一次，后续普通文本会偏移。
/// 引号（Blink `LayoutQuote`）同样单独成段；图片（`url()`）在 `images` 里按字节位置插入。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Text {
    value: String,
    /// CSS Content 3 §1.2。显式空字符串禁止朗读，和没有替代文字不同。
    alternative: Option<String>,
    boundaries: Vec<usize>,
    images: Vec<(usize, ImageValue)>,
    /// 需要按文档顺序再次求值的计数器和引号。该标记来自解码后的语法记号。
    pub(super) deferred: bool,
}

/// 生成内容的一个排版片段。
pub(crate) enum Piece<'a> {
    Text(&'a str),
    Image(&'a ImageValue),
}

impl Text {
    /// 拼接后的完整文字。
    pub(super) fn value(&self) -> &str {
        &self.value
    }

    fn fragments(&self) -> Vec<&str> {
        let mut cuts: Vec<usize> = self.boundaries.clone();
        cuts.extend(self.images.iter().map(|(at, _)| *at));
        cuts.push(self.value.len());
        cuts.sort_unstable();
        let mut start = 0;
        let mut out = Vec::new();
        for end in cuts {
            let part = &self.value[start..end];
            start = end;
            if !part.is_empty() {
                out.push(part);
            }
        }
        out
    }

    /// 按文档顺序交替给出文字片段与图片。
    pub(crate) fn pieces(&self) -> Vec<Piece<'_>> {
        let mut out = Vec::new();
        let mut offset = 0;
        let mut next = 0;
        for part in self.fragments() {
            while next < self.images.len() && self.images[next].0 <= offset {
                out.push(Piece::Image(&self.images[next].1));
                next += 1;
            }
            offset += part.len();
            out.push(Piece::Text(part));
        }
        for (_, url) in &self.images[next..] {
            out.push(Piece::Image(url));
        }
        out
    }

    pub(super) fn images_mut(&mut self) -> impl Iterator<Item = &mut ImageValue> {
        self.images.iter_mut().map(|(_, image)| image)
    }

    /// 计数器和引号改变文字与图片的插入位置，图片仍来自同一条已级联的声明。
    pub(super) fn resolve(&mut self, mut computed: Self) {
        for (old, new) in self.images_mut().zip(computed.images_mut()) {
            std::mem::swap(old, new);
        }
        *self = computed;
    }
}

/// `content` 里需要按文档位置求值的部分：计数器与引号。
pub(super) trait Resolver {
    /// `counter(name, style)` 的文字（不含 prefix / suffix）。
    fn counter(&mut self, name: &str, style: &str) -> String;
    /// `counters(name, sep, style)`：由外到内全部同名计数器，用 sep 连接。
    fn counters(&mut self, name: &str, sep: &str, style: &str) -> String;
    /// open-quote / close-quote / no-open-quote / no-close-quote。
    fn quote(&mut self, kind: QuoteKind) -> String;
}

/// 级联阶段尚不知道计数器与引号深度，先输出空串；`counters::resolve` 再按文档顺序重算。
pub(super) struct Pending;

impl Resolver for Pending {
    fn counter(&mut self, _: &str, _: &str) -> String {
        String::new()
    }
    fn counters(&mut self, _: &str, _: &str, _: &str) -> String {
        String::new()
    }
    fn quote(&mut self, _: QuoteKind) -> String {
        String::new()
    }
}

/// CSS Generated Content 3 §2：`content` 的值。字符串（CSS Syntax §4.3.5 转义）、`attr()`、
/// `counter()` / `counters()`、四种引号关键字与 `url()` 图片；`/` 之后的替代文字只供无障碍使用，
/// 不参与排版。
pub(super) fn text(
    value: &str,
    dom: &DomTree,
    id: NodeId,
    resolver: &mut dyn Resolver,
) -> Option<Text> {
    parse_text(value, Some((dom, id)), resolver)
}

/// 页边距盒的声明只选择一次图片，逐页恢复 counter(page) / counter(pages)。
#[derive(Clone, Debug)]
pub(crate) struct PageContent {
    raw: String,
    template: Text,
}

impl PageContent {
    pub(super) fn new(
        value: &str,
        source: super::host_images::Source,
        ctx: super::LengthContext,
    ) -> Option<Self> {
        let mut template = content(value, Source::NoElement, &mut PageCounters(|_| 0), ctx)?;
        for image in template.images_mut() {
            image.source = source.clone();
        }
        Some(Self {
            raw: value.to_owned(),
            template,
        })
    }

    pub(crate) fn evaluate(&self, read: impl Fn(&str) -> i32) -> Option<Text> {
        let mut text = self.template.clone();
        if self.template.deferred {
            text.resolve(parse_text(&self.raw, None, &mut PageCounters(read))?);
        }
        Some(text)
    }
}

impl Text {
    /// 普通伪元素与页边距盒使用同一条匿名替换元素路径。
    pub(crate) fn append(
        &self,
        elem: NodeId,
        tree: &mut DomTree,
        computed: &mut Styles,
        images: &mut BTreeMap<NodeId, Selected>,
        child_style: &ComputedStyle,
        dpr: f64,
    ) {
        for piece in self.pieces() {
            let child = tree.nodes.len();
            tree.nodes[elem].children.push(child);
            let kind = match piece {
                Piece::Text(fragment) => NodeKind::Text(fragment.to_owned()),
                // `content: url()`：生成内容里的图片按匿名替换元素排版（CSS Generated Content 3 §2）。
                Piece::Image(image) => {
                    // 已按 CSS 选图。直接交给替换元素，不能再按 HTML srcset 从文档目录重选。
                    if let Some((url, density)) =
                        image.pick(dpr).filter(|(url, _)| super::is_data_url(url))
                    {
                        images.insert(
                            child,
                            Selected {
                                url: url.to_owned(),
                                density,
                            },
                        );
                    }
                    computed.insert(child, child_style.generated_image_style(image, dpr));
                    NodeKind::Element {
                        tag: "img".into(),
                        attrs: BTreeMap::new(),
                    }
                }
            };
            tree.nodes.push(DomNode {
                id: child,
                parent: Some(elem),
                children: Vec::new(),
                kind,
            });
        }
    }
}

/// 页边距盒的计数器只有 `counter(name, style)`（值由 `read` 给出，按样式格式化）；
/// 页边距盒不在文档树里，没有嵌套的同名计数器与引号深度（css-page-3 §4.3）。
struct PageCounters<F: Fn(&str) -> i32>(F);

/// 按预定义计数器样式格式化（`none` 为空串）。
fn format_counter(value: i32, style: &str) -> String {
    if style == "none" {
        return String::new();
    }
    crate::counter_style::CounterStyleMap::predefined_ref().representation(style, value)
}

impl<F: Fn(&str) -> i32> Resolver for PageCounters<F> {
    fn counter(&mut self, name: &str, style: &str) -> String {
        format_counter((self.0)(name), style)
    }
    fn counters(&mut self, name: &str, _: &str, style: &str) -> String {
        format_counter((self.0)(name), style)
    }
    fn quote(&mut self, _: QuoteKind) -> String {
        String::new()
    }
}

pub(super) use super::css_url::leading_string;

/// 找与开头 `(` 之后配对的 `)`（跳过字符串与嵌套括号），返回 (括号内, 余下部分)。
fn function_args(rest: &str) -> Option<(&str, &str)> {
    let mut depth = 1usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in rest.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match quote {
            Some(_) if c == '\\' => escaped = true,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                '\\' => escaped = true,
                '"' | '\'' => quote = Some(c),
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((&rest[..i], &rest[i + 1..]));
                    }
                }
                _ => {}
            },
        }
    }
    None
}

/// 在顶层（字符串与括号之外）按分隔符切分。
fn split_top(value: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut start = 0;
    for (i, c) in value.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match quote {
            Some(_) if c == '\\' => escaped = true,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                '\\' => escaped = true,
                '"' | '\'' => quote = Some(c),
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                c if c == sep && depth == 0 => {
                    out.push(&value[start..i]);
                    start = i + c.len_utf8();
                }
                _ => {}
            },
        }
    }
    out.push(&value[start..]);
    out
}

fn is_ident(name: &str) -> bool {
    crate::counter_style::is_custom_ident(name.trim())
}

/// `counter()` / `counters()` 的计数器样式参数：`<counter-style-name>`、`symbols()` 或 `none`。
fn counter_style_arg(arg: Option<&str>) -> Option<String> {
    let Some(arg) = arg.map(str::trim) else {
        return Some("decimal".into());
    };
    if arg.eq_ignore_ascii_case("none") {
        return Some("none".into());
    }
    if crate::counter_style::anonymous(arg).is_some() {
        return Some(arg.to_owned());
    }
    is_ident(arg).then(|| crate::counter_style::normalize_name(arg).into_owned())
}

/// 声明探测只检查语法，不要求元素已经存在。页边距盒及纯字面值不提供元素属性。
#[derive(Clone, Copy)]
enum Source<'a> {
    Element(&'a DomTree, NodeId),
    Probe,
    NoElement,
}

impl Source<'_> {
    fn attribute(self, args: &str) -> Option<String> {
        let parts = split_top(args, ',');
        if parts.len() > 2 {
            return None;
        }
        let (name, suffix) = super::css_url::leading_ident(parts.first()?.trim())?;
        if !suffix.trim().is_empty() && !suffix.trim().eq_ignore_ascii_case("raw-string") {
            return None;
        }
        let fallback = match parts.get(1) {
            Some(token) => super::css_url::string(token.trim())?,
            None => String::new(),
        };
        match self {
            Self::Element(dom, id) => Some(
                dom.attr(id, &name.to_ascii_lowercase())
                    .map_or(fallback, str::to_owned),
            ),
            Self::Probe => Some(fallback),
            Self::NoElement => None,
        }
    }
}

/// 条件规则、声明诊断和级联均使用生成内容本身的解析器。含变量的值在代入后才能求值。
pub(super) fn supported(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "none" | "normal" | "initial" | "unset" | "inherit" | "revert" | "revert-layer"
    ) || super::first_var(raw).is_some()
        || content(
            raw,
            Source::Probe,
            &mut Pending,
            super::supports::probe_ctx(),
        )
        .is_some()
}

fn counter(name: &str, args: &str, resolver: &mut dyn Resolver) -> Option<String> {
    let parts = split_top(args, ',');
    let key = parts.first()?.trim();
    if !is_ident(key) || key.eq_ignore_ascii_case("none") {
        return None;
    }
    if name == "counter" && parts.len() <= 2 {
        let style = counter_style_arg(parts.get(1).copied())?;
        Some(resolver.counter(key, &style))
    } else if name == "counters" && (2..=3).contains(&parts.len()) {
        let sep = super::css_url::string(parts[1].trim())?;
        let style = counter_style_arg(parts.get(2).copied())?;
        Some(resolver.counters(key, &sep, &style))
    } else {
        None
    }
}

fn parse_text(
    value: &str,
    source: Option<(&DomTree, NodeId)>,
    resolver: &mut dyn Resolver,
) -> Option<Text> {
    let source = source.map_or(Source::NoElement, |(dom, id)| Source::Element(dom, id));
    content(value, source, resolver, super::supports::probe_ctx())
}

/// 正文中的相对长度使用最终字号、根字号与视口。计数器重算只替换文本片段。
pub(super) fn compute(
    value: &str,
    dom: &DomTree,
    id: NodeId,
    ctx: super::LengthContext,
) -> Option<Text> {
    content(value, Source::Element(dom, id), &mut Pending, ctx)
}

fn content(
    value: &str,
    source: Source<'_>,
    resolver: &mut dyn Resolver,
    ctx: super::LengthContext,
) -> Option<Text> {
    let parts = split_top(value, '/');
    if parts.len() > 2 {
        return None;
    }
    let mut result = parse_list(parts.first()?, source, resolver, false, ctx)?;
    if let Some(alt) = parts.get(1) {
        // 替代文字不能含引号控制符。计数器和正文共用伪元素所在位置的作用域。
        let alt = parse_list(alt, source, resolver, true, ctx)?;
        result.deferred |= alt.deferred;
        result.alternative = Some(alt.value);
    }
    Some(result)
}

fn parse_list(
    value: &str,
    source: Source<'_>,
    resolver: &mut dyn Resolver,
    alt: bool,
    ctx: super::LengthContext,
) -> Option<Text> {
    let mut value = value.trim();
    if value.is_empty() {
        return None;
    }
    let mut result = Text::default();
    while !value.is_empty() {
        if value.starts_with(['"', '\'']) {
            let (s, tail) = leading_string(value)?;
            result.value.push_str(&s);
            value = tail.trim_start();
            continue;
        }
        let (name, rest) = super::css_url::leading_ident(value)?;
        let name = name.to_ascii_lowercase();
        if let Some(open) = rest.strip_prefix('(') {
            let (args, tail) = function_args(open)?;
            match name.as_str() {
                "counter" | "counters" => {
                    result.deferred = true;
                    result.push_piece(&counter(&name, args, resolver)?);
                }
                "attr" => result.value.push_str(&source.attribute(args)?),
                _ if alt => return None,
                _ => {
                    let token = &value[..value.len() - tail.len()];
                    result.images.push((
                        result.value.len(),
                        image_style::parse_generated(token, ctx)?,
                    ));
                }
            }
            value = tail.trim_start();
        } else if !alt {
            result.deferred = true;
            result.push_piece(&resolver.quote(QuoteKind::parse(&name)?));
            value = rest.trim_start();
        } else {
            return None;
        }
    }
    Some(result)
}

impl Text {
    fn push_piece(&mut self, text: &str) {
        self.boundaries.push(self.value.len());
        self.value.push_str(text);
        self.boundaries.push(self.value.len());
    }
}

pub(crate) fn is_generated(dom: &DomTree, id: NodeId) -> bool {
    matches!(
        dom.tag_name(id),
        Some("::before" | "::after" | "::marker" | "::first-letter" | "::placeholder")
    )
}

type Styles = BTreeMap<NodeId, ComputedStyle>;

/// 排版树：生成内容与首字母拆分后的 DOM、样式，以及需要并回源文本节点的拆分记录。
pub(crate) struct Expanded {
    pub dom: DomTree,
    pub styles: Styles,
    pub splits: Vec<super::first_letter::Split>,
    pub images: BTreeMap<NodeId, Selected>,
}

/// 只在命中生成内容时分配副本，避免改变源 DOM、:empty 和子节点索引。
pub(crate) fn expand(dom: &DomTree, styles: &Styles, dpr: f64) -> Option<Expanded> {
    let pseudos = styles.values().any(|s| {
        s.generated
            .iter()
            .any(|(kind, _, _)| kind.generates_box() || matches!(kind, Pseudo::FirstLetter))
    });
    if !pseudos && !super::forms::needs_shadow(styles) {
        return None;
    }
    let mut tree = dom.clone();
    let mut computed = styles.clone();
    let mut images = BTreeMap::new();
    for (&id, style) in styles {
        for (pseudo, text, child_style) in &style.generated {
            // ::marker 在排版时解析；::file-selector-button 与 ::placeholder 由表单影子展开
            // （forms::expand）使用；::first-letter 在下面拆分。
            if !pseudo.generates_box() || child_style.display == Display::None {
                continue;
            }
            let elem = tree.nodes.len();
            tree.nodes.push(DomNode {
                id: elem,
                parent: Some(id),
                children: Vec::new(),
                kind: NodeKind::Element {
                    tag: if *pseudo == Pseudo::Before {
                        "::before"
                    } else {
                        "::after"
                    }
                    .into(),
                    attrs: BTreeMap::new(),
                },
            });
            let children = &mut tree.nodes[id].children;
            if *pseudo == Pseudo::Before {
                children.insert(0, elem);
            } else {
                children.push(elem);
            }
            let mut elem_style = child_style.clone();
            // 宿主在首行上的派生样式里同样算过这个伪元素：首行上的生成内容以它为准。
            if let Some(variant) = style
                .first_line_inherited()
                .or_else(|| style.first_line_style())
                .and_then(|v| v.generated.iter().find(|(k, _, _)| k == pseudo))
            {
                elem_style.generated.push((
                    Pseudo::FirstLineInherited,
                    Text::default(),
                    variant.2.clone(),
                ));
            }
            computed.insert(elem, elem_style);
            text.append(
                elem,
                &mut tree,
                &mut computed,
                &mut images,
                child_style,
                dpr,
            );
        }
    }
    // 表单控件的 UA 影子内容（内部编辑区、隐藏的真实子节点）。
    super::forms::expand(&mut tree, &mut computed, styles);
    // ::first-letter 必须在 ::before / ::after 插入之后定位：生成内容的首字母同样参与。
    let mut splits = Vec::new();
    for (&id, style) in styles {
        if let Some(letter) = style.first_letter_style() {
            if let Some(split) = super::first_letter::split(&mut tree, &mut computed, id, letter) {
                splits.push(split);
            }
        }
    }
    Some(Expanded {
        dom: tree,
        styles: computed,
        splits,
        images,
    })
}

impl ComputedStyle {
    /// 普通伪元素、页边距盒与列表标记共享渐变图片的样式。仅继承文字属性，不重复绘制宿主背景。
    pub(crate) fn generated_image_style(&self, image: &ImageValue, dpr: f64) -> Self {
        let mut image_style = Self::inherit_from(self);
        image_style.display = Display::Inline;
        if let Some(gradient) = image.gradient(dpr) {
            // 无自然尺寸的生成图片按包含块求具体尺寸。把着色器附在匿名图片盒，
            // 保留与 URL 图片相同的换行、几何和裁切，不能画到伪元素的背景上。
            use super::gradient::layers::{Backgrounds, LayerImage};
            image_style.image.generated_gradient = true;
            image_style.width = super::LengthOrAuto::Percent(100.);
            image_style.height = super::LengthOrAuto::Percent(100.);
            image_style.backgrounds = Some(Box::new(Backgrounds {
                images: vec![Some(LayerImage::Gradient(Box::new(gradient.clone())))],
                ..Backgrounds::default()
            }));
        }
        image_style
    }

    /// CSS Lists 3 §3.2。只有 content 的计算值不是 normal 才替换默认标记。
    /// 空内容（包括 none）也会替换，且不能丢掉多个图文片段之间的相对顺序。
    pub(crate) fn marker_content(&self) -> (&ComputedStyle, Option<&Text>) {
        self.generated
            .iter()
            .find(|(kind, _, _)| *kind == Pseudo::Marker)
            .map_or((self, None), |(_, text, marker)| {
                (marker, marker.marker_override.then_some(text))
            })
    }
}

#[cfg(test)]
mod content_tests {
    use super::*;

    struct Fixed;
    impl Resolver for Fixed {
        fn counter(&mut self, name: &str, _: &str) -> String {
            if name == "b" {
                "-3".into()
            } else {
                "12".into()
            }
        }
        fn counters(&mut self, _: &str, sep: &str, _: &str) -> String {
            format!("1{sep}2")
        }
        fn quote(&mut self, kind: QuoteKind) -> String {
            match kind {
                QuoteKind::Open => "「".into(),
                QuoteKind::Close => "」".into(),
                _ => String::new(),
            }
        }
    }

    #[test]
    fn counters_keep_their_own_text_fragments() {
        let content = parse_text(
            r#""序" counter(a) "：" " " counter(b) counter(c, symbols(cyclic "*")) ".""#,
            None,
            &mut Fixed,
        )
        .unwrap();
        assert_eq!(content.fragments(), ["序", "12", "： ", "-3", "12", "."]);
        assert_eq!(content.value, "序12： -312.");
    }

    #[test]
    fn quotes_counters_images_and_alt_text() {
        let content = parse_text(
            r#"open-quote counters(sec, ".", lower-roman) url("data:image/png;base64,AA==") no-open-quote close-quote / "替代""#,
            None,
            &mut Fixed,
        )
        .unwrap();
        assert_eq!(content.value, "「1.2」");
        let pieces: Vec<String> = content
            .pieces()
            .into_iter()
            .map(|p| match p {
                Piece::Text(t) => t.to_owned(),
                Piece::Image(u) => format!("<{}>", u.pick(1.).unwrap().0),
            })
            .collect();
        assert_eq!(pieces, ["「", "1.2", "<data:image/png;base64,AA==>", "」"]);
        assert!(parse_text("counter(1a)", None, &mut Fixed).is_none());
        assert!(parse_text("counters(a)", None, &mut Fixed).is_none());
        assert!(parse_text(r#""a" / "b" / "c""#, None, &mut Fixed).is_none());
        for value in ["OPEN-QUOTE", r"\6f pen-quote", r"c\6f unter(a)"] {
            assert!(
                parse_text(value, None, &mut Pending).unwrap().deferred,
                "{value}"
            );
        }
        assert!(
            !parse_text("'open-quote'", None, &mut Pending)
                .unwrap()
                .deferred
        );
    }
}
