//! 媒体查询与容器查询共用的条件语法（Media Queries 4 §3、CSS Conditional 5 §?）：
//! `not` / `and` / `or` 组合、括号嵌套、`<general-enclosed>` 与范围语法
//! （`(400px <= width < 800px)`、`(width > 30em)`、`(min-width: 10px)`）。
//!
//! 对齐 Blink `MediaQueryParser` / `ContainerQueryParser`（Chrome 158）：
//! - 求值用三值逻辑（Kleene）：无法识别的括号内容是 `unknown`，`not unknown` 仍为 `unknown`，
//!   顶层的 `unknown` 当作假；
//! - 同一层里 `and` 与 `or` 不能混用（混用为语法错误）；
//! - 括号内只要配对，最差也是 `<general-enclosed>`（unknown），不会让整条查询失效。

use super::{find_matching_paren, split_top_level_ws};

/// 三值逻辑的值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kleene {
    True,
    False,
    Unknown,
}

impl Kleene {
    pub(super) fn from_bool(b: bool) -> Self {
        if b {
            Kleene::True
        } else {
            Kleene::False
        }
    }

    pub(super) fn not(self) -> Self {
        match self {
            Kleene::True => Kleene::False,
            Kleene::False => Kleene::True,
            Kleene::Unknown => Kleene::Unknown,
        }
    }

    pub(super) fn and(self, o: Self) -> Self {
        match (self, o) {
            (Kleene::False, _) | (_, Kleene::False) => Kleene::False,
            (Kleene::True, Kleene::True) => Kleene::True,
            _ => Kleene::Unknown,
        }
    }

    pub(super) fn or(self, o: Self) -> Self {
        match (self, o) {
            (Kleene::True, _) | (_, Kleene::True) => Kleene::True,
            (Kleene::False, Kleene::False) => Kleene::False,
            _ => Kleene::Unknown,
        }
    }

    /// 顶层判定：只有确定为真才算命中。
    pub(super) fn is_true(self) -> bool {
        self == Kleene::True
    }
}

/// 范围比较符。`Eq` 也用于 `name: value`，`Ge` / `Le` 用于 `min-` / `max-` 前缀。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Cmp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
}

impl Cmp {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "<" => Cmp::Lt,
            "<=" => Cmp::Le,
            ">" => Cmp::Gt,
            ">=" => Cmp::Ge,
            "=" => Cmp::Eq,
            _ => return None,
        })
    }

    /// `value OP name` 改写成 `name OP' value`。
    fn flip(self) -> Self {
        match self {
            Cmp::Lt => Cmp::Gt,
            Cmp::Le => Cmp::Ge,
            Cmp::Gt => Cmp::Lt,
            Cmp::Ge => Cmp::Le,
            Cmp::Eq => Cmp::Eq,
        }
    }

    /// `actual OP expected`。
    pub(super) fn holds(self, actual: f64, expected: f64) -> bool {
        match self {
            Cmp::Lt => actual < expected,
            Cmp::Le => actual <= expected,
            Cmp::Gt => actual > expected,
            Cmp::Ge => actual >= expected,
            Cmp::Eq => actual == expected,
        }
    }
}

/// 一个特性测试：`name`（已去掉 `min-` / `max-` 前缀、转小写）与若干条「特性值 OP 期望值」。
/// `cmps` 为空表示布尔上下文 `(name)`。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Feature {
    pub(super) name: String,
    pub(super) cmps: Vec<(Cmp, String)>,
    /// 写成了 `min-` / `max-` 前缀（只对范围型特性合法）。
    pub(super) prefixed: bool,
    /// 用了 `<` / `>` 等范围语法（只对范围型特性合法）。
    pub(super) range_syntax: bool,
}

/// 条件树。叶子的具体类型由调用方决定（媒体特性、尺寸特性、`style()`、`selector()` 等）。
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Cond<L> {
    Leaf(L),
    Not(Box<Cond<L>>),
    And(Vec<Cond<L>>),
    Or(Vec<Cond<L>>),
    /// `<general-enclosed>`：语法上合法但无法识别，求值为 unknown。
    Unknown,
}

impl<L> Cond<L> {
    pub(super) fn eval(&self, leaf: &mut impl FnMut(&L) -> Kleene) -> Kleene {
        match self {
            Cond::Leaf(l) => leaf(l),
            Cond::Not(c) => c.eval(leaf).not(),
            Cond::And(v) => v.iter().fold(Kleene::True, |acc, c| acc.and(c.eval(leaf))),
            Cond::Or(v) => v.iter().fold(Kleene::False, |acc, c| acc.or(c.eval(leaf))),
            Cond::Unknown => Kleene::Unknown,
        }
    }

    /// 遍历全部叶子（用于收集容器查询需要的轴等静态信息）。
    pub(super) fn for_each_leaf(&self, f: &mut impl FnMut(&L)) {
        match self {
            Cond::Leaf(l) => f(l),
            Cond::Not(c) => c.for_each_leaf(f),
            Cond::And(v) | Cond::Or(v) => v.iter().for_each(|c| c.for_each_leaf(f)),
            Cond::Unknown => {}
        }
    }
}

/// 叶子解析器：输入是一个完整的「括号或函数」记号（如 `(width > 10px)`、`style(--x: 1)`）。
/// 返回 `Some(Some(leaf))` 为识别的叶子，`Some(None)` 为 general-enclosed（unknown），
/// `None` 为语法错误（整条条件失效）。
pub(super) type LeafParser<'a, L> = dyn FnMut(&str) -> Option<Option<L>> + 'a;

pub(super) const MAX_DEPTH: usize = 32;

/// 解析 `<condition>`（已按顶层空白切成记号）：`not X` | `X [and X]*` | `X [or X]*`。
/// `allow_or` 为假时不接受 `or`（`<media-condition-without-or>`）。
pub(super) fn parse_tokens<L>(
    tokens: &[&str],
    allow_or: bool,
    leaf: &mut LeafParser<'_, L>,
    depth: usize,
) -> Option<Cond<L>> {
    if depth > MAX_DEPTH || tokens.is_empty() {
        return None;
    }
    if tokens[0].eq_ignore_ascii_case("not") {
        if tokens.len() != 2 {
            return None;
        }
        return Some(Cond::Not(Box::new(in_parens(tokens[1], leaf, depth)?)));
    }
    let first = in_parens(tokens[0], leaf, depth)?;
    if tokens.len() == 1 {
        return Some(first);
    }
    let mut items = vec![first];
    let mut op: Option<bool> = None;
    let mut rest = &tokens[1..];
    while !rest.is_empty() {
        let [kw, group, tail @ ..] = rest else {
            return None;
        };
        let is_and = if kw.eq_ignore_ascii_case("and") {
            true
        } else if kw.eq_ignore_ascii_case("or") && allow_or {
            false
        } else {
            return None;
        };
        if op.replace(is_and).is_some_and(|o| o != is_and) {
            return None;
        }
        items.push(in_parens(group, leaf, depth)?);
        rest = tail;
    }
    Some(if op == Some(true) {
        Cond::And(items)
    } else {
        Cond::Or(items)
    })
}

/// `<query-in-parens>`：`( <condition> )`、`( <feature> )`、函数或 general-enclosed。
fn in_parens<L>(token: &str, leaf: &mut LeafParser<'_, L>, depth: usize) -> Option<Cond<L>> {
    let inner = paren_inner(token);
    if let Some(inner) = inner {
        let t = inner.trim();
        // 括号里又是条件：`((a) and (b))`、`(not (a))`。
        let first_ws = split_top_level_ws(t);
        let looks_nested = t.starts_with('(')
            || first_ws.first().is_some_and(|t| is_function_token(t))
            || first_ws
                .first()
                .is_some_and(|w| w.eq_ignore_ascii_case("not") && first_ws.len() == 2);
        if looks_nested {
            if let Some(c) = parse_tokens(&first_ws, true, leaf, depth + 1) {
                return Some(c);
            }
            return Some(Cond::Unknown);
        }
    } else if !is_function_token(token) {
        return None;
    }
    match leaf(token)? {
        Some(l) => Some(Cond::Leaf(l)),
        None => Some(Cond::Unknown),
    }
}

/// `(…)` 且括号配对到末尾时返回内部文本。
pub(super) fn paren_inner(token: &str) -> Option<&str> {
    let tail = token.strip_prefix('(')?;
    let close = find_matching_paren(tail)?;
    (close == tail.len() - 1).then(|| &tail[..close])
}

/// `name(…)` 形式的函数记号（general-enclosed 的另一种写法）。
pub(super) fn is_function_token(token: &str) -> bool {
    let Some(open) = token.find('(') else {
        return false;
    };
    open > 0
        && function_name(&token[..open])
        && &token[..open] != "-"
        && paren_inner(&token[open..]).is_some()
}

// 媒体查询词法层已将转义的数字和标点写成六位十六进制。
// 这里仅验证函数名，不把转义后的分隔符当作语法。
fn function_name(token: &str) -> bool {
    if !token.contains('\\') {
        return is_ident(token);
    }
    let mut name = String::new();
    let mut rest = token;
    while let Some((before, after)) = rest.split_once('\\') {
        name.push_str(before);
        let Some(code) = after.get(..6) else {
            return false;
        };
        if !code.bytes().all(|c| c.is_ascii_hexdigit()) {
            return false;
        }
        name.push('_');
        rest = &after[6..];
    }
    name.push_str(rest);
    is_ident(&name)
}

/// 取函数记号的名字与参数：`style(--x: 1)` → `("style", "--x: 1")`。
pub(super) fn function_parts(token: &str) -> Option<(String, &str)> {
    if !is_function_token(token) {
        return None;
    }
    let open = token.find('(')?;
    Some((
        token[..open].to_ascii_lowercase(),
        &token[open + 1..token.len() - 1],
    ))
}

/// 解析括号内的特性测试（不含外层括号）。返回 `None` 表示不是特性语法（调用方按
/// general-enclosed 处理）。
pub(super) fn parse_feature(inner: &str) -> Option<Feature> {
    let t = inner.trim();
    if t.is_empty() {
        return None;
    }
    // 先找范围比较符（顶层、括号外）。
    let parts = split_range(t);
    if parts.len() == 1 {
        // `name: value` 或 `name`。
        if let Some(colon) = top_level_colon(t) {
            let name = t[..colon].trim();
            let value = t[colon + 1..].trim();
            if !is_ident(name) || value.is_empty() {
                return None;
            }
            let lower = name.to_ascii_lowercase();
            let (base, cmp, prefixed) = if let Some(b) = lower.strip_prefix("min-") {
                (b.to_owned(), Cmp::Ge, true)
            } else if let Some(b) = lower.strip_prefix("max-") {
                (b.to_owned(), Cmp::Le, true)
            } else if let Some(b) = lower.strip_prefix("-webkit-min-") {
                (format!("-webkit-{b}"), Cmp::Ge, true)
            } else if let Some(b) = lower.strip_prefix("-webkit-max-") {
                (format!("-webkit-{b}"), Cmp::Le, true)
            } else {
                (lower, Cmp::Eq, false)
            };
            return Some(Feature {
                name: base,
                cmps: vec![(cmp, value.to_owned())],
                prefixed,
                range_syntax: false,
            });
        }
        if !is_ident(t) {
            return None;
        }
        return Some(Feature {
            name: t.to_ascii_lowercase(),
            cmps: Vec::new(),
            prefixed: false,
            range_syntax: false,
        });
    }
    // 范围语法：`name OP v`、`v OP name`、`v OP name OP v`。
    let mut feature = Feature {
        name: String::new(),
        cmps: Vec::new(),
        prefixed: false,
        range_syntax: true,
    };
    match parts.as_slice() {
        [a, op, b] => {
            let op = Cmp::parse(op)?;
            if is_ident(a) && !looks_numeric(a) {
                feature.name = a.to_ascii_lowercase();
                feature.cmps.push((op, (*b).to_owned()));
            } else if is_ident(b) && !looks_numeric(b) {
                feature.name = b.to_ascii_lowercase();
                feature.cmps.push((op.flip(), (*a).to_owned()));
            } else {
                return None;
            }
        }
        [a, op1, name, op2, b] => {
            let (op1, op2) = (Cmp::parse(op1)?, Cmp::parse(op2)?);
            let lt = |c: Cmp| matches!(c, Cmp::Lt | Cmp::Le);
            let gt = |c: Cmp| matches!(c, Cmp::Gt | Cmp::Ge);
            // 两个比较符必须同向（都是 < / <= 或都是 > / >=）。
            if !(lt(op1) && lt(op2) || gt(op1) && gt(op2)) || !is_ident(name) {
                return None;
            }
            feature.name = name.to_ascii_lowercase();
            feature.cmps.push((op1.flip(), (*a).to_owned()));
            feature.cmps.push((op2, (*b).to_owned()));
        }
        _ => return None,
    }
    if feature.name.starts_with("min-") || feature.name.starts_with("max-") {
        return None;
    }
    Some(feature)
}

/// 按顶层的 `<` `<=` `>` `>=` `=` 切开，比较符单独成段。
pub(super) fn split_range(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < b.len() {
        match b[i] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b'<' | b'>' | b'=' if depth == 0 => {
                out.push(s[start..i].trim());
                let len = if b[i] != b'=' && b.get(i + 1) == Some(&b'=') {
                    2
                } else {
                    1
                };
                out.push(&s[i..i + len]);
                i += len;
                start = i;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(s[start..].trim());
    out
}

fn top_level_colon(s: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b':' if depth == 0 => return Some(i),
            _ => {}
        }
    }
    None
}

/// CSS 标识符（足够判别特性名）：首字符为字母、`-` 或 `_`，其余为字母数字 `-` `_`。
pub(super) fn is_ident(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && (b[0].is_ascii_alphabetic() || b[0] == b'-' || b[0] == b'_' || b[0] >= 128)
        && !(b[0] == b'-' && b.get(1).is_some_and(u8::is_ascii_digit))
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'-' || *c == b'_' || *c >= 128)
}

fn looks_numeric(s: &str) -> bool {
    s.bytes()
        .next()
        .is_some_and(|b| b.is_ascii_digit() || matches!(b, b'.' | b'+'))
}

/// 比例值 `a/b`、`a / b` 或单个数（= `a/1`）。分母为零的退化比例按 Media Queries 4 §2.4.3
/// 视为无穷大（`1/0`）或不可比较（`0/0`，返回 `None`）。
pub(super) fn parse_ratio(v: &str) -> Option<f64> {
    let (a, b) = match v.split_once('/') {
        Some((a, b)) => (a.trim(), b.trim()),
        None => (v.trim(), "1"),
    };
    let a: f64 = a.parse().ok().filter(|x: &f64| x.is_finite() && *x >= 0.)?;
    let b: f64 = b.parse().ok().filter(|x: &f64| x.is_finite() && *x >= 0.)?;
    if b == 0. {
        return (a > 0.).then_some(f64::INFINITY);
    }
    Some(a / b)
}

/// 范围型特性的通用比较：`actual` 为特性的实际值，`parse` 把期望值字符串换成同一单位的数。
/// 布尔上下文（无比较）时非零为真。任一期望值解析失败 → unknown。
pub(super) fn compare_range(
    actual: f64,
    feature: &Feature,
    parse: &mut impl FnMut(&str) -> Option<f64>,
) -> Kleene {
    if feature.cmps.is_empty() {
        return Kleene::from_bool(actual != 0.);
    }
    let mut ok = true;
    for (cmp, raw) in &feature.cmps {
        let Some(expected) = parse(raw) else {
            return Kleene::Unknown;
        };
        // LayoutUnit 级的浮点噪声不影响相等判断（例如 em 换算）。
        let holds = match cmp {
            Cmp::Eq => (actual - expected).abs() < 1e-9,
            _ => cmp.holds(actual, expected),
        };
        ok &= holds;
    }
    Kleene::from_bool(ok)
}

/// 离散型特性：只接受 `name: ident` 或布尔上下文，`min-` / `max-` 与范围语法为 unknown。
/// `values` 为该特性全部合法取值，`current` 为当前值；布尔上下文里 `falsy` 取值为假。
pub(super) fn compare_discrete(
    feature: &Feature,
    values: &[&str],
    current: &str,
    falsy: &str,
) -> Kleene {
    if feature.prefixed || feature.range_syntax {
        return Kleene::Unknown;
    }
    match feature.cmps.as_slice() {
        [] => Kleene::from_bool(current != falsy),
        [(Cmp::Eq, v)] => {
            let v = v.trim().to_ascii_lowercase();
            if !values.contains(&v.as_str()) {
                return Kleene::Unknown;
            }
            Kleene::from_bool(v == current)
        }
        _ => Kleene::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(tok: &str) -> Option<Option<Feature>> {
        Some(paren_inner(tok).and_then(parse_feature))
    }

    fn parse_condition(
        input: &str,
        allow_or: bool,
        leaf: &mut LeafParser<'_, Feature>,
    ) -> Option<Cond<Feature>> {
        parse_tokens(&split_top_level_ws(input), allow_or, leaf, 0)
    }

    #[test]
    fn range_forms_normalize_to_name_first() {
        let f = parse_feature("400px <= width < 800px").unwrap();
        assert_eq!(f.name, "width");
        assert_eq!(
            f.cmps,
            vec![(Cmp::Ge, "400px".into()), (Cmp::Lt, "800px".into())]
        );
        let f = parse_feature("30em > height").unwrap();
        assert_eq!(f.cmps, vec![(Cmp::Lt, "30em".into())]);
        let f = parse_feature("min-width: 10px").unwrap();
        assert_eq!((f.name.as_str(), f.prefixed), ("width", true));
        assert!(parse_feature("10px < width > 20px").is_none());
        let f = parse_feature("aspect-ratio >= 16/9").unwrap();
        assert_eq!(f.cmps, vec![(Cmp::Ge, "16/9".into())]);
    }

    #[test]
    fn and_or_cannot_mix_and_unknown_is_kleene() {
        assert!(parse_condition("(a) and (b) or (c)", true, &mut leaf).is_none());
        assert!(parse_condition("(a) or (b)", false, &mut leaf).is_none());
        let c = parse_condition("not (foo: bar) or ((x) and (y))", true, &mut leaf);
        assert!(c.is_none(), "not 只能单独作用一个括号");
        let c = parse_condition("(x) or unknown(1)", true, &mut leaf).unwrap();
        let mut f = |l: &Feature| Kleene::from_bool(l.name == "x");
        assert_eq!(c.eval(&mut f), Kleene::True);
        let c = parse_condition("not unknown(1)", true, &mut leaf).unwrap();
        assert_eq!(c.eval(&mut f), Kleene::Unknown);
    }

    #[test]
    fn ratios() {
        assert_eq!(parse_ratio("16 / 9"), Some(16. / 9.));
        assert_eq!(parse_ratio("2"), Some(2.));
        assert_eq!(parse_ratio("1/0"), Some(f64::INFINITY));
        assert_eq!(parse_ratio("0/0"), None);
    }
}
