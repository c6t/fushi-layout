//! CSS Multi-column Layout 1 §4。规则线是多栏容器的装饰，不参与列宽、栏距、
//! 断点和内容高度的计算。三项长属性分别层叠，颜色在使用时解析 currentColor。
use super::{
    columns::Columns, custom_props, first_var, paint_color::PaintColor, parse_border_style,
    parse_border_width_token, split_top_level_ws, supports, BorderEdge, BorderLine,
    BorderLineStyle, CascadedColor, ComputedStyle, DeclKey, LengthContext,
};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Rule {
    width: f64,
    line: Option<BorderLine>,
    hidden: bool,
    color: CascadedColor,
}

impl Rule {
    const INITIAL: Self = Self {
        width: 3.,
        line: None,
        hidden: false,
        color: CascadedColor::Current,
    };

    fn width(&self) -> f64 {
        if self.line.is_some() {
            self.width
        } else {
            0.
        }
    }
    fn style(&self) -> BorderLineStyle {
        if let Some(line) = self.line {
            line.into()
        } else if self.hidden {
            BorderLineStyle::Hidden
        } else {
            BorderLineStyle::None
        }
    }
}

impl ComputedStyle {
    /// CSS Values 4 §6。线宽先按设备像素取整，再放在间隙中央。
    /// 父元素隐藏线型后的计算宽度为零，显式继承取该计算值。
    pub(super) fn finish_column_rule(&mut self, dpr: f64) {
        if let Some(rule) = self.columns.rule.as_deref_mut() {
            let scale = if dpr.is_finite() && dpr > 0. { dpr } else { 1. };
            rule.width = super::clamp_line_width(rule.width() * scale) / scale;
        }
    }

    pub(crate) fn has_column_rule(&self) -> bool {
        self.columns.rule.as_deref().is_some_and(|r| r.width() > 0.)
    }

    fn rule(&self) -> &Rule {
        self.columns.rule.as_deref().unwrap_or(&Rule::INITIAL)
    }
    pub(crate) fn column_rule(&self) -> (f64, BorderLineStyle, [u8; 4]) {
        let rule = self.rule();
        (rule.width(), rule.style(), self.used(rule.color))
    }
    pub(crate) fn painted_column_rule(&self) -> Option<(BorderEdge, Option<[f32; 4]>)> {
        let rule = self.columns.rule.as_deref()?;
        if rule.width <= 0. {
            return None;
        }
        // 线型按折叠表格边框处理。CSS 2.2 §17.6.3 中 inset 按 ridge、
        // outset 按 groove 绘制，计算值本身不变。
        let line = match rule.line? {
            BorderLine::Inset => BorderLine::Ridge,
            BorderLine::Outset => BorderLine::Groove,
            line => line,
        };
        let source = if line.three_d() {
            None
        } else {
            PaintColor::from_color(self.used_exact(rule.color)).source
        };
        Some((
            BorderEdge {
                line,
                color: self.used(rule.color),
                top_left: true,
            },
            source,
        ))
    }
}

const SHORT: &str = "column-rule";
const WIDTH: &str = "column-rule-width";
const STYLE: &str = "column-rule-style";
const COLOR: &str = "column-rule-color";
const KEYS: [&str; 3] = [WIDTH, STYLE, COLOR];

fn canonical(key: &str) -> &str {
    key.strip_prefix("-webkit-").unwrap_or(key)
}

pub(super) fn recognized(key: &str) -> bool {
    matches!(canonical(key), SHORT | WIDTH | STYLE | COLOR)
}

fn wide(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "initial" | "inherit" | "unset" | "revert" | "revert-layer"
    )
}

/// 只探测语法。预先把依赖字体和查询容器的单位换成测试长度，保留声明原文。
/// 真正求值时再用最终字体的度量和最近的查询容器。
fn is_width(token: &str) -> bool {
    if token.contains('%') {
        return false;
    }
    let ctx = supports::probe_ctx();
    let metrics;
    let raw = if super::has_metric_unit(token) {
        metrics = super::FontUnits::probe(token);
        metrics.as_str()
    } else {
        token
    };
    if super::container_query::has_cq_unit(raw) {
        let sizes = Default::default();
        let containers =
            super::container_query::CascadeContainers::new(&sizes, ctx.viewport_w, ctx.viewport_h);
        return parse_border_width_token(&containers.resolve_units(raw, true), ctx).is_some();
    }
    parse_border_width_token(raw, ctx).is_some()
}

fn split(value: &str) -> Option<[&str; 3]> {
    if wide(value) {
        return Some([value; 3]);
    }
    let tokens = split_top_level_ws(value);
    if !(1..=3).contains(&tokens.len()) {
        return None;
    }
    let mut values = [None; 3];
    for token in tokens {
        let i = if parse_border_style(token).is_some() {
            1
        } else if is_width(token) {
            0
        } else {
            CascadedColor::parse(token)?;
            2
        };
        if values[i].replace(token).is_some() {
            return None;
        }
    }
    Some(values.map(|v| v.unwrap_or("initial")))
}

pub(super) fn supported(key: &str, value: &str) -> bool {
    match canonical(key) {
        SHORT => split(value).is_some(),
        WIDTH => is_width(value),
        STYLE => parse_border_style(value).is_some(),
        COLOR => CascadedColor::parse(value).is_some(),
        _ => false,
    }
}

/// 含变量的简写在计算期分解，层叠键沿用原声明，回滚发生在三个长属性各自的来源和层。
pub(super) fn prepare<'a>(
    stream: &mut Vec<(DeclKey, &'a str, &'a str)>,
    props: &BTreeMap<String, String>,
    registry: &custom_props::PropertyRegistry,
    values: &'a mut Vec<(DeclKey, &'static str, String)>,
) {
    if !stream.iter().any(|&(_, k, _)| recognized(k)) {
        return;
    }
    for &(key, name, raw) in stream.iter() {
        if !recognized(name) {
            continue;
        }
        let pending = first_var(raw).is_some();
        let sub = pending
            .then(|| custom_props::substitute_property(raw, props, registry))
            .flatten();
        let value = if pending {
            sub.as_deref().unwrap_or("unset").trim()
        } else {
            raw
        };
        expand(values, key, canonical(name), value, pending);
    }
    stream.retain(|&(_, name, _)| !recognized(name));
    stream.extend(values.iter().map(|(key, k, v)| (*key, *k, v.as_str())));
    stream.sort_by_key(|&(key, _, _)| key);
}

/// 无效的普通声明不进入层叠。变量替换后才无效的声明仍占据原有位置。
fn expand(
    values: &mut Vec<(DeclKey, &'static str, String)>,
    key: DeclKey,
    name: &str,
    value: &str,
    pending: bool,
) {
    if name == SHORT {
        if let Some(parts) = split(value).or_else(|| pending.then_some(["unset"; 3])) {
            values.extend(
                KEYS.into_iter()
                    .zip(parts)
                    .map(|(k, v)| (key, k, v.to_owned())),
            );
        }
    } else if let Some(k) = KEYS.into_iter().find(|k| *k == name) {
        if wide(value) || supported(k, value) {
            values.push((key, k, value.to_owned()));
        } else if pending {
            values.push((key, k, "unset".to_owned()));
        }
    }
}

pub(super) fn apply(
    cols: &mut Columns,
    parent: &Columns,
    key: &str,
    value: &str,
    ctx: LengthContext,
) {
    let rule = cols.rule.get_or_insert_with(|| Box::new(Rule::INITIAL));
    let inherit = value.eq_ignore_ascii_case("inherit");
    let src = if inherit {
        Some(parent.rule.as_deref().unwrap_or(&Rule::INITIAL))
    } else if wide(value) {
        Some(&Rule::INITIAL)
    } else {
        None
    };
    match canonical(key) {
        WIDTH => {
            if let Some(r) = src {
                rule.width = if inherit { r.width() } else { r.width };
            } else if let Some(w) =
                parse_border_width_token(value, ctx).filter(|_| !value.contains('%'))
            {
                rule.width = w;
            }
        }
        STYLE => {
            if let Some(r) = src {
                rule.line = r.line;
                rule.hidden = r.hidden;
            } else if let Some((draw, _, line, hidden)) = parse_border_style(value) {
                rule.line = draw.then_some(line);
                rule.hidden = hidden;
            }
        }
        COLOR => {
            if let Some(c) = src.map(|r| r.color).or_else(|| CascadedColor::parse(value)) {
                rule.color = c;
            }
        }
        _ => {}
    }
}
