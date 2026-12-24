//! `@supports`（CSS Conditional Rules 3/4/5，对齐 Blink `CSSSupportsParser`，Chrome 158）。
//!
//! - 条件语法：`not X`、`X and Y …`、`X or Y …`（同层不能混用）、括号嵌套；
//! - `(property: value)`：判定「本引擎能否解析这条声明」。不维护属性白名单，而是把声明
//!   实际交给级联用的 [`apply_declaration`](super::apply_declaration) 去应用：属性名不被任何
//!   分类认领则不支持；被认领时，再看它能否改变两份不同的基准样式（初始样式与一份
//!   扰动样式）——合法值至少会让其中一份发生变化，解析失败的值两份都不变；有专门解析器的
//!   属性（颜色、`color-scheme`、字体特性、字体匹配、`text-orientation` 等，见 `claimed`）
//!   由该解析器直接裁定，取值等于初始值时扰动比较观察不到；
//! - CSS 全局关键字、含 `var()` 的值：属性已知即为真（与 Blink 一致，`var()` 在解析期不校验）；
//!   自定义属性 `--x: 任意` 恒真；
//! - `selector(<complex-selector>)`：本引擎的选择器解析器是否接受；
//! - `font-tech()` / `font-format()`：本引擎的字体管线能否使用；
//! - 其余函数与无法识别的括号内容是 `<general-enclosed>`，求值为假（二值逻辑，`not` 后为真）。

use super::query_cond::{function_parts, paren_inner, parse_tokens, Cond};
use super::selector_match::selector_supported;
use super::{
    apply_declaration, is_supported_font_format, split_top_level_ws, strip_important,
    ComputedStyle, LineHeight, INITIAL_FONT_SIZE_PX,
};
use crate::css_math::LengthContext;

/// 条件是否成立（语法错误时为假，整个 `@supports` 块不生效）。
pub(crate) fn enabled(input: &str) -> bool {
    let tokens = split_top_level_ws(input.trim());
    let Some(cond) = parse_tokens(&tokens, true, &mut leaf, 0) else {
        return false;
    };
    eval(&cond)
}

/// 二值求值：general-enclosed 为假。
fn eval(c: &Cond<bool>) -> bool {
    match c {
        Cond::Leaf(b) => *b,
        Cond::Not(c) => !eval(c),
        Cond::And(v) => v.iter().all(eval),
        Cond::Or(v) => v.iter().any(eval),
        Cond::Unknown => false,
    }
}

fn leaf(token: &str) -> Option<Option<bool>> {
    if let Some((name, arg)) = function_parts(token) {
        return Some(Some(match name.as_str() {
            "selector" => !arg.trim().is_empty() && selector_supported(arg.trim()),
            "font-tech" => font_tech_supported(arg),
            "font-format" => font_format_supported(arg),
            _ => false,
        }));
    }
    let inner = paren_inner(token)?;
    let Some(colon) = super::find_top_level_byte(inner, b':') else {
        return Some(None);
    };
    let name = inner[..colon].trim();
    let value = inner[colon + 1..].trim();
    if name.is_empty() || name.contains(char::is_whitespace) {
        return Some(None);
    }
    Some(Some(declaration_supported(name, value)))
}

/// `font-format(<ident>)`：与 `@font-face src` 的 `format()` 用同一张表。
fn font_format_supported(arg: &str) -> bool {
    let a = arg.trim();
    // 只接受标识符（不接受字符串），与 Blink 一致。
    !a.is_empty()
        && !a.starts_with(['"', '\''])
        && !a.contains("-variations")
        && is_supported_font_format(a)
}

/// `font-tech(<ident>)`：rustybuzz 处理 OpenType / AAT 排版特性与可变字体；本引擎不渲染彩色字形表、
/// 不支持 Graphite 与增量加载。
fn font_tech_supported(arg: &str) -> bool {
    matches!(
        arg.trim().to_ascii_lowercase().as_str(),
        "features-opentype" | "features-aat" | "variations"
    )
}

/// 扰动基准：为本引擎已认领的属性给出偏离初始值的取值。只用来让「等于初始值的合法值」也能
/// 被观察到改变，不决定任何声明是否合法；缺项只会让与初始值相同的合法值被误判为不支持。
const PROBE_CSS: &str = "display: flex; float: left; clear: both; position: relative; \
box-sizing: border-box; width: 1px; height: 1px; min-width: 1px; min-height: 1px; \
max-width: 1px; max-height: 1px; margin: 1px; padding: 1px; border: 1px solid red; \
border-radius: 1px; border-collapse: collapse; border-spacing: 1px; caption-side: bottom; \
color: red; background-color: red; background-image: linear-gradient(red, blue); \
font-family: probe; font-size: 1px; font-style: italic; font-weight: 100; \
font-synthesis: none; font-size-adjust: 1; font-variation-settings: 'wght' 1; \
line-height: 1px; letter-spacing: 1px; word-spacing: 1px; text-indent: 1px; \
text-align: right; text-align-last: right; text-transform: uppercase; white-space: pre; \
text-wrap-mode: nowrap; word-break: break-all; line-break: anywhere; overflow-wrap: anywhere; \
hyphens: none; -webkit-hyphens: none; vertical-align: top; direction: rtl; \
writing-mode: vertical-rl; text-combine-upright: all; text-orientation: upright; \
text-decoration: underline wavy red 3px; text-underline-offset: 1px; text-underline-position: under; \
text-decoration-skip-ink: none; text-emphasis-style: dot; text-emphasis-color: red; text-emphasis-position: under left; \
text-spacing-trim: space-all; ruby-align: center; ruby-position: under; ruby-overhang: none; \
hanging-punctuation: first allow-end; line-grid: create; line-snap: baseline; \
hyphenate-limit-lines: 2; hyphenate-limit-last: always; text-justify: inter-word; \
list-style: square inside; counter-reset: probe; counter-increment: probe; counter-set: probe; \
flex-direction: column; flex-wrap: wrap; justify-content: center; align-items: center; \
align-self: center; flex-grow: 1; flex-shrink: 0; flex-basis: 1px; order: 1; row-gap: 1px; \
column-gap: 1px; gap: 1px; column-count: 2; column-width: 1px; column-fill: auto; \
break-inside: avoid; grid-template-columns: 1px; \
opacity: 0.5; overflow: hidden; object-fit: contain; outline: 1px solid red; \
box-shadow: 1px 1px red; text-shadow: 1px 1px red; filter: invert(1); \
transform: rotate(1deg); transform-origin: 0 0; translate: 1px; rotate: 1deg; scale: 2; \
z-index: 1; top: 1px; right: 1px; bottom: 1px; left: 1px; widows: 3; orphans: 3; \
container-type: size; container-name: probe; color-scheme: dark; appearance: none; \
-webkit-text-fill-color: red; fill: red; stroke: red; content: 'x'";

/// `text-underline-position` 取值校验（与 `decoration::underline_position` 同语法）：
/// `auto | [ from-font | under ] || [ left | right ]`。
fn is_underline_position(lower: &str) -> bool {
    if lower == "auto" {
        return true;
    }
    let (mut block, mut side) = (false, false);
    for token in lower.split_ascii_whitespace() {
        match token {
            "under" | "from-font" if !block => block = true,
            "left" | "right" if !side => side = true,
            _ => return false,
        }
    }
    block || side
}

/// 由专门解析器认领的属性：值由该解析器裁定（包括与初始值相同、扰动比较观察不到的合法值）。
/// 返回 `None` 表示不认领，交给扰动比较。`lower` 已小写，`raw` 保留原大小写（特性标签区分大小写）。
fn claimed(name: &str, raw: &str, lower: &str) -> Option<bool> {
    if fl_script::scroll_view::boundary::axes(name, false).is_some() {
        return Some(fl_script::scroll_view::boundary::parse(name, lower).is_some());
    }
    if let Some(ok) = super::pointer_input::supports(name, lower) {
        return Some(ok);
    }
    Some(match name {
        // 这些属性在级联第一遍求值，不经过 apply_declaration 的通用分派。
        "font-size" => {
            super::font_size::Keyword::parse(raw).is_some()
                || super::parse_font_size(raw, INITIAL_FONT_SIZE_PX, probe_ctx()).is_some()
        }
        "writing-mode" | "-epub-writing-mode" | "-webkit-writing-mode" => {
            crate::writing_modes::parse_writing_mode(raw).is_some()
        }
        "direction" => matches!(lower, "rtl" | "ltr"),
        "content" => super::generated::supported(raw),
        "list-style" | "list-style-image" | "list-style-type" | "list-style-position" => {
            super::list_style::supported(name, raw, probe_ctx())
        }
        "user-select" | "-webkit-user-select" => super::UserSelect::parse(lower).is_some(),
        "pointer-events" => matches!(lower, "auto" | "none"),
        "color" | "background-color" => super::css_colors::is_color(lower),
        "border-color" => {
            let parts = super::split_top_level_ws(lower);
            (1..=4).contains(&parts.len()) && parts.into_iter().all(super::css_colors::is_color)
        }
        "accent-color" => lower == "auto" || super::css_colors::is_color(lower),
        "color-scheme" => super::color_scheme::parse(lower).is_some(),
        "forced-color-adjust" => matches!(lower, "auto" | "none" | "preserve-parent-color"),
        "table-layout" => matches!(lower, "auto" | "fixed"),
        "column-span" | "-webkit-column-span" => matches!(lower, "none" | "all"),
        "text-orientation"
        | "-epub-text-orientation"
        | "-webkit-text-orientation"
        | "unicode-bidi" => {
            return crate::writing_modes::supports(name, lower);
        }
        "line-break" | "-epub-line-break" | "-webkit-line-break" => {
            matches!(lower, "auto" | "loose" | "normal" | "strict" | "anywhere")
        }
        "word-break" | "-epub-word-break" | "-webkit-word-break" => {
            matches!(lower, "normal" | "break-all" | "keep-all" | "break-word")
        }
        "hyphens" | "-webkit-hyphens" | "-epub-hyphens" => {
            matches!(lower, "none" | "manual" | "auto")
        }
        "text-align-last" | "-epub-text-align-last" | "-webkit-text-align-last" => matches!(
            lower,
            "auto" | "start" | "end" | "left" | "right" | "center" | "justify"
        ),
        "text-underline-position"
        | "-epub-text-underline-position"
        | "-webkit-text-underline-position" => is_underline_position(lower),
        "text-combine-upright"
        | "-epub-text-combine-horizontal"
        | "-webkit-text-combine-upright" => super::parse_text_combine_upright(lower).is_some(),
        "-epub-text-combine" | "-webkit-text-combine" => {
            matches!(lower, "none" | "horizontal")
        }
        "ruby-position" | "-epub-ruby-position" | "-webkit-ruby-position" => {
            super::parse_ruby_position(lower).is_some()
        }
        "text-transform" => matches!(
            lower,
            "none"
                | "uppercase"
                | "lowercase"
                | "capitalize"
                | "full-width"
                | "-epub-fullwidth"
                | "full-size-kana"
        ),
        // CSS Text 4 中日文间距属性与 `text-spacing` 简写。
        "text-spacing" => super::parse_text_spacing_shorthand(lower).is_some(),
        "text-spacing-trim" => {
            matches!(lower, "normal" | "space-all" | "space-first" | "trim-start")
        }
        "text-autospace" => matches!(lower, "normal" | "no-autospace"),
        "text-justify" => matches!(
            lower,
            "auto"
                | "none"
                | "inter-word"
                | "inter-character"
                | "inter-ideograph"
                | "distribute"
                | "kashida"
        ),
        "hanging-punctuation" => super::HangingPunctuation::parse(raw).is_some(),
        "line-grid" => super::LineGrid::parse(raw).is_some(),
        "line-snap" => matches!(lower, "none" | "baseline" | "contain"),
        "appearance" | "-webkit-appearance" | "text-size-adjust" | "-webkit-text-size-adjust" => {
            return super::presentation::supports(name, lower)
        }
        "font-size-adjust" => super::FontSizeAdjust::parse(raw).is_some(),
        "-fl-font-harmonize" => matches!(lower, "none" | "auto"),
        "-fl-punctuation-style" => matches!(lower, "normal" | "kaiming" | "fullwidth"),
        "hyphenate-limit-lines" => super::hyphenate_style::parse_limit_lines(lower).is_some(),
        "hyphenate-limit-last" => super::hyphenate_style::parse_limit_last(lower).is_some(),
        // font-kerning、font-variant-*、font-feature-settings 等由 font_features 模块解析；
        // 其余字体匹配负责的属性交给 font_match；两个模块认领的属性名互不相交。
        other => {
            return crate::font_features::supports(other, raw)
                .or_else(|| crate::fonts::font_match::supports(other, lower));
        }
    })
}

/// 声明能否被本引擎解析。
pub(super) fn declaration_supported(name: &str, raw_value: &str) -> bool {
    if name.starts_with("--") {
        return true;
    }
    let lower_name = name.to_ascii_lowercase();
    // 着重号 8 个 `-epub-*` / `-webkit-*` 前缀别名归一化后走同一套扰动探测。
    let name = match lower_name.as_str() {
        "-epub-text-emphasis" | "-webkit-text-emphasis" => "text-emphasis",
        "-epub-text-emphasis-style" | "-webkit-text-emphasis-style" => "text-emphasis-style",
        "-epub-text-emphasis-color" | "-webkit-text-emphasis-color" => "text-emphasis-color",
        "-epub-text-emphasis-position" | "-webkit-text-emphasis-position" => {
            "text-emphasis-position"
        }
        other => other,
    };
    let (value, _) = strip_important(raw_value);
    let value = value.trim();
    if value.is_empty() {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    if let Some(ok) = fl_script::transition::supports(name, value) {
        return ok;
    }
    let global = matches!(
        lower.as_str(),
        "initial" | "inherit" | "unset" | "revert" | "revert-layer"
    ) || super::first_var(value).is_some();
    if let Some(ok) = claimed(name, value, &lower) {
        // 属性已认领：全局关键字与 var() 恒真（var() 在解析期不校验）。
        return ok || global;
    }
    let (base, probe) = bases();
    let ctx = probe_ctx();
    let mut scratch = base.clone();
    if !apply_declaration(&mut scratch, &base, name, value, ctx) {
        return false;
    }
    if global {
        return true;
    }
    if format!("{scratch:?}") != format!("{base:?}") {
        return true;
    }
    let mut scratch = probe.clone();
    apply_declaration(&mut scratch, &base, name, value, ctx);
    format!("{scratch:?}") != format!("{probe:?}")
}

pub(super) fn probe_ctx() -> LengthContext {
    LengthContext {
        em: INITIAL_FONT_SIZE_PX,
        root_fs: INITIAL_FONT_SIZE_PX,
        viewport_w: 800.,
        viewport_h: 600.,
        percent_base: None,
    }
}

/// 初始样式与扰动样式。
fn bases() -> (ComputedStyle, ComputedStyle) {
    let base = ComputedStyle::root_default(INITIAL_FONT_SIZE_PX, LineHeight::Normal);
    let mut probe = base.clone();
    for decl in super::parse_declarations(PROBE_CSS) {
        apply_declaration(&mut probe, &base, &decl.key, &decl.value, probe_ctx());
    }
    (base, probe)
}

#[cfg(test)]
mod tests {
    use super::{declaration_supported, enabled};

    #[test]
    fn transition_lists_use_the_script_grammar() {
        for value in [
            "transition: opacity 240ms ease-out, transform .3s cubic-bezier(.22, 1, .36, 1)",
            "transition: opacity .1s -20ms allow-discrete",
            "-webkit-transition: opacity 2s",
            "transition-property: all, --accent, opacity",
            "transition-duration: calc(1s / 2 - 50ms), 1e2ms",
            "transition-delay: -200ms, 0s",
            "transition-timing-function: linear(0, 1 30% 60%, 0), steps(2, jump-none)",
            "transition-behavior: normal, allow-discrete",
            "transition: none !important",
        ] {
            assert!(enabled(&format!("({value})")), "{value}");
        }
        for value in [
            "transition: opacity 200ms, none",
            "transition: transform -1s",
            "transition: opacity 0",
            "transition: opacity 1s 2s 3s",
            "transition: opacity 1.s",
            "transition: opacity cubic-bezier(1.1, 0, 0, 1)",
            "transition-property: opacity, default",
            "transition-duration: 4s, -2s",
            "transition-duration: 1e308s",
            "transition-timing-function: steps(1, jump-none)",
            "transition-timing-function: steps(2.0)",
            "transition-timing-function: linear(1 20% 60%)",
            "transition-behavior: normal allow-discrete",
            "-webkit-transition-behavior: normal",
            "transition-invented: initial",
        ] {
            assert!(!enabled(&format!("({value})")), "{value}");
        }
    }

    #[test]
    fn conditions() {
        assert!(enabled(
            "(font-size: 16px) and (direction: rtl) and (writing-mode: vertical-rl)"
        ));
        assert!(!enabled("(font-size: impossible)"));
        assert!(enabled("(display: flex) and (not (color: not-a-color))"));
        assert!(enabled("(display: grid) and (display: inline-grid)"));
        assert!(enabled("(display: grid) or (font-kerning: auto)"));
        assert!(!enabled(
            "(display: flex) or (display: flex) and (display: flex)"
        ));
        assert!(!enabled("(display: flex) and"));
        assert!(!enabled("not nonsense"));
        assert!(enabled("(font-kerning: none)"));
        assert!(enabled("(font-variant-caps: all-small-caps)"));
        assert!(enabled("(font-feature-settings: \"liga\" 0)"));
        assert!(!enabled("(font-feature-settings: \"lig\")"));
        assert!(!enabled("(font-kerning: bogus)"));
        assert!(!enabled("(bogus: bogus)"));
        assert!(enabled("(color: color-mix(in oklch, currentColor, red))"));
        assert!(enabled(
            "(color: oklch(70% 0.1 200)) and (accent-color: auto)"
        ));
        assert!(enabled("(color-scheme: light dark)"));
        assert!(!enabled("(color: oklch(70% 0.1 200%))"));
        assert!(enabled("(font-kerning: auto)"));
    }

    #[test]
    fn generated_content_uses_the_same_grammar_in_queries_and_declarations() {
        for value in [
            r#"attr(data-label raw-string, "空") / counter(item)"#,
            r#"a\74 tr(data\2d label) " " counters(part, ".")"#,
            r#"open-quote '词' close-quote / '读音'"#,
            "linear-gradient(to right, red, blue)",
            r#"image-set('low.png' 1x,linear-gradient(red,blue) 2x)"#,
            "none",
            "normal",
            "var(--word)",
        ] {
            assert!(declaration_supported("content", value), "{value}");
            assert!(enabled(&format!("(content: {value})")), "{value}");
        }
        for value in [
            "attr()",
            "attr(data-x unknown)",
            "attr(name, one, two)",
            "counter(none)",
            "counter(123)",
            "counters(a)",
            "'x' /",
            "'x' / url(secret.png)",
            "'x' / open-quote",
            "'x' / 'alt' / 'extra'",
            "url(a) unknown()",
            "linear-gradient(red)",
        ] {
            assert!(!declaration_supported("content", value), "{value}");
            assert!(!enabled(&format!("(content: {value})")), "{value}");
        }
    }

    #[test]
    fn list_shorthand_resolves_none_and_rejects_conflicting_parts() {
        for value in [
            "none",
            "circle none inside",
            "inside none none",
            "none url(a)",
            "outside image-set(url(a) 2x,linear-gradient(red,blue) 1x)",
            "'a b'",
        ] {
            assert!(declaration_supported("list-style", value), "{value}");
        }
        for value in [
            "inside outside",
            "none none disc",
            "disc circle",
            "url(a) url(b)",
            "none url(a) square",
            "linear-gradient(red)",
        ] {
            assert!(!declaration_supported("list-style", value), "{value}");
        }
    }

    #[test]
    fn values_equal_to_initial_are_still_supported() {
        assert!(enabled("(display: block)"));
        assert!(enabled("(display: inline)"));
        assert!(enabled("(float: none)"));
        assert!(enabled("(margin: 0)"));
        assert!(!enabled("(width: banana)"));
        assert!(!enabled("(color: 12px)"));
    }

    #[test]
    fn keywords_vars_and_custom_properties() {
        assert!(enabled("(color: inherit)"));
        assert!(enabled("(width: var(--x))"));
        assert!(enabled("(--anything: {} [] 1)"));
        assert!(!enabled("(not-a-property: inherit)"));
        assert!(enabled("(color: red !important)"));
    }

    #[test]
    fn interaction_keywords_require_recognized_values() {
        for property in ["user-select", "-webkit-user-select"] {
            for value in ["auto", "none", "text", "all", "inherit", "initial", "unset"] {
                assert!(enabled(&format!("({property}: {value})")));
            }
            assert!(!enabled(&format!("({property}: nonsense)")));
        }
        assert!(enabled("(pointer-events: none)"));
        assert!(enabled("(pointer-events: auto)"));
        assert!(!enabled("(pointer-events: nonsense)"));
    }

    #[test]
    fn functions_and_general_enclosed() {
        assert!(enabled("selector(a > b)"));
        assert!(enabled("selector(:has(> img))"));
        assert!(!enabled("selector(a >>> b)"));
        assert!(enabled("not selector(:nonsense)"));
        assert!(enabled("font-format(woff2)"));
        assert!(!enabled("font-format(embedded-opentype)"));
        assert!(enabled("font-tech(variations)"));
        assert!(!enabled("font-tech(color-COLRv1)"));
        assert!(!enabled("unknown(1)"));
        assert!(enabled("not unknown(1)"));
        assert!(enabled("not (foo bar baz)"));
    }

    #[test]
    fn text4_and_line_grid_supports_queries() {
        assert!(enabled("(hanging-punctuation: none)"));
        assert!(enabled("(hanging-punctuation: first allow-end last)"));
        assert!(enabled("(hanging-punctuation: force-end)"));
        assert!(enabled("(hanging-punctuation: inherit)"));
        assert!(!enabled("(hanging-punctuation: allow-end force-end)"));
        assert!(!enabled("(hanging-punctuation: first first)"));
        assert!(!enabled("(hanging-punctuation: bogus)"));

        assert!(enabled("(line-grid: match-parent)"));
        assert!(enabled("(line-grid: create)"));
        assert!(enabled("(line-grid: kihon-hanmen)"));
        assert!(enabled("(line-grid: create kihon-hanmen)"));
        assert!(enabled("(line-grid: kihon-hanmen create)"));
        assert!(enabled("(line-grid: unset)"));
        assert!(!enabled("(line-grid: auto)"));
        assert!(!enabled("(line-grid: create create)"));

        assert!(enabled("(font-size-adjust: none)"));
        assert!(enabled("(font-size-adjust: from-font)"));
        assert!(enabled("(font-size-adjust: 0.5)"));
        assert!(enabled("(font-size-adjust: ex-height 0.5)"));
        assert!(enabled("(font-size-adjust: ex-height from-font)"));
        assert!(enabled("(font-size-adjust: ic-width 0.9)"));
        assert!(enabled("(font-size-adjust: ic-width from-font)"));
        assert!(!enabled("(font-size-adjust: -0.5)"));
        assert!(!enabled("(font-size-adjust: ex-height)"));
        assert!(!enabled("(font-size-adjust: bogus)"));

        assert!(enabled("(-fl-font-harmonize: none)"));
        assert!(enabled("(-fl-font-harmonize: auto)"));
        assert!(enabled("(-fl-font-harmonize: inherit)"));
        assert!(!enabled("(-fl-font-harmonize: bogus)"));

        assert!(enabled("(-fl-punctuation-style: normal)"));
        assert!(enabled("(-fl-punctuation-style: kaiming)"));
        assert!(enabled("(-fl-punctuation-style: fullwidth)"));
        assert!(enabled("(-fl-punctuation-style: unset)"));
        assert!(!enabled("(-fl-punctuation-style: halfwidth)"));

        assert!(enabled("(line-snap: none)"));
        assert!(enabled("(line-snap: baseline)"));
        assert!(enabled("(line-snap: contain)"));
        assert!(!enabled("(line-snap: center)"));

        assert!(enabled("(hyphenate-limit-lines: no-limit)"));
        assert!(enabled("(hyphenate-limit-lines: 0)"));
        assert!(enabled("(hyphenate-limit-lines: 2)"));
        assert!(!enabled("(hyphenate-limit-lines: -1)"));
        assert!(!enabled("(hyphenate-limit-lines: 1.5)"));

        assert!(enabled("(hyphenate-limit-last: none)"));
        assert!(enabled("(hyphenate-limit-last: always)"));
        assert!(enabled("(hyphenate-limit-last: column)"));
        assert!(enabled("(hyphenate-limit-last: page)"));
        assert!(enabled("(hyphenate-limit-last: spread)"));
        assert!(!enabled("(hyphenate-limit-last: line)"));

        assert!(enabled("(text-justify: kashida)"));
        assert!(enabled("(text-justify: auto)"));
        assert!(!enabled("(text-justify: bogus)"));

        assert!(enabled("(text-combine-upright: none)"));
        assert!(enabled("(text-combine-upright: all)"));
        assert!(enabled("(text-combine-upright: digits)"));
        assert!(enabled("(text-combine-upright: digits 2)"));
        assert!(enabled("(text-combine-upright: digits 3)"));
        assert!(enabled("(text-combine-upright: digits 4)"));
        assert!(enabled("(text-combine-upright: digits +2)"));
        assert!(enabled("(text-combine-upright: inherit)"));
        assert!(!enabled("(text-combine-upright: digits 0)"));
        assert!(!enabled("(text-combine-upright: digits 1)"));
        assert!(!enabled("(text-combine-upright: digits 5)"));
        assert!(!enabled("(text-combine-upright: digits -2)"));
        assert!(!enabled("(text-combine-upright: digits 2.0)"));
        assert!(!enabled("(text-combine-upright: digits 2 3)"));
    }

    #[test]
    fn epub3_prefixes_text_transform_box_percentages_and_false_negative_fixes() {
        // EPUB 3 与 WebKit 前缀属性
        for prop in ["writing-mode", "-epub-writing-mode", "-webkit-writing-mode"] {
            assert!(enabled(&format!("({prop}: vertical-rl)")));
            assert!(enabled(&format!("({prop}: horizontal-tb)")));
            assert!(!enabled(&format!("({prop}: diagonal)")));
        }
        for prop in [
            "text-orientation",
            "-epub-text-orientation",
            "-webkit-text-orientation",
        ] {
            assert!(enabled(&format!("({prop}: upright)")));
            assert!(enabled(&format!("({prop}: mixed)")));
            assert!(!enabled(&format!("({prop}: bogus)")));
        }
        for prop in ["line-break", "-epub-line-break", "-webkit-line-break"] {
            assert!(enabled(&format!("({prop}: auto)")));
            assert!(enabled(&format!("({prop}: strict)")));
            assert!(!enabled(&format!("({prop}: bogus)")));
        }
        for prop in ["word-break", "-epub-word-break", "-webkit-word-break"] {
            assert!(enabled(&format!("({prop}: normal)")));
            assert!(enabled(&format!("({prop}: keep-all)")));
            assert!(enabled(&format!("({prop}: break-word)")));
            assert!(!enabled(&format!("({prop}: bogus)")));
        }
        for prop in ["hyphens", "-webkit-hyphens", "-epub-hyphens"] {
            assert!(enabled(&format!("({prop}: auto)")));
            assert!(enabled(&format!("({prop}: manual)")));
            assert!(enabled(&format!("({prop}: none)")));
            assert!(!enabled(&format!("({prop}: bogus)")));
        }
        for prop in [
            "text-align-last",
            "-epub-text-align-last",
            "-webkit-text-align-last",
        ] {
            assert!(enabled(&format!("({prop}: auto)")));
            assert!(enabled(&format!("({prop}: justify)")));
            assert!(!enabled(&format!("({prop}: bogus)")));
        }
        for prop in [
            "text-underline-position",
            "-epub-text-underline-position",
            "-webkit-text-underline-position",
        ] {
            assert!(enabled(&format!("({prop}: auto)")));
            assert!(enabled(&format!("({prop}: under left)")));
            assert!(enabled(&format!("({prop}: right)")));
            assert!(!enabled(&format!("({prop}: auto left)")));
            assert!(!enabled(&format!("({prop}: left right)")));
        }
        for prop in [
            "text-combine-upright",
            "-epub-text-combine-horizontal",
            "-webkit-text-combine-upright",
        ] {
            assert!(enabled(&format!("({prop}: all)")));
            assert!(enabled(&format!("({prop}: digits 2)")));
            assert!(!enabled(&format!("({prop}: horizontal)")));
        }
        for prop in ["-epub-text-combine", "-webkit-text-combine"] {
            assert!(enabled(&format!("({prop}: none)")));
            assert!(enabled(&format!("({prop}: horizontal)")));
            assert!(enabled(&format!("({prop}: inherit)")));
            assert!(!enabled(&format!("({prop}: all)")));
            assert!(!enabled(&format!("({prop}: digits 2)")));
        }
        for prefix in ["", "-epub-", "-webkit-"] {
            assert!(enabled(&format!("({prefix}text-emphasis: filled dot red)")));
            assert!(enabled(&format!("({prefix}text-emphasis: none)")));
            assert!(enabled(&format!("({prefix}text-emphasis-style: sesame)")));
            assert!(enabled(&format!("({prefix}text-emphasis-style: none)")));
            assert!(!enabled(&format!("({prefix}text-emphasis-style: bogus)")));
            assert!(enabled(&format!("({prefix}text-emphasis-color: red)")));
            assert!(enabled(&format!(
                "({prefix}text-emphasis-color: currentcolor)"
            )));
            assert!(enabled(&format!(
                "({prefix}text-emphasis-position: over right)"
            )));
            assert!(enabled(&format!(
                "({prefix}text-emphasis-position: under left)"
            )));
            assert!(!enabled(&format!("({prefix}text-emphasis-position: left)")));
        }
        for prop in [
            "ruby-position",
            "-epub-ruby-position",
            "-webkit-ruby-position",
        ] {
            assert!(enabled(&format!("({prop}: over)")));
            assert!(enabled(&format!("({prop}: under)")));
            assert!(enabled(&format!("({prop}: before)")));
            assert!(enabled(&format!("({prop}: after)")));
            assert!(enabled(&format!("({prop}: inter-character)")));
            assert!(enabled(&format!("({prop}: alternate under)")));
            assert!(!enabled(&format!("({prop}: over under)")));
            assert!(!enabled(&format!("({prop}: bogus)")));
        }
        assert!(enabled("(text-justify: inter-ideograph)"));
        for prop in ["column-span", "-webkit-column-span"] {
            assert!(enabled(&format!("({prop}: none)")));
            assert!(enabled(&format!("({prop}: all)")));
            assert!(!enabled(&format!("({prop}: 2)")));
        }

        // text-transform 新取值
        assert!(enabled("(text-transform: full-width)"));
        assert!(enabled("(text-transform: -epub-fullwidth)"));
        assert!(enabled("(text-transform: full-size-kana)"));
        assert!(enabled("(text-transform: none)"));
        assert!(!enabled("(text-transform: bogus)"));

        // 四边百分比 margin / padding 与负 padding 校验
        assert!(enabled("(margin: 10% auto)"));
        assert!(enabled("(margin: 40% -2em auto)"));
        assert!(enabled("(margin-left: -5%)"));
        assert!(enabled("(padding: 5%)"));
        assert!(enabled("(padding: 12% 0 12% 0)"));
        assert!(enabled("(padding-left: 10%)"));
        assert!(enabled("(padding: calc(-5px))"));
        assert!(!enabled("(padding: -5%)"));
        assert!(!enabled("(padding: -4px)"));
        assert!(!enabled("(padding-top: -1px)"));
        assert!(!enabled("(padding-left: -1%)"));

        // border-color 多值与 table-layout: auto 假阴性修复
        assert!(enabled("(border-color: red)"));
        assert!(enabled("(border-color: blue yellow)"));
        assert!(enabled("(border-color: red green blue)"));
        assert!(enabled(
            "(border-color: red rgb(0, 255, 0) currentcolor transparent)"
        ));
        assert!(!enabled("(border-color: red green blue yellow black)"));
        assert!(!enabled("(border-color: blue not-a-color)"));
        assert!(enabled("(table-layout: auto)"));
        assert!(enabled("(table-layout: fixed)"));
        assert!(!enabled("(table-layout: bogus)"));
    }
}
