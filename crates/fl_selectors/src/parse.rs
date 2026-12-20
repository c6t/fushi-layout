//! 选择器解析（对齐 Blink `CSSSelectorParser`，Chrome 158）。
//!
//! - 选择器列表默认是「不宽容」的：任一项非法整条失败（样式表丢弃整条规则，DOM 查询抛
//!   `SyntaxError`）；`:is()` / `:where()` 的参数是宽容列表，非法项被丢弃。
//! - `:has()` 的参数是相对选择器列表（不宽容，禁止嵌套 `:has()` 与伪元素）。
//! - CSS 嵌套：给出 [`ParseOptions::nest_parent`] 时，`&` 展开为 `:is(父列表)`；不含 `&` 的
//!   选择器视为相对选择器，前面补 `& `（或补在开头的组合器前）。没有父列表时 `&` 等价于
//!   特异性为零的 `:scope`。

use crate::ast::{
    AttrCase, AttrOp, AttrSelector, Combinator, Complex, Compound, Dir, NthKind, PseudoClass,
    PseudoElement,
};
use crate::ident::{is_ws, Cursor};
use crate::nth::Nth;

/// 解析参数。只有标准 CSS 一种语法（样式表、`querySelectorAll`、`matches` 共用，与 Chrome
/// 一致）：jQuery 扩展伪类（`:visible`、`:eq()` 等）与 `[a!=v]` 一律非法。
#[derive(Debug, Clone, Copy, Default)]
pub struct ParseOptions<'a> {
    /// CSS 嵌套的父规则选择器列表（见模块文档）。
    pub nest_parent: Option<&'a [Complex]>,
    /// 当前样式表通过 `@namespace <prefix> <url|string>;` 声明的命名空间前缀（CSS Namespaces 3）。
    pub namespaces: &'a [String],
}

/// 解析失败（DOM 查询据此抛 `SyntaxError`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(pub String);

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

type PResult<T> = Result<T, ParseError>;

fn err<T>(msg: impl Into<String>) -> PResult<T> {
    Err(ParseError(msg.into()))
}

/// 函数式伪类参数允许的最大嵌套层数（防止恶意输入递归耗尽调用栈）。
const MAX_DEPTH: usize = 32;

/// 解析一个（不宽容的）选择器列表。
pub fn parse_selector_list(input: &str, opts: &ParseOptions) -> PResult<Vec<Complex>> {
    let mut p = Parser {
        opts: *opts,
        depth: 0,
        saw_nesting: false,
    };
    p.list(input, Ctx::TOP)
}

/// 解析上下文：当前位置允许什么。
#[derive(Clone, Copy)]
struct Ctx {
    /// 相对选择器（`:has()` 参数）：允许开头的组合器。
    relative: bool,
    /// 是否允许伪元素（只在最外层）。
    allow_pseudo_element: bool,
    /// 是否处在 `:has()` 参数里（禁止再嵌套 `:has()`）。
    in_has: bool,
    /// 是否是 CSS 嵌套规则的顶层选择器。
    nested_top: bool,
}

impl Ctx {
    const TOP: Ctx = Ctx {
        relative: false,
        allow_pseudo_element: true,
        in_has: false,
        nested_top: true,
    };

    fn inner(self) -> Ctx {
        Ctx {
            relative: false,
            allow_pseudo_element: false,
            in_has: self.in_has,
            nested_top: false,
        }
    }
}

struct Parser<'a> {
    opts: ParseOptions<'a>,
    depth: usize,
    /// 当前复杂选择器里是否出现过 `&`。
    saw_nesting: bool,
}

impl Parser<'_> {
    /// 不宽容列表：每项都必须合法。
    fn list(&mut self, input: &str, ctx: Ctx) -> PResult<Vec<Complex>> {
        let items = split_top_level_commas(input);
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            out.push(self.whole_complex(item, ctx)?);
        }
        if out.is_empty() {
            return err("空的选择器列表");
        }
        Ok(out)
    }

    /// 宽容列表（`:is()` / `:where()`）：丢弃非法项，允许为空。
    fn forgiving_list(&mut self, input: &str, ctx: Ctx) -> Vec<Complex> {
        let mut out = Vec::new();
        for item in split_top_level_commas(input) {
            if item.trim_matches(is_ws).is_empty() {
                continue;
            }
            if let Ok(c) = self.whole_complex(item, ctx) {
                out.push(c);
            }
        }
        out
    }

    /// 解析一整段文本为一个复杂选择器（必须完整消费）。
    fn whole_complex(&mut self, text: &str, ctx: Ctx) -> PResult<Complex> {
        let outer_saw = self.saw_nesting;
        self.saw_nesting = false;
        let result = self.whole_complex_inner(text, ctx);
        // 内层出现的 `&` 也算外层选择器含 `&`；失败时同样恢复外层状态。
        self.saw_nesting |= outer_saw;
        result
    }

    fn whole_complex_inner(&mut self, text: &str, ctx: Ctx) -> PResult<Complex> {
        let mut cur = Cursor::new(text);
        let mut c = self.complex(&mut cur, ctx)?;
        cur.skip_ws();
        if !cur.at_end() {
            return err(format!("选择器后有多余内容：{text}"));
        }
        if ctx.nested_top {
            if let Some(parent) = self.opts.nest_parent {
                self.desugar_nested(&mut c, parent);
            }
        }
        c.compute_specificity();
        Ok(c)
    }

    /// CSS 嵌套：开头有组合器、或整句不含 `&` 时，在前面补一个 `:is(父列表)`。
    fn desugar_nested(&self, c: &mut Complex, parent: &[Complex]) {
        let lead = c.parts.first().map(|(comb, _)| *comb);
        let has_lead = lead.is_some_and(|l| l != Combinator::None);
        if !has_lead && self.saw_nesting {
            return;
        }
        if let Some(first) = c.parts.first_mut() {
            if first.0 == Combinator::None {
                first.0 = Combinator::Descendant;
            }
        }
        let anchor = Compound {
            pseudos: vec![PseudoClass::Is(parent.to_vec())],
            ..Compound::default()
        };
        c.parts.insert(0, (Combinator::None, anchor));
    }

    fn complex(&mut self, cur: &mut Cursor, ctx: Ctx) -> PResult<Complex> {
        cur.skip_ws();
        let mut parts: Vec<(Combinator, Compound)> = Vec::new();
        let mut comb = Combinator::None;
        // 相对选择器（`:has()`）与嵌套规则的顶层选择器允许以组合器开头。
        let allow_lead = ctx.relative || (ctx.nested_top && self.opts.nest_parent.is_some());
        if allow_lead {
            if let Some(c) = combinator_at(cur) {
                cur.bump();
                cur.skip_ws();
                comb = c;
            } else if ctx.relative {
                comb = Combinator::Descendant;
            }
        }
        let mut pseudo_element = None;
        loop {
            let (compound, pe) = self.compound(cur, ctx)?;
            parts.push((comb, compound));
            if pe.is_some() {
                pseudo_element = pe;
            }
            let ws = cur.skip_ws();
            let next = match cur.peek() {
                None => break,
                Some(c) => c,
            };
            comb = if let Some(c) = combinator_at(cur) {
                cur.bump();
                cur.skip_ws();
                c
            } else if ws {
                Combinator::Descendant
            } else {
                return err(format!("非法选择器字符：{next}"));
            };
            if pseudo_element.is_some() {
                return err("伪元素之后不能再有组合器");
            }
            if cur.at_end() {
                return err("组合器后缺少选择器");
            }
        }
        Ok(Complex::new(parts, pseudo_element))
    }

    fn compound(
        &mut self,
        cur: &mut Cursor,
        ctx: Ctx,
    ) -> PResult<(Compound, Option<PseudoElement>)> {
        let mut c = Compound::default();
        let mut has_any = self.type_selector(cur, &mut c)?;
        let mut pe: Option<PseudoElement> = None;
        loop {
            match cur.peek() {
                Some('#') if pe.is_none() => {
                    cur.bump();
                    let Some(id) = cur.try_ident() else {
                        return err("无效 #id 选择器");
                    };
                    c.ids.push(id);
                }
                Some('.') if pe.is_none() => {
                    cur.bump();
                    let Some(cls) = cur.try_ident() else {
                        return err("无效 .class 选择器");
                    };
                    c.classes.push(cls);
                }
                Some('[') if pe.is_none() => {
                    cur.bump();
                    let attr = self.attribute(cur)?;
                    c.attrs.push(attr);
                }
                Some('&') if pe.is_none() => {
                    cur.bump();
                    self.saw_nesting = true;
                    c.pseudos.push(self.nesting_pseudo());
                }
                Some(':') => {
                    let after_pe = pe.is_some();
                    match self.pseudo(cur, ctx)? {
                        Pseudo::Class(p) => {
                            if after_pe && !is_user_action(&p) {
                                return err("伪元素之后只允许用户操作伪类");
                            }
                            c.pseudos.push(p);
                        }
                        Pseudo::Element(e) => {
                            if !ctx.allow_pseudo_element {
                                return err("此处不允许伪元素");
                            }
                            if after_pe {
                                return err("不允许连续的伪元素");
                            }
                            pe = Some(e);
                        }
                    }
                }
                _ => break,
            }
            has_any = true;
        }
        if !has_any {
            return err("缺少简单选择器");
        }
        Ok((c, pe))
    }

    /// `&`：有父列表时为 `:is(父列表)`，否则为特异性为零的 `:scope`。
    fn nesting_pseudo(&self) -> PseudoClass {
        match self.opts.nest_parent {
            Some(parent) => PseudoClass::Is(parent.to_vec()),
            None => PseudoClass::Where(vec![Complex::scope()]),
        }
    }

    /// 类型选择器与命名空间前缀。返回是否消费了内容。
    fn type_selector(&mut self, cur: &mut Cursor, c: &mut Compound) -> PResult<bool> {
        let start = cur.pos;
        // `|div`：无命名空间。
        if cur.peek() == Some('|') && cur.peek_at(1) != Some('=') {
            cur.bump();
            self.type_name(cur, c)?;
            c.no_namespace = true;
            return Ok(true);
        }
        let first: Option<String> = if cur.peek() == Some('*') {
            cur.bump();
            None
        } else if let Some(name) = cur.try_ident() {
            Some(name)
        } else {
            return Ok(false);
        };
        if cur.peek() == Some('|') && cur.peek_at(1) != Some('=') {
            cur.bump();
            if let Some(prefix) = first {
                if !self.opts.namespaces.iter().any(|ns| ns == &prefix) {
                    // 未用 @namespace 声明的前缀：Blink 视为非法。
                    cur.pos = start;
                    return err("未声明的命名空间前缀");
                }
            }
            // `*|x` 或已声明的 `prefix|x`。
            self.type_name(cur, c)?;
            return Ok(true);
        }
        if let Some(name) = first {
            c.tag = Some(name.to_ascii_lowercase());
            c.raw_tag = Some(name);
        }
        Ok(true)
    }

    fn type_name(&mut self, cur: &mut Cursor, c: &mut Compound) -> PResult<()> {
        if cur.peek() == Some('*') {
            cur.bump();
            return Ok(());
        }
        let Some(name) = cur.try_ident() else {
            return err("命名空间前缀后缺少类型名");
        };
        c.tag = Some(name.to_ascii_lowercase());
        c.raw_tag = Some(name);
        Ok(())
    }

    /// `[` 之后的属性选择器。
    fn attribute(&mut self, cur: &mut Cursor) -> PResult<AttrSelector> {
        cur.skip_ws();
        // 命名空间前缀：`*|a` 任意、`|a` 无命名空间（HTML 属性都无命名空间，等价于不写）。
        // 一旦已消费命名空间前缀，禁止再继续解析 `prefix|local` 防止接受畸形双前缀。
        let has_ns = if cur.peek() == Some('*')
            && cur.peek_at(1) == Some('|')
            && cur.peek_at(2) != Some('=')
        {
            cur.bump();
            cur.bump();
            true
        } else if cur.peek() == Some('|') && cur.peek_at(1) != Some('=') {
            cur.bump();
            true
        } else {
            false
        };
        let Some(mut raw_name) = cur.try_ident() else {
            return err("属性选择器缺少属性名");
        };
        if !has_ns && cur.peek() == Some('|') && cur.peek_at(1) != Some('=') {
            let prefix = raw_name;
            if !self.opts.namespaces.iter().any(|ns| ns == &prefix) {
                return err("未声明的命名空间前缀");
            }
            cur.bump();
            let Some(local) = cur.try_ident() else {
                return err("命名空间前缀后缺少属性名");
            };
            raw_name = format!("{prefix}:{local}");
        }
        cur.skip_ws();
        let op = match (cur.peek(), cur.peek_at(1)) {
            (Some(']'), _) => {
                cur.bump();
                return Ok(AttrSelector {
                    name: raw_name.to_ascii_lowercase(),
                    raw_name,
                    op: AttrOp::Exists,
                    value: String::new(),
                    case: AttrCase::Default,
                });
            }
            (Some('='), _) => {
                cur.bump();
                AttrOp::Equals
            }
            (Some(c), Some('=')) => {
                let op = match c {
                    '~' => AttrOp::Includes,
                    '|' => AttrOp::DashMatch,
                    '^' => AttrOp::Prefix,
                    '$' => AttrOp::Suffix,
                    '*' => AttrOp::Substring,
                    _ => return err("不支持的属性选择器操作符"),
                };
                cur.bump();
                cur.bump();
                op
            }
            _ => return err("属性选择器语法错误"),
        };
        cur.skip_ws();
        let value = match cur.peek() {
            Some('"') | Some('\'') => match cur.consume_string() {
                Some(v) => v,
                None => return err("属性值字符串未闭合"),
            },
            _ => {
                if let Some(v) = cur.try_ident() {
                    v
                } else {
                    return err("属性值必须是标识符或字符串");
                }
            }
        };
        cur.skip_ws();
        let mut case = AttrCase::Default;
        if let Some(flag) = cur.try_ident() {
            case = match flag.to_ascii_lowercase().as_str() {
                "i" => AttrCase::Insensitive,
                "s" => AttrCase::Sensitive,
                _ => return err("未知的属性选择器标志"),
            };
            cur.skip_ws();
        }
        if cur.bump() != Some(']') {
            return err("属性选择器缺少 `]`");
        }
        Ok(AttrSelector {
            name: raw_name.to_ascii_lowercase(),
            raw_name,
            op,
            value,
            case,
        })
    }

    /// `:` 开头的伪类或伪元素。
    fn pseudo(&mut self, cur: &mut Cursor, ctx: Ctx) -> PResult<Pseudo> {
        cur.bump();
        let double = cur.peek() == Some(':');
        if double {
            cur.bump();
        }
        let Some(name) = cur.try_ident() else {
            return err("无效伪类");
        };
        let lower = name.to_ascii_lowercase();
        let arg = if cur.peek() == Some('(') {
            cur.bump();
            Some(take_function_arg(cur)?)
        } else {
            None
        };
        if double {
            return pseudo_element(&lower, arg.as_deref()).map(Pseudo::Element);
        }
        // CSS2 的单冒号伪元素。
        if arg.is_none() {
            let legacy = match lower.as_str() {
                "before" => Some(PseudoElement::Before),
                "after" => Some(PseudoElement::After),
                "first-line" => Some(PseudoElement::FirstLine),
                "first-letter" => Some(PseudoElement::FirstLetter),
                _ => None,
            };
            if let Some(e) = legacy {
                return Ok(Pseudo::Element(e));
            }
        }
        let class = match arg {
            None => self.simple_pseudo(&lower)?,
            Some(a) => self.functional_pseudo(&lower, &a, ctx)?,
        };
        Ok(Pseudo::Class(class))
    }

    fn simple_pseudo(&self, name: &str) -> PResult<PseudoClass> {
        use PseudoClass as P;
        Ok(match name {
            "root" => P::Root,
            "empty" => P::Empty,
            "first-child" => P::FirstChild,
            "last-child" => P::LastChild,
            "only-child" => P::OnlyChild,
            "first-of-type" => P::FirstOfType,
            "last-of-type" => P::LastOfType,
            "only-of-type" => P::OnlyOfType,
            "any-link" | "-webkit-any-link" => P::AnyLink,
            "link" => P::Link,
            "visited" => P::Visited,
            "target" => P::Target,
            "scope" => P::Scope,
            "open" => P::Open,
            "hover" => P::Hover,
            "active" => P::Active,
            "focus" => P::Focus,
            "focus-visible" => P::FocusVisible,
            "focus-within" => P::FocusWithin,
            "enabled" => P::Enabled,
            "disabled" => P::Disabled,
            "checked" => P::Checked,
            "indeterminate" => P::Indeterminate,
            "default" => P::Default,
            "read-only" => P::ReadOnly,
            "read-write" => P::ReadWrite,
            "placeholder-shown" => P::PlaceholderShown,
            "required" => P::Required,
            "optional" => P::Optional,
            "valid" => P::Valid,
            "invalid" => P::Invalid,
            "in-range" => P::InRange,
            "out-of-range" => P::OutOfRange,
            "defined" => P::Defined,
            // Chrome 158 支持、但静态排版里没有对应状态的伪类。
            "autofill"
            | "-webkit-autofill"
            | "fullscreen"
            | "-webkit-full-screen"
            | "-webkit-full-screen-document"
            | "-webkit-full-screen-ancestor"
            | "modal"
            | "popover-open"
            | "user-valid"
            | "user-invalid"
            | "playing"
            | "paused"
            | "seeking"
            | "buffering"
            | "stalled"
            | "muted"
            | "volume-locked"
            | "picture-in-picture"
            | "xr-overlay"
            | "host"
            | "target-current"
            | "active-view-transition"
            | "has-slotted"
            | "-webkit-drag" => P::Never,
            _ => return err(format!("不支持的伪类：:{name}")),
        })
    }

    fn functional_pseudo(&mut self, name: &str, arg: &str, ctx: Ctx) -> PResult<PseudoClass> {
        if self.depth >= MAX_DEPTH {
            return err("选择器嵌套过深");
        }
        self.depth += 1;
        let result = self.functional_pseudo_inner(name, arg, ctx);
        self.depth -= 1;
        result
    }

    fn functional_pseudo_inner(&mut self, name: &str, arg: &str, ctx: Ctx) -> PResult<PseudoClass> {
        use PseudoClass as P;
        let inner = ctx.inner();
        Ok(match name {
            "is" | "-webkit-any" => P::Is(self.forgiving_list(arg, inner)),
            "where" => P::Where(self.forgiving_list(arg, inner)),
            "not" => P::Not(self.list(arg, inner)?),
            "has" => {
                if ctx.in_has {
                    return err(":has() 不能嵌套");
                }
                let rel = Ctx {
                    relative: true,
                    allow_pseudo_element: false,
                    in_has: true,
                    nested_top: false,
                };
                let list = self.list(arg, rel)?;
                P::Has(list)
            }
            "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
                let kind = match name {
                    "nth-child" => NthKind::Child,
                    "nth-last-child" => NthKind::LastChild,
                    "nth-of-type" => NthKind::OfType,
                    _ => NthKind::LastOfType,
                };
                let (expr, of) = split_nth_of(arg);
                let nth =
                    Nth::parse(expr).ok_or_else(|| ParseError(format!("无效 An+B：{arg}")))?;
                let of = match of {
                    Some(sel) => {
                        if matches!(kind, NthKind::OfType | NthKind::LastOfType) {
                            return err("of S 只能用于 :nth-child / :nth-last-child");
                        }
                        Some(self.list(sel, inner)?)
                    }
                    None => None,
                };
                P::Nth { kind, nth, of }
            }
            "lang" => {
                // Blink（Chrome 158）`CSSSelectorParser::ConsumePseudo` 的 kPseudoLang：参数只能是
                // 单个标识符；逗号列表、字符串与 `*-CH` 这类通配范围都使整个选择器无效。
                let mut c = Cursor::new(arg);
                c.skip_ws();
                let Some(v) = c.try_ident() else {
                    return err(format!("无效 :lang() 参数：{arg}"));
                };
                c.skip_ws();
                if !c.at_end() {
                    return err(format!("无效 :lang() 参数：{arg}"));
                }
                P::Lang(vec![v.to_ascii_lowercase()])
            }
            "dir" => {
                let mut c = Cursor::new(arg);
                c.skip_ws();
                let Some(v) = c.try_ident() else {
                    return err(":dir() 需要标识符");
                };
                c.skip_ws();
                if !c.at_end() {
                    return err(":dir() 只接受一个标识符");
                }
                P::Dir(match v.to_ascii_lowercase().as_str() {
                    "ltr" => Dir::Ltr,
                    "rtl" => Dir::Rtl,
                    _ => Dir::Other,
                })
            }
            "host" | "host-context" => {
                // 文档样式表里没有影子宿主：参数须是合法复合选择器，整体恒不匹配。
                self.list(arg, inner)?;
                P::Never
            }
            "state" | "active-view-transition-type" => P::Never,
            _ => return err(format!("不支持的伪类：:{name}()")),
        })
    }
}

enum Pseudo {
    Class(PseudoClass),
    Element(PseudoElement),
}

/// 伪元素之后允许的用户操作伪类（Blink `IsUserActionPseudoClass`）。
fn is_user_action(p: &PseudoClass) -> bool {
    matches!(
        p,
        PseudoClass::Hover
            | PseudoClass::Active
            | PseudoClass::Focus
            | PseudoClass::FocusVisible
            | PseudoClass::FocusWithin
    )
}

fn pseudo_element(name: &str, arg: Option<&str>) -> PResult<PseudoElement> {
    use PseudoElement as E;
    if let Some(a) = arg {
        return match name {
            "slotted"
            | "part"
            | "highlight"
            | "cue"
            | "picker"
            | "scroll-button"
            | "view-transition-group"
            | "view-transition-image-pair"
            | "view-transition-old"
            | "view-transition-new" => {
                let _ = a;
                Ok(E::Other(name.to_owned()))
            }
            _ => err(format!("不支持的伪元素：::{name}()")),
        };
    }
    Ok(match name {
        "before" => E::Before,
        "after" => E::After,
        "marker" => E::Marker,
        "first-line" => E::FirstLine,
        "first-letter" => E::FirstLetter,
        "placeholder" | "-webkit-input-placeholder" => E::Placeholder,
        "selection" => E::Selection,
        "backdrop" => E::Backdrop,
        "file-selector-button" | "-webkit-file-upload-button" => E::FileSelectorButton,
        "target-text"
        | "spelling-error"
        | "grammar-error"
        | "cue"
        | "details-content"
        | "scroll-marker"
        | "scroll-marker-group"
        | "checkmark"
        | "picker-icon"
        | "search-text"
        | "column"
        | "view-transition" => E::Other(name.to_owned()),
        // Blink 把未知的 `::-webkit-` 伪元素当作合法的自定义伪元素（永不匹配）。
        _ if name.starts_with("-webkit-") => E::Other(name.to_owned()),
        _ => return err(format!("不支持的伪元素：::{name}")),
    })
}

fn combinator_at(cur: &Cursor) -> Option<Combinator> {
    match cur.peek()? {
        '>' => Some(Combinator::Child),
        '+' => Some(Combinator::NextSibling),
        '~' => Some(Combinator::SubsequentSibling),
        _ => None,
    }
}

/// 读取 `(` 之后到配对 `)` 的参数原文（尊重嵌套括号、方括号、引号与转义）。
fn take_function_arg(cur: &mut Cursor) -> PResult<String> {
    let start = cur.pos;
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    while let Some(c) = cur.peek() {
        if let Some(q) = quote {
            if c == '\\' {
                cur.bump();
            } else if c == q {
                quote = None;
            }
            cur.bump();
            continue;
        }
        match c {
            '\\' => {
                cur.bump();
            }
            '"' | '\'' => quote = Some(c),
            '(' | '[' => depth += 1,
            ')' if depth == 0 => {
                let arg = cur.slice(start, cur.pos);
                cur.bump();
                return Ok(arg);
            }
            ')' | ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        cur.bump();
    }
    err("伪类参数缺少 `)`")
}

/// 按顶层逗号切分（不切括号、方括号、引号与转义内部）。
pub fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut start = 0usize;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if let Some(q) = quote {
            if c == '\\' {
                chars.next();
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '\\' => {
                chars.next();
            }
            '"' | '\'' => quote = Some(c),
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// 把 `:nth-child()` 参数拆成 `An+B` 与可选的 `of S`。`of` 两侧必须有空白。
fn split_nth_of(arg: &str) -> (&str, Option<&str>) {
    let lower = arg.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;
    while let Some(off) = lower[i..].find("of") {
        let pos = i + off;
        let before_ws = pos > 0 && is_ws(bytes[pos - 1] as char);
        let after_ws = bytes.get(pos + 2).is_some_and(|&b| is_ws(b as char));
        if before_ws && after_ws {
            return (&arg[..pos], Some(&arg[pos + 2..]));
        }
        i = pos + 2;
    }
    (arg, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn css(s: &str) -> PResult<Vec<Complex>> {
        parse_selector_list(s, &ParseOptions::default())
    }

    #[test]
    fn specificity_follows_blink() {
        let sp = |s: &str| css(s).unwrap()[0].specificity;
        use crate::ast::Specificity as S;
        assert_eq!(sp("div.a#b"), S(1, 1, 1));
        assert_eq!(sp(":is(#a, .b) p"), S(1, 0, 1));
        assert_eq!(sp(":where(#a) p"), S(0, 0, 1));
        assert_eq!(sp(":nth-child(2 of .a, #b)"), S(1, 1, 0));
        assert_eq!(sp("p::first-line"), S(0, 0, 2));
        assert_eq!(sp("p:not(.a, #b)"), S(1, 0, 1));
    }

    #[test]
    fn validity_matches_chrome() {
        assert!(css("a[href$='.pdf' i]").is_ok());
        assert!(css("a[href='x' s]").is_ok());
        assert!(css("a[href='x' q]").is_err());
        assert!(css(":is(p, ::before, ..bad)").is_ok());
        assert!(css(":not(p, ..bad)").is_err());
        assert!(css(":has(:has(p))").is_err());
        assert!(css(":has(> p, + q)").is_ok());
        assert!(css("p::before span").is_err());
        assert!(css("p::before:hover").is_ok());
        assert!(css("::-webkit-scrollbar").is_ok());
        assert!(css("::bogus").is_err());
        assert!(css(":visible").is_err());
        assert!(css("li:eq(0)").is_err());
        assert!(css("[data-x!=1]").is_err());
        assert!(css("ns|p").is_err());
        assert!(css("*|p").is_ok());
        assert!(css("p,").is_err());
        assert!(css(":lang(de-CH)").is_ok());
        assert!(css(":lang(de, fr)").is_err());
        assert!(css(":lang(\"*-CH\")").is_err());
        assert!(css(":dir(ltr)").is_ok());
    }

    #[test]
    fn nesting_desugars_to_is() {
        let parent = css(".card").unwrap();
        let opts = ParseOptions {
            nest_parent: Some(&parent),
            namespaces: &[],
        };
        let a = parse_selector_list("> p", &opts).unwrap();
        assert_eq!(a[0].parts.len(), 2);
        assert_eq!(a[0].parts[1].0, Combinator::Child);
        let b = parse_selector_list("&:hover", &opts).unwrap();
        assert_eq!(b[0].parts.len(), 1);
        let c = parse_selector_list("p", &opts).unwrap();
        assert_eq!(c[0].parts[1].0, Combinator::Descendant);
        assert_eq!(c[0].specificity, crate::ast::Specificity(0, 1, 1));
    }

    #[test]
    fn declared_namespace_prefix_parses_attribute_and_type_selectors() {
        let ns = [String::from("epub")];
        let opts = ParseOptions {
            nest_parent: None,
            namespaces: &ns,
        };
        let attr = parse_selector_list(r#"div[epub|type="chapter"]"#, &opts).unwrap();
        assert_eq!(attr[0].parts[0].1.attrs[0].name, "epub:type");
        assert_eq!(attr[0].parts[0].1.attrs[0].value, "chapter");
        let exists = parse_selector_list("[epub|type]", &opts).unwrap();
        assert_eq!(exists[0].parts[0].1.attrs[0].name, "epub:type");
        assert!(parse_selector_list("epub|section", &opts).is_ok());
        // 未声明前缀仍报错。
        assert!(parse_selector_list(r#"div[other|type="chapter"]"#, &opts).is_err());
        assert!(
            parse_selector_list(r#"div[epub|type="chapter"]"#, &ParseOptions::default()).is_err()
        );
        // 畸形双命名空间前缀必须拒绝；带前缀的 `|=` 语言连字符匹配仍应合法。
        assert!(parse_selector_list(r#"[*|epub|type="chapter"]"#, &opts).is_err());
        assert!(parse_selector_list(r#"[|epub|type="chapter"]"#, &opts).is_err());
        assert!(parse_selector_list(r#"[*|lang|="en"]"#, &opts).is_ok());
        assert!(parse_selector_list(r#"[|lang|="en"]"#, &opts).is_ok());
    }
}
