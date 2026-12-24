//! CSS Values 4 §7.4、§10、CSS Images 4 §2.2。分辨率统一成 dppx，数学运算
//! 保留量纲的指数。单位抵消后仍须检查最外层的结果是否为一个分辨率。
use crate::css_math::{compare_values, number_end, parse_math, LengthContext, MathValue};

#[derive(Debug, Clone, Copy)]
struct Quantity {
    value: f64,
    power: i32,
}

// 分辨率没有相对长度或百分比基准，长度单位由 literal 拒绝。
const CONTEXT: LengthContext = LengthContext {
    em: 0.,
    root_fs: 0.,
    viewport_w: 0.,
    viewport_h: 0.,
    percent_base: None,
};

impl MathValue for Quantity {
    fn constant(name: &str) -> Option<Self> {
        let value = match name {
            "pi" => std::f64::consts::PI,
            "e" => std::f64::consts::E,
            _ => return None,
        };
        Some(Self { value, power: 0 })
    }

    fn literal(number: &str, unit: &str, _: LengthContext) -> Option<Self> {
        let n = number.parse::<f64>().ok()?;
        let value = match unit.to_ascii_lowercase().as_str() {
            "" | "x" | "dppx" => n,
            "dpi" => n / 96.,
            "dpcm" => n * 2.54 / 96.,
            _ => return None,
        };
        value.is_finite().then_some(Self {
            value,
            power: i32::from(!unit.is_empty()),
        })
    }

    fn negate(self) -> Self {
        Self {
            value: -self.value,
            ..self
        }
    }

    fn binary(self, op: u8, rhs: Self) -> Option<Self> {
        let (a, b) = (self.value, rhs.value);
        let (value, power) = match op {
            b'+' if self.power == rhs.power => (a + b, self.power),
            b'-' if self.power == rhs.power => (a - b, self.power),
            b'*' => (a * b, self.power.checked_add(rhs.power)?),
            b'/' if b != 0. => (a / b, self.power.checked_sub(rhs.power)?),
            _ => return None,
        };
        value.is_finite().then_some(Self { value, power })
    }

    fn comparison(name: &str, args: Vec<Self>) -> Option<Self> {
        let power = args.first()?.power;
        if args.iter().any(|q| q.power != power) {
            return None;
        }
        let value = compare_values(name, &args, |q| q.value)?;
        Some(Self { value, power })
    }
}

pub(super) fn parse(raw: &str) -> Option<f64> {
    if let Some(end) = number_end(raw) {
        let (number, unit) = raw.split_at(end);
        let q = Quantity::literal(number, unit, CONTEXT)?;
        return (q.power == 1 && q.value >= 0.).then_some(q.value);
    }
    let q = parse_math::<Quantity>(raw, CONTEXT)?;
    // CSS Values 4 §10.12：函数在计算值时才按取值范围截断。
    (q.power == 1).then_some(q.value.max(0.))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_units_and_check_result_dimension() {
        for (token, n) in [
            ("192dpi", 2.),
            ("1.5e0x", 1.5),
            ("min(2x,calc(1dppx + 48dpi))", 1.5),
            ("clamp(1x, 2 * 120dpi, 2dppx)", 2.),
            ("calc(192dpi * 2x / 4dppx)", 1.),
            ("calc(0dppx * -1)", 0.),
            ("calc(1x - 2x)", 0.),
        ] {
            assert_eq!(parse(token), Some(n), "{token}");
        }
        for token in [
            "1",
            "-1x",
            "calc(1x + 1)",
            "min(1x,2px)",
            "calc(2x / 1x)",
            "calc(1x * 2x)",
            "calc(1x / 0)",
            "1e99999x",
        ] {
            assert_eq!(parse(token), None, "{token}");
        }
    }
}
