//! CSS Values and Units Level 4 §6 / §10：视口相对单位（`vw`/`vh`/`vmin`/`vmax`）与
//! 数学函数（`calc()`、`min()`、`max()`、`clamp()`）求值器。

/// 长度求值所需的字号与视口上下文（单位均为 CSS px）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LengthContext {
    pub em: f64,
    pub root_fs: f64,
    pub viewport_w: f64,
    pub viewport_h: f64,
    pub percent_base: Option<f64>,
}

/// 解析 CSS 长度表达式（支持纯长度与 `calc()` / `min()` / `max()` / `clamp()`）为 CSS px。
pub fn eval_length_px(raw: &str, ctx: LengthContext) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(px) = parse_simple_length_px(trimmed, ctx) {
        return Some(px);
    }
    let lower_prefix = trimmed.get(..6).unwrap_or(trimmed).to_ascii_lowercase();
    if lower_prefix.starts_with("calc(")
        || lower_prefix.starts_with("min(")
        || lower_prefix.starts_with("max(")
        || lower_prefix.starts_with("clamp(")
    {
        let val: MathVal = parse_math(trimmed, ctx)?;
        if !val.value.is_finite() {
            return None;
        }
        if val.is_length || val.value == 0.0 {
            return Some(val.value);
        }
    }
    None
}

/// 解析不含数学函数的单个 CSS 长度记号（如 `0`、`12px`、`1.5em`、`7vw`、`10pt`）。
pub fn parse_simple_length_px(raw: &str, ctx: LengthContext) -> Option<f64> {
    let val = raw.trim();
    if val == "0" || val == "+0" || val == "-0" {
        return Some(0.0);
    }
    if let Some(s) = strip_unit_ci(val, "px") {
        return parse_finite(s);
    }
    if let Some(s) = strip_unit_ci(val, "rem") {
        return parse_finite(s).map(|n| n * ctx.root_fs);
    }
    if let Some(s) = strip_unit_ci(val, "em") {
        return parse_finite(s).map(|n| n * ctx.em);
    }
    if let Some(s) = strip_unit_ci(val, "vw") {
        return parse_finite(s).map(|n| n * ctx.viewport_w / 100.0);
    }
    if let Some(s) = strip_unit_ci(val, "vh") {
        return parse_finite(s).map(|n| n * ctx.viewport_h / 100.0);
    }
    if let Some(s) = strip_unit_ci(val, "vmin") {
        return parse_finite(s).map(|n| n * ctx.viewport_w.min(ctx.viewport_h) / 100.0);
    }
    if let Some(s) = strip_unit_ci(val, "vmax") {
        return parse_finite(s).map(|n| n * ctx.viewport_w.max(ctx.viewport_h) / 100.0);
    }
    if let Some(s) = strip_unit_ci(val, "pt") {
        return parse_finite(s).map(|n| n * (4.0 / 3.0));
    }
    if let Some(s) = strip_unit_ci(val, "pc") {
        return parse_finite(s).map(|n| n * 16.0);
    }
    if let Some(s) = strip_unit_ci(val, "in") {
        return parse_finite(s).map(|n| n * 96.0);
    }
    if let Some(s) = strip_unit_ci(val, "cm") {
        return parse_finite(s).map(|n| n * (96.0 / 2.54));
    }
    if let Some(s) = strip_unit_ci(val, "mm") {
        return parse_finite(s).map(|n| n * (96.0 / 25.4));
    }
    if let Some(base) = ctx.percent_base {
        if let Some(s) = val.strip_suffix('%') {
            return parse_finite(s).map(|n| base * n / 100.0);
        }
    }
    None
}

/// 解析 `cqw` 容器查询宽度单位（CSS Containment 3 §4）。
pub fn parse_cqw(raw: &str) -> Option<f64> {
    let val = raw.trim();
    strip_unit_ci(val, "cqw").and_then(parse_finite)
}

fn strip_unit_ci<'a>(s: &'a str, unit: &str) -> Option<&'a str> {
    if s.len() <= unit.len() {
        return None;
    }
    let split = s.len() - unit.len();
    if s.is_char_boundary(split) && s[split..].eq_ignore_ascii_case(unit) {
        Some(&s[..split])
    } else {
        None
    }
}

fn parse_finite(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|n| n.is_finite())
}

/// 同一份 CSS 数学语法分别用于长度求值和保留相对单位的媒体特性序列化。
pub(crate) trait MathValue: Sized {
    fn constant(_name: &str) -> Option<Self> {
        None
    }
    fn literal(number: &str, unit: &str, ctx: LengthContext) -> Option<Self>;
    fn negate(self) -> Self;
    fn binary(self, op: u8, rhs: Self) -> Option<Self>;
    fn comparison(name: &str, args: Vec<Self>) -> Option<Self>;
}

#[derive(Debug, Clone, Copy)]
struct MathVal {
    value: f64,
    is_length: bool,
}

impl MathValue for MathVal {
    fn literal(number: &str, unit: &str, ctx: LengthContext) -> Option<Self> {
        let value = if unit.is_empty() {
            parse_finite(number)?
        } else {
            parse_simple_length_px(&format!("{number}{unit}"), ctx)?
        };
        Some(Self {
            value,
            is_length: !unit.is_empty(),
        })
    }
    fn negate(mut self) -> Self {
        self.value = -self.value;
        self
    }

    fn binary(self, op: u8, rhs: Self) -> Option<Self> {
        let a = self.value;
        let b = rhs.value;
        let len = self.is_length || rhs.is_length;
        let (value, is_length) = match op {
            b'+' | b'-' if self.is_length == rhs.is_length || a == 0. || b == 0. => {
                (if op == b'+' { a + b } else { a - b }, len)
            }
            b'*' if !(self.is_length && rhs.is_length) => (a * b, len),
            b'/' if b != 0. && (self.is_length || !rhs.is_length) => {
                (a / b, self.is_length && !rhs.is_length)
            }
            _ => return None,
        };
        value.is_finite().then_some(Self { value, is_length })
    }

    fn comparison(name: &str, args: Vec<Self>) -> Option<Self> {
        let value = compare_values(name, &args, |a| a.value)?;
        Some(Self {
            value,
            is_length: args.iter().any(|a| a.is_length),
        })
    }
}

// CSS Values 4 §10.2：clamp(MIN, VAL, MAX) = max(MIN, min(VAL, MAX))。
pub(crate) fn compare_values<T>(name: &str, args: &[T], read: impl Fn(&T) -> f64) -> Option<f64> {
    let mut values = args.iter().map(read);
    let first = values.next()?;
    match name {
        "min" => Some(values.fold(first, f64::min)),
        "max" => Some(values.fold(first, f64::max)),
        "clamp" if args.len() == 3 => Some(first.max(values.next()?.min(values.next()?))),
        _ => None,
    }
}

/// CSS Syntax 3 §4.3.13。指数中的 e 后必须跟数字，避免把 em、ex 吞进数字。
pub(crate) fn number_end(text: &str) -> Option<usize> {
    let b = text.as_bytes();
    let mut i = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    let begin = i;
    while b.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i += 1;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    if i == begin {
        return None;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let exponent = i + 1 + usize::from(matches!(b.get(i + 1), Some(b'+' | b'-')));
        if b.get(exponent).is_some_and(u8::is_ascii_digit) {
            i = exponent;
            while b.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
        }
    }
    Some(i)
}

pub(crate) fn parse_math<T: MathValue>(source: &str, ctx: LengthContext) -> Option<T> {
    let mut p = Parser {
        src: source,
        bytes: source.as_bytes(),
        pos: 0,
        ctx,
        depth: 0,
    };
    let value = p.func()?;
    p.skip_ws();
    (p.pos == source.len()).then_some(value)
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    ctx: LengthContext,
    depth: usize,
}

impl Parser<'_> {
    fn skip_ws(&mut self) {
        while self.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn begin(&mut self) -> Option<()> {
        if self.peek() != Some(b'(') || self.depth >= 32 {
            return None;
        }
        self.pos += 1;
        self.depth += 1;
        Some(())
    }

    fn end(&mut self) -> Option<()> {
        self.skip_ws();
        if self.peek() != Some(b')') {
            return None;
        }
        self.pos += 1;
        self.depth -= 1;
        Some(())
    }

    fn func<T: MathValue>(&mut self) -> Option<T> {
        let start = self.pos;
        while self.peek().is_some_and(|b| b.is_ascii_alphabetic()) {
            self.pos += 1;
        }
        let name = self.src[start..self.pos].to_ascii_lowercase();
        self.begin()?;
        if name == "calc" {
            let v = self.sum()?;
            self.end()?;
            return Some(v);
        }
        if !matches!(name.as_str(), "min" | "max" | "clamp") {
            return None;
        }
        let mut args = vec![self.sum()?];
        self.skip_ws();
        while self.peek() == Some(b',') {
            self.pos += 1;
            args.push(self.sum()?);
            self.skip_ws();
        }
        self.end()?;
        T::comparison(&name, args)
    }

    fn sum<T: MathValue>(&mut self) -> Option<T> {
        let mut lhs: T = self.product()?;
        loop {
            let start = self.pos;
            self.skip_ws();
            let Some(op @ (b'+' | b'-')) = self.peek() else {
                break;
            };
            // CSS Values 4 §10.8，加减号两边都要有空白。product 在非乘除符前归还空白。
            if self.pos == start
                || !self
                    .bytes
                    .get(self.pos + 1)
                    .is_some_and(u8::is_ascii_whitespace)
            {
                return None;
            }
            self.pos += 1;
            lhs = lhs.binary(op, self.product()?)?;
        }
        Some(lhs)
    }

    fn product<T: MathValue>(&mut self) -> Option<T> {
        let mut lhs: T = self.primary()?;
        loop {
            let start = self.pos;
            self.skip_ws();
            let Some(op @ (b'*' | b'/')) = self.peek() else {
                self.pos = start;
                break;
            };
            self.pos += 1;
            lhs = lhs.binary(op, self.primary()?)?;
        }
        Some(lhs)
    }

    fn primary<T: MathValue>(&mut self) -> Option<T> {
        self.skip_ws();
        if self.peek() == Some(b'(') {
            self.begin()?;
            let v = self.sum()?;
            self.end()?;
            return Some(v);
        }
        let head = self.peek()?;
        if head.is_ascii_alphabetic()
            || head == b'-'
                && self
                    .bytes
                    .get(self.pos + 1)
                    .is_some_and(u8::is_ascii_alphabetic)
        {
            let start = self.pos;
            self.pos += 1;
            while self.peek().is_some_and(|v| v.is_ascii_alphabetic()) {
                self.pos += 1;
            }
            if self.peek() != Some(b'(') {
                return T::constant(&self.src[start..self.pos].to_ascii_lowercase());
            }
            self.pos = start;
            return self.func();
        }
        let start = self.pos;
        self.pos += number_end(&self.src[start..])?;
        let end = self.pos;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'%')
        {
            self.pos += 1;
        }
        let number = &self.src[start..end];
        let v = T::literal(
            number.trim_start_matches('-'),
            &self.src[end..self.pos],
            self.ctx,
        )?;
        Some(if number.starts_with('-') {
            v.negate()
        } else {
            v
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> LengthContext {
        LengthContext {
            em: 20.0,
            root_fs: 16.0,
            viewport_w: 400.0,
            viewport_h: 800.0,
            percent_base: Some(250.0),
        }
    }

    fn assert_near(actual: Option<f64>, expected: f64) {
        let v = actual.unwrap_or_else(|| panic!("期望 {expected}，实际 None"));
        assert!(
            (v - expected).abs() < 1e-9,
            "实际 {v} 与期望 {expected} 偏差过大"
        );
    }

    #[test]
    fn simple_units_and_cqw() {
        let c = ctx();
        assert_near(parse_simple_length_px("0", c), 0.0);
        assert_near(parse_simple_length_px("+0", c), 0.0);
        assert_near(parse_simple_length_px("-0", c), 0.0);
        assert_near(parse_simple_length_px("12.5px", c), 12.5);
        assert_near(parse_simple_length_px("-4PX", c), -4.0);
        assert_near(parse_simple_length_px("1.5em", c), 30.0);
        assert_near(parse_simple_length_px("2REM", c), 32.0);
        assert_near(parse_simple_length_px("10vw", c), 40.0);
        assert_near(parse_simple_length_px("5vh", c), 40.0);
        assert_near(parse_simple_length_px("10vmin", c), 40.0);
        assert_near(parse_simple_length_px("10vmax", c), 80.0);
        assert_near(parse_simple_length_px("12pt", c), 16.0);
        assert_near(parse_simple_length_px("2pc", c), 32.0);
        assert_near(parse_simple_length_px("1in", c), 96.0);
        assert_near(parse_simple_length_px("2.54cm", c), 96.0);
        assert_near(parse_simple_length_px("25.4mm", c), 96.0);
        assert_near(parse_simple_length_px("20%", c), 50.0);

        let no_pct = LengthContext {
            percent_base: None,
            ..c
        };
        assert_eq!(parse_simple_length_px("20%", no_pct), None);

        assert_near(parse_cqw("100cqw"), 100.0);
        assert_near(parse_cqw(" 50.5CQW "), 50.5);
        assert_eq!(parse_cqw("50px"), None);
        assert_eq!(parse_cqw("cqw"), None);
    }

    #[test]
    fn calc_min_max_clamp_and_precedence() {
        let c = ctx();
        assert_near(eval_length_px("calc(10px + 2 * 5px)", c), 20.0);
        assert_near(eval_length_px("calc((10px + 2px) * 3 / 2)", c), 18.0);
        assert_near(eval_length_px("calc(1rem + 1em - 2vw)", c), 28.0);
        assert_near(eval_length_px("calc(50% - 25px)", c), 100.0);
        assert_near(eval_length_px("calc(-10px + +4px)", c), -6.0);
        assert_near(eval_length_px("calc(0 + 12px)", c), 12.0);
        assert_near(eval_length_px("calc(10px - 10px)", c), 0.0);
        assert_near(eval_length_px("CALC(2 * 3rem)", c), 96.0);

        assert_near(eval_length_px("min(100px, 50%, 10vw)", c), 40.0);
        assert_near(eval_length_px("max(10px, 1em, calc(1rem + 8px))", c), 24.0);
        assert_near(eval_length_px("clamp(20px, 10vw, 32px)", c), 32.0);
        assert_near(eval_length_px("clamp(20px, 2vw, 32px)", c), 20.0);
        assert_near(eval_length_px("clamp(20px, 6vw, 32px)", c), 24.0);
        // CSS Values 4 §10.2 clamp()：MIN 大于 MAX 时 MIN 胜出。
        assert_near(eval_length_px("clamp(50px, 30px, 20px)", c), 50.0);
    }

    #[test]
    fn rejects_invalid_expressions_dimensions_and_overflow() {
        let c = ctx();
        assert_eq!(eval_length_px("", c), None);
        assert_eq!(eval_length_px("auto", c), None);
        assert_eq!(eval_length_px("12", c), None);
        // CSS Values 4 §10.8 语法：`+` / `-` 两侧必须有空白。
        assert_eq!(eval_length_px("calc(10px+5px)", c), None);
        assert_eq!(eval_length_px("calc(10px-5px)", c), None);
        // 维度非法：长度 * 长度、数 / 长度、长度 + 非零无单位数、除以零。
        assert_eq!(eval_length_px("calc(10px * 2px)", c), None);
        assert_eq!(eval_length_px("calc(10 / 2px)", c), None);
        assert_eq!(eval_length_px("calc(10px + 5)", c), None);
        assert_eq!(eval_length_px("calc(10px / 0)", c), None);
        // 无单位非零结果不是合法长度。
        assert_eq!(eval_length_px("calc(2 + 3)", c), None);
        // 参数个数与括号错误、尾随垃圾、超深嵌套、非 ASCII。
        assert_eq!(eval_length_px("clamp(10px, 20px)", c), None);
        assert_eq!(eval_length_px("clamp(10px, 20px, 30px, 40px)", c), None);
        assert_eq!(eval_length_px("calc(10px", c), None);
        assert_eq!(eval_length_px("calc(10px) extra", c), None);
        assert_eq!(eval_length_px("calc(日本語)", c), None);

        let mut deep = "10px".to_owned();
        for _ in 0..40 {
            deep = format!("calc({deep})");
        }
        assert_eq!(eval_length_px(&deep, c), None);
    }
}
