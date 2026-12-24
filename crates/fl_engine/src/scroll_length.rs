//! CSS Values 4 §10.9。计算值阶段把相对长度换成声明元素的像素，并分别合并长度和
//! 百分比。百分比基准由最终滚动口提供，不能把父元素的字号或滚动口大小当成继承值。
use super::LengthPercentage;
use crate::css_math::{
    compare_values, parse_math, parse_simple_length_px, LengthContext, MathValue,
};

enum Term {
    Number(f64),
    Linear {
        percent: Option<f64>,
        px: f64,
    },
    /// 含跨单位的 min / max / clamp，要等使用值阶段才知道哪个分支胜出。
    Deferred(String),
}

fn number(n: f64) -> String {
    if n == 0. {
        "0".into()
    } else {
        n.to_string()
    }
}

impl Term {
    fn text(&self) -> String {
        match self {
            Self::Number(x) => number(*x),
            Self::Linear { percent: None, px } => format!("{}px", number(*px)),
            Self::Linear {
                percent: Some(p),
                px,
            } if *px == 0. => format!("{}%", number(*p)),
            Self::Linear {
                percent: Some(p),
                px,
            } => {
                let op = if *px < 0. { "-" } else { "+" };
                format!("{}% {op} {}px", number(*p), number(px.abs()))
            }
            Self::Deferred(s) => s.clone(),
        }
    }

    fn scale(self, n: f64) -> Self {
        match self {
            Self::Number(x) => Self::Number(x * n),
            Self::Linear { percent, px } => Self::Linear {
                percent: percent.map(|p| p * n),
                px: px * n,
            },
            Self::Deferred(s) => Self::Deferred(format!("calc(({s}) * {})", number(n))),
        }
    }

    fn add(self, other: Self, op: u8) -> Option<Self> {
        let sign = if op == b'-' { -1. } else { 1. };
        Some(match (self, other) {
            (Self::Number(a), Self::Number(b)) => Self::Number(a + sign * b),
            (Self::Number(_), _) | (_, Self::Number(_)) => return None,
            (Self::Linear { percent: a, px: x }, Self::Linear { percent: b, px: y }) => {
                Self::Linear {
                    percent: a
                        .or(b)
                        .map(|_| a.unwrap_or_default() + sign * b.unwrap_or_default()),
                    px: x + sign * y,
                }
            }
            (left, right) => {
                let rhs = match &right {
                    Self::Linear {
                        percent: Some(_),
                        px,
                    } if *px != 0. && op == b'-' => format!("({})", right.text()),
                    _ => right.text(),
                };
                Self::Deferred(format!("calc({} {} {rhs})", left.text(), char::from(op)))
            }
        })
    }
}

impl MathValue for Term {
    fn literal(value: &str, unit: &str, ctx: LengthContext) -> Option<Self> {
        let n = value.parse::<f64>().ok().filter(|v| v.is_finite())?;
        Some(match unit {
            "" => Self::Number(n),
            "%" => Self::Linear {
                percent: Some(n),
                px: 0.,
            },
            _ => Self::Linear {
                percent: None,
                px: parse_simple_length_px(&format!("{value}{unit}"), ctx)?,
            },
        })
    }
    fn negate(self) -> Self {
        self.scale(-1.)
    }
    fn binary(self, op: u8, rhs: Self) -> Option<Self> {
        match (op, self, rhs) {
            (b'+' | b'-', left, right) => left.add(right, op),
            (b'*', Self::Number(n), x) | (b'*', x, Self::Number(n)) => Some(x.scale(n)),
            (b'/', x, Self::Number(n)) if n != 0. => Some(x.scale(n.recip())),
            _ => None,
        }
    }
    fn comparison(name: &str, args: Vec<Self>) -> Option<Self> {
        let numeric = |v: &Self| matches!(v, Self::Number(_));
        let pixels = |v: &Self| matches!(v, Self::Linear { percent: None, .. });
        let percent = |v: &Self| matches!(v,Self::Linear{percent:Some(_),px} if *px==0.);
        if args.iter().all(numeric) || args.iter().all(pixels) || args.iter().all(percent) {
            let n = compare_values(name, &args, |v| match v {
                Self::Number(x)
                | Self::Linear {
                    percent: None,
                    px: x,
                }
                | Self::Linear {
                    percent: Some(x), ..
                } => *x,
                Self::Deferred(_) => unreachable!(),
            })?;
            return Some(if args.iter().all(numeric) {
                Self::Number(n)
            } else if args.iter().all(pixels) {
                Self::Linear {
                    percent: None,
                    px: n,
                }
            } else {
                Self::Linear {
                    percent: Some(n),
                    px: 0.,
                }
            });
        }
        if args.iter().any(numeric) || (name == "clamp" && args.len() != 3) {
            return None;
        }
        let body = args.iter().map(Self::text).collect::<Vec<_>>().join(", ");
        Some(Self::Deferred(format!("{name}({body})")))
    }
}

/// 已经按原始表达式校验过维度。布局继续用原值精确求解，仅为 CSSOM 构造计算值文本。
pub(super) fn computed(v: &LengthPercentage) -> String {
    let e = match v {
        LengthPercentage::Px(n) => return format!("{}px", number(*n)),
        LengthPercentage::Percent(n) => return format!("{}%", number(*n)),
        LengthPercentage::Expr(e) => e,
    };
    match parse_math::<Term>(&e.raw, e.ctx) {
        Some(Term::Linear {
            percent: Some(p),
            px: 0.,
        }) => format!("{}%", number(p.max(0.))),
        Some(t @ Term::Linear { .. }) => format!("calc({})", t.text()),
        Some(Term::Deferred(s)) => s,
        _ => e.raw.clone(),
    }
}
