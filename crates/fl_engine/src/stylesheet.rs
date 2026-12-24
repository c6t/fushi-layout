//! 样式表结构解析（CSS Syntax 3 §5、CSS Nesting 1、CSS Cascade 5/6、CSS Conditional 3/5）。
//!
//! 把样式表文本拆成规则并登记到 [`StyleEngine`]：
//! - 顶层：`@charset`、`@import`（只能出现在其它规则之前，`@layer` 语句之后）、`@layer`
//!   语句与块、`@media`、`@supports`、`@container`、`@scope`、`@font-face`、`@property`、
//!   `@page`、`@keyframes`、`@counter-style`、`@font-feature-values`、样式规则；本引擎认识的
//!   at 规则只在 [`AT_RULES`] 登记一次，其余 at 规则忽略；
//! - CSS 嵌套：样式规则块里声明与嵌套规则可交错。对齐 Chrome 158 的 `CSSNestedDeclarations`：
//!   第一条嵌套规则之前的声明属于父规则本身，之后每一段连续声明各自成为一条与父规则同选择器、
//!   同特异性的规则，按出现顺序排在前面的嵌套规则之后；嵌套的 `@media` / `@supports` /
//!   `@container` / `@layer` / `@scope` 里直接写的声明同样按父选择器生效；
//! - 条件规则不在解析时求值（`@supports` 除外）：规则记下条件编号，级联时按环境判定。

use std::path::{Path, PathBuf};
use std::rc::Rc;

use fl_selectors::Complex;

use super::container_query::ContainerQuery;
use super::css_scope::{self, ScopeRule};
use super::media::MediaQueryList;
use super::selector_match::parse_rule_selectors;
use super::sheet_items::{at_name, declaration_parts, items, Item};
use super::{animation::keyframes, page_style};
use super::{
    find_matching_paren, font_shorthand, load_font_face_rule, resolve_local_path,
    split_top_level_ws, strip_css_comments, strip_prefix_ci, supports, Declaration, Origin,
    PageRule, StyleEngine,
};
use crate::counter_style::CounterStyleRule;
use crate::data_url::{is_data_url, is_remote_or_unsupported_scheme, parse_data_url};
use crate::dom::NodeId;
use crate::fonts::FontRegistry;

/// 本引擎认识的 at 规则。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AtRule {
    Charset,
    Import,
    Namespace,
    Layer,
    Media,
    Supports,
    Container,
    Scope,
    FontFace,
    Property,
    Page,
    Keyframes,
    CounterStyle,
    FontFeatureValues,
}

/// at 规则的唯一登记表：`(小写名, 种类, 对照快照的内联样式是否允许)`。
///
/// 级联按这张表分派；脚本快照（scripted.rs）的白名单取其中允许的项。快照只允许组织或
/// 条件化样式、本身不引入外部资源的规则（`@import` 会加载外部样式表，`@font-face` 另按锁定
/// 字体逐条校验）；规则内的 `url()` 仍由快照校验按锁定字体清单检查。
pub(crate) const AT_RULES: [(&str, AtRule, bool); 15] = [
    ("charset", AtRule::Charset, false),
    ("import", AtRule::Import, false),
    ("namespace", AtRule::Namespace, false),
    ("layer", AtRule::Layer, true),
    ("media", AtRule::Media, true),
    ("supports", AtRule::Supports, true),
    ("container", AtRule::Container, true),
    ("scope", AtRule::Scope, true),
    ("font-face", AtRule::FontFace, false),
    ("property", AtRule::Property, true),
    ("page", AtRule::Page, false),
    // CSS Animations 1 §4：`@keyframes` 与 `-webkit-` 别名。
    ("keyframes", AtRule::Keyframes, true),
    ("-webkit-keyframes", AtRule::Keyframes, true),
    ("counter-style", AtRule::CounterStyle, true),
    ("font-feature-values", AtRule::FontFeatureValues, false),
];

/// 按小写名查 at 规则；不认识的返回 `None`（整条规则忽略）。
pub(crate) fn at_rule(name: &str) -> Option<AtRule> {
    AT_RULES
        .iter()
        .find(|(n, _, _)| *n == name)
        .map(|&(_, kind, _)| kind)
}

/// 对照快照的内联样式允许的 at 规则名（不含 `@`）。
pub fn snapshot_at_rules() -> impl Iterator<Item = &'static str> {
    AT_RULES
        .iter()
        .filter(|(_, _, snapshot)| *snapshot)
        .map(|&(name, _, _)| name)
}

/// `@import` 的最大嵌套层数（防止循环或过深的导入）。
const MAX_IMPORT_DEPTH: usize = 16;
/// 一个文档里处理的 `@import` 规则总数上限（全部样式表、全部嵌套层合计）。环检测只挡住导入链上的
/// 重复，不同文件之间互相多次导入（每层导入同一张表两次）仍会按层数指数展开；Blink 按 URL 共享
/// `StyleSheetContents`，展开的代价不随导入次数增长，这里用总数上限给出同样有界的开销。
pub(super) const MAX_IMPORTS: usize = 256;
/// 规则块最大嵌套层数。
const MAX_NESTING: usize = 64;

/// 规则在级联时要满足的条件。
#[derive(Debug, Clone)]
pub(super) enum RuleCondition {
    Media(MediaQueryList),
    Container(ContainerQuery),
}

/// 解析一段规则时继承的上下文。
#[derive(Debug, Clone)]
pub(super) struct SheetCtx<'a> {
    pub(super) origin: Origin,
    /// 当前层 id（[`super::UNLAYERED`] 为不分层）。
    pub(super) layer: u32,
    /// 外层条件编号（`@media`、`@container`）。
    pub(super) conds: Vec<usize>,
    /// 外层 `@scope` 编号。
    pub(super) scope: Option<usize>,
    pub(super) css_dir: &'a Path,
    /// 样式表所属元素的父元素（无前导 `@scope` 的作用域根）。
    pub(super) implicit_scope_root: Option<NodeId>,
    /// 正在导入的文件链（检测循环导入）。
    pub(super) import_chain: Vec<PathBuf>,
    /// 当前样式表经 `@namespace <prefix> <string|url>;` 声明的命名空间前缀（CSS Namespaces 3）。
    pub(super) namespaces: Vec<String>,
    depth: usize,
}

impl<'a> SheetCtx<'a> {
    pub(super) fn new(origin: Origin, layer: u32, css_dir: &'a Path) -> Self {
        SheetCtx {
            origin,
            layer,
            conds: Vec::new(),
            scope: None,
            css_dir,
            implicit_scope_root: None,
            import_chain: Vec::new(),
            namespaces: Vec::new(),
            depth: 0,
        }
    }
}

/// 规则块的上下文：决定声明能否出现、样式规则的选择器怎么解析。
#[derive(Debug, Clone, Copy)]
enum Mode<'p> {
    /// 顶层或条件规则里的规则列表：不接受声明。
    RuleList,
    /// 样式规则体或其中的嵌套条件规则：声明按父选择器生效，样式规则相对父选择器解析。
    Nested(&'p [Complex]),
    /// `@scope` 体：声明等于 `:where(:scope)`，样式规则隐式加 `:where(:scope)` 前缀。
    Scoped,
}

/// 解析单条声明。非法（无冒号、属性名含空白、普通属性值为空）时为空。
///
/// CSS Fonts 4 §2.7：`font` 简写在解析期展开成长属性（同 Blink），长属性沿用简写的位置；
/// 含 `var()` 的简写是 pending-substitution 值，留到计算期代入后再展开（见 compute_node）。
fn declaration(text: &str) -> Vec<Declaration> {
    let Some((key, val, important)) = declaration_parts(text) else {
        return Vec::new();
    };
    let key = if key.starts_with("--") {
        key.to_owned()
    } else {
        key.to_ascii_lowercase()
    };
    // font-width 和旧名 font-stretch 必须在排序和回滚前归一为同一属性。
    let key = if key == "font-width" {
        "font-stretch".to_owned()
    } else {
        key
    };
    if font_shorthand::is_shorthand(&key) {
        if let Some(longhands) = font_shorthand::declarations(&key, val.trim()) {
            return longhands
                .into_iter()
                .map(|(k, v)| Declaration {
                    key: k.to_owned(),
                    value: v,
                    important,
                })
                .collect();
        }
    }
    vec![Declaration {
        key,
        value: val.trim().to_owned(),
        important,
    }]
}

/// 声明块里的全部声明（嵌套规则跳过）：内联 `style`、`@font-face`、`@property` 等用。
pub(super) fn declarations(body: &str) -> Vec<Declaration> {
    items(body, true)
        .into_iter()
        .flat_map(|it| match it {
            Item::Decl(d) => declaration(d),
            _ => Vec::new(),
        })
        .collect()
}

/// 取 `url(...)` 或字符串形式的地址。
fn import_url(token: &str) -> Option<String> {
    let t = token.trim();
    if let Some(inner) = strip_prefix_ci(t, "url(") {
        let close = find_matching_paren(inner)?;
        return Some(super::unquote(&inner[..close]).to_owned());
    }
    if (t.starts_with('"') && t.ends_with('"') || t.starts_with('\'') && t.ends_with('\''))
        && t.len() >= 2
    {
        return Some(t[1..t.len() - 1].to_owned());
    }
    None
}

/// 解析 `@namespace <prefix>? [ <string> | <url> ]`；有合法前缀时返回前缀名（默认命名空间返回 `None`）。
fn parse_namespace_prefix(prelude: &str) -> Option<String> {
    let tokens = split_top_level_ws(prelude.trim());
    if tokens.len() != 2 {
        return None;
    }
    let prefix = tokens[0].trim();
    if prefix.is_empty()
        || prefix.starts_with(['"', '\''])
        || prefix.contains([':', ';', '|', '(', ')', '[', ']'])
    {
        return None;
    }
    import_url(tokens[1])?;
    Some(prefix.to_owned())
}

/// 按 CSS Syntax 3 §3.2 识别外部样式表的 UTF-8 / UTF-16 LE / UTF-16 BE BOM 并解码。
fn decode_css_bytes(bytes: Vec<u8>) -> Option<String> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8(rest.to_vec()).ok();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let mut units = Vec::with_capacity(rest.len() / 2);
        let mut chunks = rest.chunks_exact(2);
        for pair in &mut chunks {
            units.push(u16::from_le_bytes([pair[0], pair[1]]));
        }
        let mut out: String = char::decode_utf16(units)
            .map(|r| r.unwrap_or('\u{FFFD}'))
            .collect();
        if !chunks.remainder().is_empty() {
            out.push('\u{FFFD}');
        }
        return Some(out);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let mut units = Vec::with_capacity(rest.len() / 2);
        let mut chunks = rest.chunks_exact(2);
        for pair in &mut chunks {
            units.push(u16::from_be_bytes([pair[0], pair[1]]));
        }
        let mut out: String = char::decode_utf16(units)
            .map(|r| r.unwrap_or('\u{FFFD}'))
            .collect();
        if !chunks.remainder().is_empty() {
            out.push('\u{FFFD}');
        }
        return Some(out);
    }
    String::from_utf8(bytes).ok()
}

impl StyleEngine {
    /// 按 `<link>` 的离线规则取样式表文本：`data:` 需为 `text/css`，远程地址视为加载失败，本地文件
    /// 相对 `base_dir` 解析并限定在资源根之下（[`crate::local_resource`]）。返回文本、它所在目录（解析
    /// 其中相对地址用）与本地文件的规范路径（`data:` 为 `None`）。同一文件按规范路径缓存，只读一次。
    pub(super) fn fetch_stylesheet(
        &mut self,
        href: &str,
        base_dir: &Path,
    ) -> Option<(Rc<str>, PathBuf, Option<PathBuf>)> {
        if is_data_url(href) {
            let data = parse_data_url(href)
                .map_err(|_| super::unsupported::resource_error())
                .ok()?;
            if data.media_type != "text/css" {
                super::unsupported::resource_error();
            }
            return (data.media_type == "text/css")
                .then(|| (Rc::from(data.decode_text()), base_dir.to_path_buf(), None));
        }
        if is_remote_or_unsupported_scheme(href) {
            super::unsupported::denied();
            return None;
        }
        let path = resolve_local_path(base_dir, href);
        let canonical = self
            .resource_root
            .key(&path, crate::local_resource::MAX_DOCUMENT_BYTES)?;
        let text = match self.sheet_cache.get(&canonical) {
            Some(cached) => cached.clone(),
            None => {
                let text = self
                    .resource_root
                    .bytes(
                        crate::local_resource::ResourceKind::Stylesheet,
                        &canonical,
                        crate::local_resource::MAX_DOCUMENT_BYTES,
                    )
                    .and_then(|bytes| {
                        decode_css_bytes(bytes).or_else(|| {
                            super::unsupported::resource_error();
                            None
                        })
                    })
                    .map(Rc::from);
                self.sheet_cache.insert(canonical.clone(), text.clone());
                text
            }
        }?;
        let dir = path.parent().unwrap_or(base_dir).to_path_buf();
        Some((text, dir, Some(canonical)))
    }

    /// 解析一整张样式表。
    pub(super) fn parse_sheet(&mut self, css: &str, ctx: &SheetCtx<'_>, fonts: &mut FontRegistry) {
        let css = css.strip_prefix('\u{FEFF}').unwrap_or(css);
        let cleaned = strip_css_comments(css);
        // CSS Namespaces 3 §3：`@namespace` 仅作用于声明它所在的单张样式表，不跨 `@import` 继承。
        let mut sheet_ctx = ctx.clone();
        sheet_ctx.namespaces.clear();
        let mut imports_allowed = true;
        let mut namespaces_allowed = true;
        for item in items(&cleaned, false) {
            if let Item::Statement(s) = item {
                let (name, rest) = at_name(s);
                match at_rule(&name) {
                    Some(AtRule::Charset) => continue,
                    Some(AtRule::Import) => {
                        if imports_allowed {
                            self.import(rest, &sheet_ctx, fonts);
                        }
                        continue;
                    }
                    Some(AtRule::Layer) => {
                        self.layer_statement(rest, sheet_ctx.layer);
                        continue;
                    }
                    // CSS Namespaces 3 §3：`@namespace` 只能在 `@import` 之后、其他常规规则之前。
                    Some(AtRule::Namespace) => {
                        imports_allowed = false;
                        if namespaces_allowed {
                            if let Some(prefix) = parse_namespace_prefix(rest) {
                                if !sheet_ctx.namespaces.contains(&prefix) {
                                    sheet_ctx.namespaces.push(prefix);
                                }
                            }
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            imports_allowed = false;
            namespaces_allowed = false;
            self.item(item, Mode::RuleList, &sheet_ctx, fonts);
        }
    }

    fn layer_statement(&mut self, names: &str, parent: u32) {
        for name in names.split(',') {
            let n = name.trim();
            if !n.is_empty() {
                self.layers.declare(parent, n);
            }
        }
    }

    fn import(&mut self, prelude: &str, ctx: &SheetCtx<'_>, fonts: &mut FontRegistry) {
        if ctx.depth >= MAX_IMPORT_DEPTH {
            return;
        }
        let tokens = split_top_level_ws(prelude);
        let Some(url) = tokens.first().and_then(|t| import_url(t)) else {
            return;
        };
        let mut rest = &tokens[1..];
        let mut layer = ctx.layer;
        if let Some(t) = rest.first() {
            if t.eq_ignore_ascii_case("layer") {
                layer = self.layers.anonymous(ctx.layer);
                rest = &rest[1..];
            } else if let Some(inner) =
                strip_prefix_ci(t, "layer(").and_then(|s| s.strip_suffix(')'))
            {
                let Some(id) = self.layers.declare(ctx.layer, inner) else {
                    return;
                };
                layer = id;
                rest = &rest[1..];
            }
        }
        if let Some(t) = rest.first() {
            if let Some(inner) = strip_prefix_ci(t, "supports(").and_then(|s| s.strip_suffix(')')) {
                // `supports()` 里可以是条件，也可以是单条声明。
                let ok = supports::enabled(inner) || supports::enabled(&format!("({inner})"));
                if !ok {
                    return;
                }
                rest = &rest[1..];
            }
        }
        let media = rest.join(" ");
        if self.imports_left == 0 {
            return;
        }
        self.imports_left -= 1;
        let Some((text, dir, canonical)) = self.fetch_stylesheet(&url, ctx.css_dir) else {
            return;
        };
        // 环检测按规范路径（已去掉 `?query` / `#fragment`、消去 `..` 与符号链接）：
        // `a.css?0` 与 `a.css?1` 是同一个文件。
        if canonical
            .as_ref()
            .is_some_and(|c| ctx.import_chain.contains(c))
        {
            return;
        }
        let mut sub = SheetCtx {
            layer,
            css_dir: &dir,
            depth: ctx.depth + 1,
            ..ctx.clone()
        };
        sub.import_chain.extend(canonical);
        if !media.trim().is_empty() {
            sub.conds
                .push(self.add_condition(RuleCondition::Media(MediaQueryList::parse(&media))));
        }
        self.parse_sheet(&text, &sub, fonts);
    }

    pub(super) fn add_condition(&mut self, c: RuleCondition) -> usize {
        self.conditions.push(c);
        self.conditions.len() - 1
    }

    /// 处理规则块里的一项。
    fn item(
        &mut self,
        item: Item<'_>,
        mode: Mode<'_>,
        ctx: &SheetCtx<'_>,
        fonts: &mut FontRegistry,
    ) {
        if ctx.depth > MAX_NESTING * 2 {
            return;
        }
        match item {
            Item::Decl(_) => {}
            Item::Statement(s) => {
                let (name, rest) = at_name(s);
                if ctx.origin == Origin::Author && at_rule(&name).is_none() {
                    super::unsupported::at_rule(&name);
                }
                if at_rule(&name) == Some(AtRule::Layer) {
                    self.layer_statement(rest, ctx.layer);
                }
            }
            Item::Block(prelude, body) => {
                if prelude.starts_with('@') {
                    self.at_block(prelude, body, mode, ctx, fonts);
                } else {
                    self.style_rule(prelude, body, mode, ctx, fonts);
                }
            }
        }
    }

    fn deeper<'a>(ctx: &SheetCtx<'a>) -> SheetCtx<'a> {
        SheetCtx {
            depth: ctx.depth + 1,
            ..ctx.clone()
        }
    }

    fn at_block(
        &mut self,
        prelude: &str,
        body: &str,
        mode: Mode<'_>,
        ctx: &SheetCtx<'_>,
        fonts: &mut FontRegistry,
    ) {
        let (name, rest) = at_name(prelude);
        let nested = matches!(mode, Mode::Nested(_));
        let Some(kind) = at_rule(&name) else {
            if ctx.origin == Origin::Author {
                super::unsupported::at_rule(&name);
            }
            // 本引擎不认识的 at 规则（`@starting-style`、`@position-try` 等）：整条忽略。
            return;
        };
        match kind {
            AtRule::Media => {
                let mut sub = Self::deeper(ctx);
                sub.conds
                    .push(self.add_condition(RuleCondition::Media(MediaQueryList::parse(rest))));
                self.body(body, mode, &sub, fonts);
            }
            AtRule::Supports if supports::enabled(rest) => {
                self.body(body, mode, &Self::deeper(ctx), fonts);
            }
            AtRule::Container => {
                let Some(q) = ContainerQuery::parse(rest) else {
                    return;
                };
                let mut sub = Self::deeper(ctx);
                sub.conds
                    .push(self.add_condition(RuleCondition::Container(q)));
                self.body(body, mode, &sub, fonts);
            }
            AtRule::Layer => {
                if rest.contains(',') {
                    return;
                }
                let id = if rest.is_empty() {
                    self.layers.anonymous(ctx.layer)
                } else {
                    match self.layers.declare(ctx.layer, rest) {
                        Some(id) => id,
                        None => return,
                    }
                };
                let mut sub = Self::deeper(ctx);
                sub.layer = id;
                self.body(body, mode, &sub, fonts);
            }
            AtRule::Scope => {
                let parent_sel = match mode {
                    Mode::Nested(p) => Some(p),
                    _ => None,
                };
                let Some(rule) = ScopeRule::parse(
                    rest,
                    parent_sel,
                    &ctx.namespaces,
                    ctx.implicit_scope_root,
                    ctx.scope,
                ) else {
                    return;
                };
                self.scopes.push(rule);
                let mut sub = Self::deeper(ctx);
                sub.scope = Some(self.scopes.len() - 1);
                self.body(body, Mode::Scoped, &sub, fonts);
            }
            AtRule::FontFace if !nested => load_font_face_rule(
                body,
                ctx.css_dir,
                &self.resource_root,
                &mut self.verified_dirs,
                fonts,
            ),
            AtRule::Property if !nested => self.registry.register(rest, body),
            AtRule::FontFeatureValues if !nested => fonts.add_feature_values(rest, body),
            AtRule::CounterStyle if !nested => self.counter_style_rule(rest, body, ctx),
            AtRule::Page if !nested => self.page_rule(rest, body, ctx),
            AtRule::Keyframes if !nested => {
                // CSS Animations 1 §4：名字非法的整条忽略。外层条件随规则记下，级联时判定。
                if let Some(name) = keyframes::parse_name(rest) {
                    self.keyframes
                        .push(keyframes::parse_body(name, ctx.conds.clone(), body));
                }
            }
            // 嵌套样式规则里不允许的规则，以及只能以语句形式出现的规则。
            _ => {}
        }
    }

    /// CSS Counter Styles 3 §3：名字非法或符号不满足 system 要求时整条规则无效；只认作者来源。
    fn counter_style_rule(&mut self, name: &str, body: &str, ctx: &SheetCtx<'_>) {
        if ctx.origin != Origin::Author {
            return;
        }
        let descriptors: Vec<(String, String)> = declarations(body)
            .into_iter()
            .map(|d| (d.key, d.value))
            .collect();
        if let Some(rule) = CounterStyleRule::parse(name, &descriptors) {
            self.counter_styles
                .push((ctx.conds.clone(), ctx.layer, rule));
        }
    }

    /// css-page-3 §2：选择器非法时整条规则无效；页边距盒是嵌套的 at 规则。
    fn page_rule(&mut self, prelude: &str, body: &str, ctx: &SheetCtx<'_>) {
        let Some(selectors) = page_style::parse_page_selectors(prelude) else {
            return;
        };
        let (top, nested) = page_style::split_page_body(body);
        let order = self.next_order;
        self.next_order += 1;
        self.page_rules.push(PageRule {
            conds: ctx.conds.clone(),
            selectors,
            origin: ctx.origin,
            layer: ctx.layer,
            order,
            decls: declarations(&top),
            margins: page_style::margin_rules(nested),
        });
    }

    /// 处理条件规则 / 层 / 作用域的块体：按所在上下文决定声明与样式规则的含义。
    fn body(&mut self, body: &str, mode: Mode<'_>, ctx: &SheetCtx<'_>, fonts: &mut FontRegistry) {
        match mode {
            Mode::RuleList => {
                for it in items(body, false) {
                    self.item(it, Mode::RuleList, ctx, fonts);
                }
            }
            Mode::Nested(parent) => self.nested_body(parent, body, ctx, fonts),
            Mode::Scoped => {
                let anchor = css_scope::bare_declarations_selector();
                let mut pending: Vec<Declaration> = Vec::new();
                for it in items(body, true) {
                    match it {
                        Item::Decl(d) => pending.extend(declaration(d)),
                        other => {
                            if !pending.is_empty() {
                                self.push_style_rule(
                                    anchor.clone(),
                                    std::mem::take(&mut pending),
                                    ctx,
                                );
                            }
                            self.item(other, Mode::Scoped, ctx, fonts);
                        }
                    }
                }
                if !pending.is_empty() {
                    self.push_style_rule(anchor, pending, ctx);
                }
            }
        }
    }

    fn style_rule(
        &mut self,
        prelude: &str,
        body: &str,
        mode: Mode<'_>,
        ctx: &SheetCtx<'_>,
        fonts: &mut FontRegistry,
    ) {
        // Selectors 4 §3.1：列表中任一选择器非法，整条规则失效（与 Blink 一致）。
        let list = match mode {
            Mode::RuleList => parse_rule_selectors(prelude, None, &ctx.namespaces),
            Mode::Nested(parent) => parse_rule_selectors(prelude, Some(parent), &ctx.namespaces),
            Mode::Scoped => css_scope::parse_scoped_selectors(prelude, &ctx.namespaces),
        };
        let Some(list) = list else {
            if ctx.origin == Origin::Author {
                super::unsupported::rejected_selector();
            }
            return;
        };
        self.nested_body(&list, body, &Self::deeper(ctx), fonts);
    }

    /// 样式规则体（或其中嵌套条件规则的块体）：声明与嵌套规则交错时，每段连续声明各自成规则。
    fn nested_body(
        &mut self,
        parent: &[Complex],
        body: &str,
        ctx: &SheetCtx<'_>,
        fonts: &mut FontRegistry,
    ) {
        let mut pending: Vec<Declaration> = Vec::new();
        for it in items(body, true) {
            match it {
                Item::Decl(d) => pending.extend(declaration(d)),
                other => {
                    if !pending.is_empty() {
                        self.push_style_rule(parent.to_vec(), std::mem::take(&mut pending), ctx);
                    }
                    self.item(other, Mode::Nested(parent), ctx, fonts);
                }
            }
        }
        if !pending.is_empty() {
            self.push_style_rule(parent.to_vec(), pending, ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 在临时目录里写好样式表文件，返回目录。
    fn sheet_dir(name: &str, files: &[(&str, String)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fl_import_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (file, text) in files {
            std::fs::write(dir.join(file), text).unwrap();
        }
        dir
    }

    fn load(dir: &Path, html: &str) -> StyleEngine {
        let dom = crate::dom::DomTree::parse(html);
        crate::style::load_document_styles(&dom, dir, None, &mut FontRegistry::new()).unwrap()
    }

    /// 环检测按规范路径：`a.css?0` … `a.css?15` 都是 a.css 本身，不会按 16! 展开。
    #[test]
    fn import_cycles_ignore_query_and_fragment() {
        let imports: String = (0..16)
            .map(|i| format!("@import \"a.css?{i}#f\";"))
            .collect();
        let dir = sheet_dir(
            "cycle",
            &[("a.css", format!("{imports} p {{ width: 1px }}"))],
        );
        let ua = load(&dir, "<p></p>").rules.len();
        let engine = load(&dir, "<link rel=stylesheet href='a.css'><p></p>");
        // 链接的 a.css 一份规则；16 条 @import 都指回自己，全部判为环。
        assert_eq!(engine.rules.len(), ua + 1);
        assert_eq!(engine.imports_left, MAX_IMPORTS - 16);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 不同文件之间每层导入两次会按层数指数展开：全文档的导入总数有上限，同一文件只读一次。
    #[test]
    fn repeated_imports_are_bounded_per_document() {
        let mut files = Vec::new();
        for level in 0..14 {
            let next = format!("s{}.css", level + 1);
            files.push((
                format!("s{level}.css"),
                format!("@import \"{next}\"; @import \"{next}\"; p {{ width: {level}px }}"),
            ));
        }
        files.push(("s14.css".to_owned(), "p { width: 99px }".to_owned()));
        let refs: Vec<(&str, String)> =
            files.iter().map(|(n, t)| (n.as_str(), t.clone())).collect();
        let dir = sheet_dir("fanout", &refs);
        let ua = load(&dir, "<p></p>").rules.len();
        let engine = load(&dir, "<link rel=stylesheet href='s0.css'><p></p>");
        assert_eq!(engine.imports_left, 0);
        // 不设上限时是 2^15 − 1 张表；上限之内最多 MAX_IMPORTS + 1 张。
        assert!(engine.rules.len() - ua <= MAX_IMPORTS + 1);
        assert_eq!(engine.sheet_cache.len(), 15, "每个文件只读一次");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `<link>` 与 `@import` 限定在资源根之下：`../` 逃出根目录、绝对路径的样式表不加载。
    #[test]
    fn stylesheets_outside_the_resource_root_are_not_loaded() {
        let dir = sheet_dir("root", &[("outside.css", "p { width: 5px }".to_owned())]);
        std::fs::create_dir_all(dir.join("root")).unwrap();
        std::fs::write(dir.join("root/in.css"), "p { width: 3px }").unwrap();
        let outside = dir.join("outside.css");
        let root = dir.join("root");
        let ua = load(&root, "<p></p>").rules.len();
        let engine = load(&root, "<link rel=stylesheet href='in.css'><p></p>");
        assert_eq!(engine.rules.len(), ua + 1);
        for href in [
            "../outside.css".to_owned(),
            outside.to_string_lossy().into_owned(),
        ] {
            let html = format!(
                "<link rel=stylesheet href='{href}'><style>@import '{href}';</style><p></p>"
            );
            assert_eq!(load(&root, &html).rules.len(), ua, "{href}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn items_split_declarations_and_nested_rules() {
        let body = "color: red; & .a { x: 1 } --v: {a;b}; @media (x) { y: 2 } width: 1px";
        let its = items(body, true);
        assert_eq!(
            its,
            vec![
                Item::Decl("color: red"),
                Item::Block("& .a", "x: 1"),
                Item::Decl("--v: {a;b}"),
                Item::Block("@media (x)", "y: 2"),
                Item::Decl("width: 1px"),
            ]
        );
        let top = items(
            "@import 'a.css'; @layer a, b; a { } junk; b { c: d }",
            false,
        );
        assert_eq!(
            top,
            vec![
                Item::Statement("@import 'a.css'"),
                Item::Statement("@layer a, b"),
                Item::Block("a", ""),
                Item::Block("junk; b", "c: d"),
            ]
        );
    }

    #[test]
    fn declarations_skip_nested_blocks_and_keep_empty_custom_values() {
        let d =
            declarations("color: red; .x { color: blue; } --e:; margin:; width: 2px !important");
        let keys: Vec<(&str, &str, bool)> = d
            .iter()
            .map(|d| (d.key.as_str(), d.value.as_str(), d.important))
            .collect();
        assert_eq!(
            keys,
            vec![
                ("color", "red", false),
                ("--e", "", false),
                ("width", "2px", true)
            ]
        );
    }

    /// 端到端：解析文档样式并取各 `id` 元素的计算宽度（px；`auto` 记为 -1）。
    fn widths(html: &str, ids: &[&str]) -> Vec<f64> {
        use crate::dom::DomTree;
        use crate::style::{load_document_styles, LengthOrAuto};
        let dom = DomTree::parse(html);
        let styles = load_document_styles(&dom, Path::new("."), None, &mut FontRegistry::new())
            .unwrap()
            .compute_tree_with_viewport(&dom, 800.0, 600.0);
        ids.iter()
            .map(|want| {
                let id = styles
                    .keys()
                    .copied()
                    .find(|&n| dom.attr(n, "id") == Some(want))
                    .unwrap();
                match styles[&id].width {
                    LengthOrAuto::Px(v) => v,
                    _ => -1.,
                }
            })
            .collect()
    }

    #[test]
    fn nested_declarations_keep_source_order() {
        let w = widths(
            r#"<style>
            .d { & { width: 70px; } width: 80px; }
            .e { width: 1px; @media (min-width: 1px) { width: 90px; } }
            .g { width: 120px; @layer x { width: 5px; } }
            .p { width: 1px; > .c { width: 30px; } }
            </style>
            <div class="d" id="d"></div><div class="e" id="e"></div><div class="g" id="g"></div>
            <div class="p"><div class="c" id="c"></div></div>"#,
            &["d", "e", "g", "c"],
        );
        assert_eq!(w, vec![80., 90., 120., 30.]);
    }

    #[test]
    fn layers_scope_and_revert() {
        let w = widths(
            r#"<style>
            @layer base, theme;
            @layer base { #a { width: 10px; } }
            @layer base.reset { #a { width: 99px; } }
            @layer base { #b { width: 50px; } }
            @layer theme { #b { width: 99px; width: revert-layer; } }
            @scope (.card) to (.content) { .t { width: 20px; } }
            @scope (.card) { div.p.p { width: 99px; } }
            @scope (.alt) { .p { width: 30px; } }
            </style>
            <div id="a"></div><div id="b"></div>
            <div class="card"><div class="t" id="in"></div>
              <div class="content"><div class="t" id="out"></div></div>
              <div class="alt"><div class="p" id="p"></div></div></div>"#,
            &["a", "b", "in", "out", "p"],
        );
        // 特异性先于作用域接近度（CfT 158 对 scope-proximity.html 的实测：`div.p.p` 胜，999px）。
        assert_eq!(w, vec![10., 50., 20., -1., 99.]);
    }

    #[test]
    fn media_supports_and_vars() {
        let w = widths(
            r#"<style>
            @media (400px <= width < 801px) { #m { width: 10px; } }
            @media not (bogus: 1) { #u { width: 99px; } }
            @supports (float: none) and (not (width: banana)) { #s { width: 20px; } }
            #v { width: 99px; width: var(--missing); }
            #c { --a: var(--b, 1px); --b: var(--a, 2px); width: var(--a, 40px); }
            </style>
            <div id="m"></div><div id="u"></div><div id="s"></div><div id="v"></div><div id="c"></div>"#,
            &["m", "u", "s", "v", "c"],
        );
        assert_eq!(w, vec![10., -1., 20., -1., 40.]);
    }

    #[test]
    fn property_registration_controls_inheritance() {
        let w = widths(
            r#"<style>
            @property --n { syntax: "<length>"; inherits: false; initial-value: 15px; }
            @property --s { syntax: "<length>"; inherits: true; initial-value: 0px; }
            .p { --n: 99px; font-size: 20px; --s: 2em; }
            .p > div { font-size: 10px; }
            #n { width: var(--n); }
            #s { width: var(--s); }
            </style>
            <div class="p"><div id="n"></div><div id="s"></div></div>"#,
            &["n", "s"],
        );
        assert_eq!(w, vec![15., 40.]);
    }

    #[test]
    fn namespace_prefix_matches_epub_type_and_respects_media() {
        let w = widths(
            r#"<style>
            @namespace epub "http://www.idpf.org/2007/ops";
            div[epub|type="chapter"] { width: 120px; }
            @media (min-width: 100px) {
                div[epub|type="cover"] { width: 88px; }
            }
            /* 未声明前缀的规则必须按规范丢弃 */
            div[unknown|type="chapter"] { width: 999px; }
            </style>
            <div id="ch" epub:type="chapter"></div>
            <div id="cv" epub:type="cover"></div>
            <div id="ot" epub:type="notes"></div>"#,
            &["ch", "cv", "ot"],
        );
        assert_eq!(w, vec![120., 88., -1.]);
    }
}
