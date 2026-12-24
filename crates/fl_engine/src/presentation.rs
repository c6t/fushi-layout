//! CSS UI 4 §7、CSS Mobile Text Size Adjustment §3。控件绘制、尺寸和脚本查询
//! 共用级联结果。移动字号调整只影响排版用值，不改写继承基准。
use super::{forms::Kind, ComputedStyle, DeclKey, LineHeight};

const APPEARANCES: &[&str] = &[
    "none",
    "auto",
    "textfield",
    "menulist-button",
    "searchfield",
    "textarea",
    "checkbox",
    "radio",
    "menulist",
    "listbox",
    "meter",
    "progress-bar",
    "button",
];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum SizeAdjustment {
    #[default]
    Auto,
    Percent(f64),
}

impl SizeAdjustment {
    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "auto" => Self::Auto,
            // CSSOM 按等价的 100% 回读。与 auto 不同，none 禁止自动放大。
            "none" => Self::Percent(100.),
            _ => Self::Percent(nonnegative_percentage(value)?),
        })
    }

    fn scale(self) -> f64 {
        match self {
            Self::Percent(v) => v / 100.,
            // 布局视口就是设备上显示的 CSS 视口，宿主不把宽页面缩小到设备宽度。
            // 默认可读字号由宿主矩阵、用户缩放和作者字号共同决定，不再重复增大。
            Self::Auto => 1.,
        }
    }

    pub(crate) fn percent(self) -> Option<f64> {
        match self {
            Self::Auto => None,
            Self::Percent(p) => Some(p),
        }
    }
}

pub(crate) fn canonical(key: &str) -> Option<&'static str> {
    match key {
        "appearance" | "-webkit-appearance" => Some("appearance"),
        "text-size-adjust" | "-webkit-text-size-adjust" => Some("text-size-adjust"),
        "overflow-anchor" => Some("overflow-anchor"),
        "scrollbar-color" => Some("scrollbar-color"),
        "scrollbar-width" => Some("scrollbar-width"),
        "scrollbar-gutter" => Some("scrollbar-gutter"),
        _ => None,
    }
}

fn appearance(value: &str) -> Option<&'static str> {
    APPEARANCES.iter().copied().find(|&k| k == value)
}

pub(super) fn supports(key: &str, value: &str) -> Option<bool> {
    Some(match canonical(key)? {
        "appearance" => appearance(value).is_some(),
        "text-size-adjust" => SizeAdjustment::parse(value).is_some(),
        "overflow-anchor" => matches!(value, "auto" | "none"),
        prop => super::scrollbar_style::supports(prop, value),
    })
}

// CSSOM 保留指定值。计算式的负数在求计算值时才钳制，变量名不能转小写。
pub(crate) fn specified(key: &str, value: &str) -> Option<String> {
    let value = value.trim();
    if super::first_var(value).is_some() {
        return Some(value.to_owned());
    }
    let lower = value.to_ascii_lowercase();
    if canonical(key)? == "text-size-adjust" && lower.ends_with(')') {
        return calculated_percentage(&lower).map(|p| format!("calc({p}%)"));
    }
    if !valid(key, &lower) {
        return None;
    }
    if key.starts_with("scrollbar-") {
        return Some(super::scrollbar_style::specified(key, &lower));
    }
    if let Some(n) = lower.strip_suffix('%') {
        return Some(format!("{}%", n.parse::<f64>().ok()?));
    }
    Some(lower)
}

fn valid(key: &str, value: &str) -> bool {
    let value = value.trim().to_ascii_lowercase();
    matches!(
        value.as_str(),
        "initial" | "inherit" | "unset" | "revert" | "revert-layer"
    ) || supports(key, &value) == Some(true)
}

// 先保留诊断中的作者拼写，再归一化别名。无效字面值在级联前删除，
// 不能盖住比它低的声明（包括 revert-layer）。
pub(super) fn prepare(declarations: &mut Vec<(DeclKey, &str, &str)>) {
    declarations.retain_mut(|(_, key, value)| {
        let Some(name) = canonical(key) else {
            return true;
        };
        *key = name;
        super::first_var(value).is_some() || valid(name, value)
    });
}

// CSS Variables §3.1。计算期无效的值取 unset，不能回到较低的声明。
pub(super) fn invalid_substitution(key: &str, value: Option<&str>) -> bool {
    canonical(key).is_some() && value.is_none_or(|v| !valid(key, v))
}

impl ComputedStyle {
    pub(super) fn cascade_presentation(
        &mut self,
        parent: &Self,
        native: bool,
        declarations: &[(DeclKey, &str, &str)],
    ) {
        self.appearance = if native { "auto" } else { "none" };
        for &(_, key, raw) in declarations {
            match key {
                "appearance" => {
                    self.appearance = match raw.trim().to_ascii_lowercase().as_str() {
                        "inherit" => parent.appearance,
                        "initial" | "unset" => "none",
                        value => appearance(value).unwrap_or(self.appearance),
                    }
                }
                "text-size-adjust" => {
                    self.text_size_adjust = match raw.trim().to_ascii_lowercase().as_str() {
                        "inherit" | "unset" => parent.text_size_adjust,
                        "initial" => SizeAdjustment::Auto,
                        value => SizeAdjustment::parse(value).unwrap_or(self.text_size_adjust),
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn set_line_height(&mut self, value: LineHeight) {
        self.line_height = match value {
            // 固定长度在声明处调整一次再继承。无单位行高按后代自己的使用字号求值。
            LineHeight::LengthPx(px) if self.direct_text => {
                LineHeight::LengthPx(self.adjust_size(px))
            }
            other => other,
        }
    }

    pub(super) fn apply_text_adjustment(&mut self) {
        if self.direct_text && self.text_size_adjust != SizeAdjustment::Auto {
            self.font_size = self.adjust_size(self.font_size);
        }
    }

    fn adjust_size(&self, px: f64) -> f64 {
        let ratio = self.text_size_adjust.scale();
        if ratio == 1. {
            return px;
        }
        (px * ratio).min(f64::from(crate::fonts::MAXIMUM_ALLOWED_FONT_SIZE))
    }
}

pub(super) fn native_control(control: Option<Kind>, button: bool) -> bool {
    button || !matches!(control, None | Some(Kind::Hidden | Kind::File))
}

// 复用 CSS Values 4 §10 的表达式语法，单独跟踪百分比维数。
// 长度不能在百分比属性中使用，零也不能消去不兼容的维度。
#[derive(Clone, Copy)]
struct Term {
    value: f64,
    power: i32,
}
impl Term {
    fn new(value: f64, power: i32) -> Option<Self> {
        value.is_finite().then_some(Self { value, power })
    }
}
impl crate::css_math::MathValue for Term {
    fn literal(number: &str, unit: &str, _: crate::css_math::LengthContext) -> Option<Self> {
        let power = match unit {
            "" => 0,
            "%" => 1,
            _ => return None,
        };
        Self::new(number.parse().ok()?, power)
    }
    fn constant(name: &str) -> Option<Self> {
        Self::new(
            match name {
                "e" => std::f64::consts::E,
                "pi" => std::f64::consts::PI,
                _ => return None,
            },
            0,
        )
    }
    fn negate(self) -> Self {
        Self {
            value: -self.value,
            ..self
        }
    }
    fn binary(self, op: u8, rhs: Self) -> Option<Self> {
        let (a, b) = (self.value, rhs.value);
        match op {
            b'+' if self.power == rhs.power => Self::new(a + b, self.power),
            b'-' if self.power == rhs.power => Self::new(a - b, self.power),
            b'*' => Self::new(a * b, self.power.checked_add(rhs.power)?),
            b'/' => Self::new(a / b, self.power.checked_sub(rhs.power)?),
            _ => None,
        }
    }
    fn comparison(name: &str, args: Vec<Self>) -> Option<Self> {
        let power = args.first()?.power;
        if !args.iter().all(|v| v.power == power) {
            return None;
        }
        Self::new(
            crate::css_math::compare_values(name, &args, |v| v.value)?,
            power,
        )
    }
}

// CSS Values 4 §10.12。字面值在解析期拒绝负数，计算式在求值后才钳制。
fn nonnegative_percentage(value: &str) -> Option<f64> {
    use crate::css_math::number_end;
    if let Some(number) = value.strip_suffix('%') {
        if number_end(number)? != number.len() {
            return None;
        }
        let n = number.parse::<f64>().ok()?;
        return (n >= 0. && n.is_finite()).then_some(n);
    }
    calculated_percentage(value).map(|v| v.max(0.))
}

fn calculated_percentage(value: &str) -> Option<f64> {
    use crate::css_math::{parse_math, LengthContext};
    let v = parse_math::<Term>(
        value,
        LengthContext {
            em: 0.,
            root_fs: 0.,
            viewport_w: 0.,
            viewport_h: 0.,
            percent_base: None,
        },
    )?;
    (v.power == 1).then_some(v.value)
}

#[cfg(test)]
mod tests {
    use super::nonnegative_percentage as percent;
    #[test]
    fn expression_dimensions_and_ranges() {
        for (text, value) in [
            ("1e2%", 100.),
            ("0%", 0.),
            ("+.5%", 0.5),
            ("clamp(0%, 25% * 2, 75%)", 50.),
            ("max(-1%, -3%)", 0.),
            ("calc(150% / 100% * 40%)", 60.),
        ] {
            assert_eq!(percent(text), Some(value), "{text}");
        }
        for bad in [
            "0",
            "-1%",
            "1.%",
            "1 %",
            "calc(100% + 0px)",
            "min(10%,0)",
            "calc(0)",
            "calc(10%/10%)",
            "calc(20% * 50%)",
            "calc(100%+1%)",
            "10px",
            "1e400%",
        ] {
            assert_eq!(percent(bad), None, "{bad}");
        }
    }
}
