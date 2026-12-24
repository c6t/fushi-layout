//! CSS Values 4 §10.10、§10.13。保留相对单位，只有兼容单位才能合并。
//! 数值比较始终使用完整精度，CSSOM 输出才格式化。
use super::super::super::query_cond::Cmp;
use super::{Feature, Kleene, LengthContext};
use crate::css_math::{compare_values, number_end, parse_math, parse_simple_length_px, MathValue};
use std::collections::BTreeMap;

fn number(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n.is_infinite() {
        return if n < 0. { "-infinity" } else { "infinity" }.to_owned();
    }
    if n == 0. {
        return "0".into();
    }
    let sci = format!("{n:.5e}");
    let (mantissa, digits) = sci.split_once('e').expect("数值已验证有限");
    let exp = digits.parse::<i32>().unwrap();
    let trim = |s: &str| s.trim_end_matches('0').trim_end_matches('.').to_owned();
    if !(-4..6).contains(&exp) {
        return format!("{}e{exp:+03}", trim(mantissa));
    }
    let places = (5 - exp) as usize;
    let s = format!("{n:.places$}");
    if places == 0 {
        s
    } else {
        trim(&s)
    }
}

fn numeric(text: &str) -> Option<f64> {
    text.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn ratio(name: &str) -> bool {
    matches!(name, "aspect-ratio" | "device-aspect-ratio")
}

// 媒体特性在初始样式求值，宿主只提供一个连续视口。没有独立的小、大、动态视口时三者一致。
// 没有查询容器时容器单位回落到小视口。相对字体单位未取得初始字面度量时使用 CSS 的回退值。
fn length_term(n: f64, unit: &str, ctx: LengthContext) -> Option<(f64, f64, String)> {
    let unit = unit.to_ascii_lowercase();
    let factor = match unit.as_str() {
        "vw" | "svw" | "lvw" | "dvw" | "vi" | "svi" | "lvi" | "dvi" | "cqw" | "cqi" => {
            ctx.viewport_w / 100.
        }
        "vh" | "svh" | "lvh" | "dvh" | "vb" | "svb" | "lvb" | "dvb" | "cqh" | "cqb" => {
            ctx.viewport_h / 100.
        }
        "vmin" | "svmin" | "lvmin" | "dvmin" | "cqmin" => ctx.viewport_w.min(ctx.viewport_h) / 100.,
        "vmax" | "svmax" | "lvmax" | "dvmax" | "cqmax" => ctx.viewport_w.max(ctx.viewport_h) / 100.,
        "em" | "ic" => ctx.em,
        "rem" | "ric" => ctx.root_fs,
        "cap" | "rcap" => crate::fonts::FontMetrics::fallback(ctx.root_fs).ascent,
        "ex" | "ch" => ctx.em * 0.5,
        "rex" | "rch" => ctx.root_fs * 0.5,
        "lh" | "rlh" => crate::fonts::FontMetrics::fallback(ctx.root_fs).line_height_normal,
        "px" | "pt" | "pc" | "in" | "cm" | "mm" | "q" => {
            let px = if unit == "q" {
                n * (96. / 101.6)
            } else {
                parse_simple_length_px(&format!("{n}{unit}"), ctx)?
            };
            return px.is_finite().then(|| (px, px, "px".to_owned()));
        }
        _ => return None,
    };
    let actual = n * factor;
    actual.is_finite().then_some((actual, n, unit))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dimension {
    Scalar,
    Length,
    Resolution,
}

fn quantity(raw: &str, ctx: LengthContext) -> Option<Calculation> {
    let raw = raw.trim();
    if let Some(end) = number_end(raw) {
        let (number, unit) = raw.split_at(end);
        return Calculation::literal(number, unit, ctx);
    }
    parse_math(raw, ctx)
}

fn scalar(raw: &str, ctx: LengthContext) -> Option<f64> {
    let value = quantity(raw, ctx)?;
    (value.dimension == Dimension::Scalar).then_some(value.actual)
}

pub(in super::super) fn integer(raw: &str, ctx: LengthContext) -> Option<f64> {
    if raw.contains('(') {
        let n = scalar(raw, ctx)?;
        // CSS Values 4 §10.1。整数上下文中的数学函数先求值，恰好居中时向正无穷取整。
        return Some((n + 0.5).floor());
    }
    let s = raw.trim();
    if !s
        .strip_prefix(['+', '-'])
        .unwrap_or(s)
        .bytes()
        .all(|c| c.is_ascii_digit())
    {
        return None;
    }
    numeric(s)
}

pub(in super::super) fn resolution(raw: &str, ctx: LengthContext) -> Option<f64> {
    let v = quantity(raw, ctx)?;
    (v.dimension == Dimension::Resolution && v.actual >= 0.).then_some(v.actual)
}

fn ratio_parts(raw: &str) -> Option<(&str, &str)> {
    match super::split_top_level(raw, b'/').as_slice() {
        [n] => Some((n.trim(), "1")),
        [a, b] => Some((a.trim(), b.trim())),
        _ => None,
    }
}

// 媒体特性先尝试 <integer>，再尝试 <number>。数学函数在整数上下文取整，
// 普通小数保留原值。比例的分母单独按 <number [0,∞]> 消费。
// 与 media_query_exp.cc 的解析顺序一致，不能用已舍入的 CSSOM 文本反向求值。
pub(in super::super) fn feature_number(raw: &str, ctx: LengthContext) -> Option<f64> {
    integer(raw, ctx).or_else(|| scalar(raw, ctx))
}

fn aspect_ratio(raw: &str, ctx: LengthContext) -> Option<(f64, f64)> {
    let (a, b) = ratio_parts(raw)?;
    let n = feature_number(a, ctx)?;
    let d = scalar(b, ctx)?;
    if n < 0. || (d < 0. && !b.contains('(')) {
        return None;
    }
    Some((n, d.max(0.)))
}

// 只对 CSS 媒体环境的长度和宽高比使用参考端 CompareDoubleValue 的边界规则。
// 开区间直接比较原值。闭区间与相等允许一个 LayoutUnit；不改变文字度量和容器查询。
fn compare_measurements(
    f: &Feature,
    nonzero: bool,
    mut values: impl FnMut(&str) -> Option<(f64, f64)>,
) -> Kleene {
    if f.cmps.is_empty() {
        return Kleene::from_bool(nonzero);
    }
    const PRECISION: f64 = 1. / 64.;
    let mut matched = true;
    for (op, raw) in &f.cmps {
        let Some((actual, expected)) = values(raw) else {
            return Kleene::Unknown;
        };
        matched &= match op {
            Cmp::Ge if expected >= 0. => actual >= expected - PRECISION,
            Cmp::Le if expected >= 0. => actual <= expected + PRECISION,
            Cmp::Eq if expected >= 0. => (actual - expected).abs() <= PRECISION,
            _ => op.holds(actual, expected),
        };
    }
    Kleene::from_bool(matched)
}

pub(in super::super) fn compare_length(f: &Feature, actual: f64, ctx: LengthContext) -> Kleene {
    compare_measurements(f, actual != 0., |raw| Some((actual, length(raw, ctx)?)))
}

pub(in super::super) fn compare_ratio(f: &Feature, w: f64, h: f64, ctx: LengthContext) -> Kleene {
    compare_measurements(f, w != 0., |raw| {
        let (n, d) = aspect_ratio(raw, ctx)?;
        // 交叉相乘，等价于比较 w/h 与 n/d，避免分母为零时产生 NaN。
        let n = if d == 0. && n == 0. { 1. } else { n };
        Some((w * d, h * n))
    })
}

fn length(raw: &str, ctx: LengthContext) -> Option<f64> {
    let raw = raw.trim();
    if let Some(end) = number_end(raw) {
        let (v, suffix) = raw.split_at(end);
        let number = numeric(v)?;
        if suffix.is_empty() {
            return (number == 0.).then_some(0.);
        }
        return Some(length_term(number, suffix, ctx)?.0);
    }
    let calc: Calculation = parse_math(raw, ctx)?;
    (calc.dimension == Dimension::Length)
        .then_some(calc.actual)
        .or_else(|| {
            (calc.dimension == Dimension::Scalar && (calc.actual + 0.5).floor() == 0.).then_some(0.)
        })
}

fn component(raw: &str, ctx: LengthContext) -> Option<String> {
    if let Some(end) = number_end(raw) {
        let (v, unit) = raw.split_at(end);
        return Some(format!(
            "{}{}",
            number(numeric(v)?),
            unit.to_ascii_lowercase()
        ));
    }
    if raw.contains('(') {
        return Some(parse_math::<Calculation>(raw, ctx)?.text());
    }
    Some(raw.to_ascii_lowercase())
}

pub(super) fn serialize(f: &Feature, raw: &str, ctx: LengthContext) -> Option<String> {
    if ratio(&f.name) {
        let (a, b) = ratio_parts(raw)?;
        if aspect_ratio(raw, ctx)? == (0., 0.) {
            return Some("1 / 0".into());
        }
        return Some(format!("{} / {}", component(a, ctx)?, component(b, ctx)?));
    }
    component(raw, ctx)
}

#[derive(Debug)]
struct Calculation {
    actual: f64,
    dimension: Dimension,
    terms: BTreeMap<String, f64>,
    other: Vec<(String, f64)>,
}

impl Calculation {
    fn single(actual: f64, n: f64, unit: String) -> Self {
        Self {
            actual,
            dimension: match unit.as_str() {
                "" => Dimension::Scalar,
                "dppx" => Dimension::Resolution,
                _ => Dimension::Length,
            },
            terms: BTreeMap::from([(unit, n)]),
            other: Vec::new(),
        }
    }

    fn sum_text(&self) -> String {
        let mut out = String::new();
        for (unit, &n) in &self.terms {
            if !out.is_empty() {
                out.push_str(if n < 0. { " - " } else { " + " });
            }
            out.push_str(&number(if out.is_empty() { n } else { n.abs() }));
            if !n.is_finite() && !unit.is_empty() {
                out.push_str(" * 1");
            }
            out.push_str(unit);
        }
        for (expr, n) in &self.other {
            if !out.is_empty() {
                out.push_str(" + ");
            }
            if *n != 1. {
                out.push_str(&format!("{} * ", number(*n)));
            }
            out.push_str(expr);
        }
        out
    }

    fn text(&self) -> String {
        let sum = self.sum_text();
        if self.terms.is_empty()
            && self.other.len() == 1
            && self.other[0].1 == 1.
            && ["min(", "max(", "clamp("]
                .iter()
                .any(|p| sum.starts_with(p))
        {
            sum
        } else {
            format!("calc({sum})")
        }
    }

    fn scale(mut self, factor: f64) -> Self {
        self.actual *= factor;
        for n in self
            .terms
            .values_mut()
            .chain(self.other.iter_mut().map(|v| &mut v.1))
        {
            *n *= factor;
        }
        self
    }

    fn expression(actual: f64, dimension: Dimension, text: String) -> Self {
        Self {
            actual,
            dimension,
            terms: BTreeMap::new(),
            other: vec![(text, 1.)],
        }
    }

    fn operand(&self) -> String {
        let text = self.sum_text();
        if self.terms.len() + self.other.len() > 1 || text.contains(" / ") {
            format!("({text})")
        } else {
            text
        }
    }
}

impl MathValue for Calculation {
    fn constant(name: &str) -> Option<Self> {
        let n = match name {
            "pi" => std::f64::consts::PI,
            "e" => std::f64::consts::E,
            "infinity" => f64::INFINITY,
            "-infinity" => f64::NEG_INFINITY,
            "nan" => f64::NAN,
            _ => return None,
        };
        Some(Self::single(n, n, String::new()))
    }

    fn literal(raw: &str, unit: &str, ctx: LengthContext) -> Option<Self> {
        let n = numeric(raw)?;
        if unit.is_empty() {
            return Some(Self::single(n, n, String::new()));
        }
        let factor = match unit.to_ascii_lowercase().as_str() {
            "dpi" => 1. / 96.,
            "dpcm" => 2.54 / 96.,
            "x" | "dppx" => 1.,
            _ => {
                let (actual, k, unit) = length_term(n, unit, ctx)?;
                return Some(Self::single(actual, k, unit));
            }
        };
        let dppx = n * factor;
        Some(Self::single(dppx, dppx, "dppx".into()))
    }

    fn negate(self) -> Self {
        self.scale(-1.)
    }

    fn binary(mut self, op: u8, rhs: Self) -> Option<Self> {
        use Dimension::Scalar;
        match op {
            b'*' if rhs.dimension == Scalar && rhs.other.is_empty() => Some(self.scale(rhs.actual)),
            b'*' if self.dimension == Scalar && self.other.is_empty() => {
                Some(rhs.scale(self.actual))
            }
            b'/' if rhs.dimension == Scalar && rhs.other.is_empty() => {
                Some(self.scale(1. / rhs.actual))
            }
            b'*' if self.dimension == Scalar || rhs.dimension == Scalar => {
                let result = if self.dimension == Scalar {
                    rhs.dimension
                } else {
                    self.dimension
                };
                Some(Self::expression(
                    self.actual * rhs.actual,
                    result,
                    format!("{} * {}", self.operand(), rhs.operand()),
                ))
            }
            b'/' if self.dimension == rhs.dimension || rhs.dimension == Scalar => {
                let result = if self.dimension == rhs.dimension {
                    Scalar
                } else {
                    self.dimension
                };
                Some(Self::expression(
                    self.actual / rhs.actual,
                    result,
                    format!("{} / {}", self.operand(), rhs.operand()),
                ))
            }
            b'+' | b'-' if self.dimension == rhs.dimension => {
                let rhs = if op == b'-' { rhs.negate() } else { rhs };
                self.actual += rhs.actual;
                for (unit, n) in rhs.terms {
                    *self.terms.entry(unit).or_default() += n;
                }
                self.other.extend(rhs.other);
                Some(self)
            }
            _ => None,
        }
    }

    fn comparison(name: &str, args: Vec<Self>) -> Option<Self> {
        let first = args.first()?;
        if args.iter().any(|v| v.dimension != first.dimension) {
            return None;
        }
        let actual = compare_values(name, &args, |v| v.actual)?;
        let unit = first.terms.keys().next();
        if args
            .iter()
            .all(|v| v.terms.len() == 1 && v.terms.keys().next() == unit && v.other.is_empty())
        {
            let n = compare_values(name, &args, |v| *v.terms.values().next().unwrap())?;
            return Some(Self::single(actual, n, unit?.clone()));
        }
        let text = args
            .iter()
            .map(Self::sum_text)
            .collect::<Vec<_>>()
            .join(", ");
        Some(Self {
            actual,
            dimension: first.dimension,
            terms: BTreeMap::new(),
            other: vec![(format!("{name}({text})"), 1.)],
        })
    }
}
