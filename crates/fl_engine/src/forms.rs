//! HTML 表单控件（HTML §15.5.x 的呈现规则），行为与 Chromium 158 Linux 一致。下列上游文件只用来确认
//! 行为与可观察的默认值（其中 Blink 的 LGPL 文件不取代码、表或注释，取值以 Chrome 实测为准）：
//! - UA 默认值：`third_party/blink/renderer/core/html/resources/html.css` 与 `linux.css`
//!   （`AppearanceBase` 未启用，取 `@supports not blink-feature(AppearanceBase)` 分支）。
//! - 主题调整：`core/layout/layout_theme.cc`（`AdjustStyle`、`IsControlStyled`）与
//!   `layout_theme_default.cc`（下拉框内部留白）。
//! - 固有尺寸：`core/layout/layout_box.cc`（`DefaultIntrinsicContentInlineSize` /
//!   `DefaultIntrinsicContentBlockSize`）与 `core/layout/forms/layout_text_control.cc`。
//! - 原生外观：`ui/native_theme/native_theme_base.cc`（`NativeThemeBase::Paint*`）与
//!   `core/paint/theme_painter_default.cc`；颜色取 `ui/color/color_provider_utils.cc`
//!   的 `CompleteDefaultWebNativeRendererColorIdsDefinition`。
//!
//! 控件的 UA 影子树（文本框内部编辑区、下拉框显示项、按钮标签）在排版副本里生成，
//! 真实子节点移入不显示的容器：导出仍按源 DOM 输出它们（矩形为空，与 Chromium 的
//! 影子树一致），绘制则只看到影子内容。
use super::{
    button, ComputedStyle, Direction, Display, DomTree, LengthOrAuto, LineHeight, NodeId, NodeKind,
    OverflowWrap, Pseudo, WhiteSpace,
};
use crate::dom::DomNode;
use crate::fonts::{FontMetrics, FontRegistry};
use crate::fragments::Rect;
use crate::frame::{Clip, Command, Scene};
use rustybuzz::ttf_parser;
use std::collections::BTreeMap;

#[path = "forms_listbox.rs"]
mod listbox;
#[path = "forms_temporal.rs"]
pub(crate) mod temporal;
#[path = "forms_widgets.rs"]
mod widgets;

pub(super) use listbox::item_declarations as listbox_item_declarations;
pub(super) use widgets::file_button_declarations;

/// 控件种类。图片输入（`type=image`）按替换元素另行处理，不在这里建模。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// 单行文本框（text / search / email / url / tel 及未知类型）。
    Text,
    /// `type=number`：文本框外加装饰容器与上下调节按钮（`TextFieldInputType::CreateShadowSubtree`）。
    Number,
    Password,
    TextArea,
    /// 下拉菜单式 select（`HTMLSelectElement::UsesMenuList`）。
    Select,
    /// 列表框式 select（`multiple` 或 `size > 1`，`ListBoxSelectType`），见 `forms_listbox.rs`。
    ListBox,
    /// 多字段日期 / 时间输入（`MultipleFieldsTemporalInputTypeView`），见 `forms_temporal.rs`。
    Temporal(temporal::Type),
    /// `type=color`：方形按钮外观加色块（`ColorInputType`），见 `forms_widgets.rs`。
    Color,
    /// `type=file`：上传按钮加状态文字（`FileInputType`），见 `forms_widgets.rs`。
    File,
    /// 影子元素 `::-webkit-calendar-picker-indicator`（只出现在排版副本里）。
    PickerIndicator(temporal::Type),
    /// 影子元素 `::-webkit-inner-spin-button`；`true` 表示宿主处于可见状态（聚焦且可编辑）。
    SpinButton(bool),
    /// 影子元素 `::-webkit-datetime-edit`：宽度由各字段的最大宽度合成
    /// （`DateTimeEditElement::CustomStyleForLayoutObject`）。
    DateTimeEdit,
    /// `input type=button | submit | reset`，外观与 `<button>` 共用 `button::Button`。
    InputButton,
    Checkbox,
    Radio,
    Range,
    Progress,
    Meter,
    Hidden,
}

impl Kind {
    pub(crate) fn of(dom: &DomTree, id: NodeId) -> Option<Self> {
        match dom.tag_name(id)? {
            "textarea" => Some(Self::TextArea),
            "progress" => Some(Self::Progress),
            "meter" => Some(Self::Meter),
            "select" => {
                let size = dom.attr(id, "size").and_then(non_negative).unwrap_or(0);
                Some(if dom.attr(id, "multiple").is_none() && size <= 1 {
                    Self::Select
                } else {
                    Self::ListBox
                })
            }
            "input" => {
                let ty = dom
                    .attr(id, "type")
                    .map(|t| t.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                Some(match ty.as_str() {
                    "checkbox" => Self::Checkbox,
                    "radio" => Self::Radio,
                    "range" => Self::Range,
                    "hidden" => Self::Hidden,
                    "password" => Self::Password,
                    "button" | "submit" | "reset" => Self::InputButton,
                    "number" => Self::Number,
                    "color" => Self::Color,
                    "file" => Self::File,
                    "image" => return None,
                    other => match temporal::Type::parse(other) {
                        Some(t) => Self::Temporal(t),
                        None => Self::Text,
                    },
                })
            }
            _ => None,
        }
    }

    /// 内容由 UA 影子树提供，真实子节点（progress / meter 的后备内容、textarea 的
    /// 默认值文本、select 的 option）不参与排版。
    fn has_shadow(self) -> bool {
        !matches!(
            self,
            Self::Checkbox
                | Self::Radio
                | Self::Range
                | Self::Hidden
                | Self::PickerIndicator(_)
                | Self::SpinButton(_)
                | Self::DateTimeEdit
        )
    }

    /// 单行文本框一族（共用内部编辑区、行高锁定与文本框外观）。
    pub(crate) fn text_like(self) -> bool {
        matches!(self, Self::Text | Self::Number | Self::Password)
    }

    /// 带内部文字行（`-internal-align-content-block: center` 或 select 的 flex 居中）。
    fn centers_content(self) -> bool {
        // html.css：除 file / image / checkbox / radio 外的 input 都带 `-internal-align-content-block: center`。
        self.text_like()
            || matches!(
                self,
                Self::Select | Self::InputButton | Self::Range | Self::Temporal(_) | Self::Color
            )
    }
}

/// HTML 非负整数解析（前导空白、可选 `+`、数字前缀）。
fn non_negative(raw: &str) -> Option<u32> {
    let s = raw.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let s = s.strip_prefix('+').unwrap_or(s);
    let len = s.bytes().take_while(u8::is_ascii_digit).count();
    s[..len].parse().ok()
}

/// HTML「浮点数值解析规则」：跳过前导空白，取最长的合法数字前缀。
fn float_attr(dom: &DomTree, id: NodeId, name: &str) -> Option<f64> {
    let s = dom
        .attr(id, name)?
        .trim_start_matches(|c: char| c.is_ascii_whitespace());
    let b = s.as_bytes();
    let mut i = 0;
    if b.first() == Some(&b'-') {
        i = 1;
    }
    let int_start = i;
    while b.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    let mut digits = i > int_start;
    if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i += 1;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        digits = true;
    }
    if !digits {
        return None;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(b.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        if b.get(j).is_some_and(u8::is_ascii_digit) {
            while b.get(j).is_some_and(u8::is_ascii_digit) {
                j += 1;
            }
            i = j;
        }
    }
    s[..i].parse::<f64>().ok().filter(|v| v.is_finite())
}

/// meter 当前值所在区域的好坏程度（HTML §4.10.14 的 optimum / suboptimal / even less good
/// region），决定量规的配色。非 meter 控件恒为 `Optimal`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MeterBand {
    Optimal,
    Suboptimal,
    EvenLessGood,
}

/// 计算后的控件状态。勾选、禁用与取值都来自 DOM 属性：脚本交互（fl_script）把当前状态
/// 写回属性，静态快照与浏览器里的实时状态因此画法一致。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Control {
    pub(crate) kind: Kind,
    /// 有效外观不为 none（作者未写 `appearance: none`）。
    appearance: bool,
    /// 主题接手背景与边框（`IsControlStyled` 为假）；为假时按普通盒绘制 CSS 背景与边框。
    themed: bool,
    dark: bool,
    disabled: bool,
    checked: bool,
    /// 宿主同时匹配 `:focus` 与 `:read-write`（自动聚焦、未禁用、非只读）。
    /// 决定 number 调节按钮的 `opacity`（html.css `input:enabled:read-write:-webkit-any(:focus,:hover)`）。
    active: bool,
    /// range 的值位置、progress 的进度（负数为不确定态）、meter 的比例，均在 0..=1。
    position: f64,
    region: MeterBand,
}

impl Control {
    pub(crate) fn themed(self) -> bool {
        self.themed
    }

    /// 影子树里的部件（日期编辑区、日历图标、调节按钮）：沿用宿主的配色与禁用状态，
    /// 外观由各自的绘制规则负责，不走 CSS 背景与边框的主题接手。
    fn shadow(self, kind: Kind) -> Self {
        Self {
            kind,
            appearance: true,
            themed: false,
            checked: false,
            position: 0.,
            region: MeterBand::Optimal,
            ..self
        }
    }
}

/// 作者样式是否接手控件外观（`LayoutTheme::IsControlStyled`）。
fn styled<'a>(kind: Kind, author: impl Iterator<Item = (&'a str, &'a str)>) -> bool {
    let mut styled = false;
    for (key, _) in author {
        match key {
            "background" | "background-color" | "background-image" => styled = true,
            "box-shadow"
                if matches!(
                    kind,
                    Kind::Text
                        | Kind::Number
                        | Kind::Password
                        | Kind::TextArea
                        | Kind::Select
                        | Kind::Temporal(_)
                ) =>
            {
                styled = true
            }
            _ if key.starts_with("border")
                && !matches!(key, "border-collapse" | "border-spacing") =>
            {
                styled = true
            }
            _ => {}
        }
    }
    // 复选框、单选框与滑块不受作者背景和边框影响，主题照常绘制。
    styled && !matches!(kind, Kind::Checkbox | Kind::Radio | Kind::Range)
}

/// 控件 UA 声明（html.css / linux.css 中按类型与状态的规则）。以 UA 普通层、高于标签选择器的
/// 特异度注入级联，作者声明照常覆盖。返回 `(是否 !important, 属性, 值)`。
pub(super) fn ua_declarations(
    kind: Kind,
    dark: bool,
    disabled: bool,
) -> Vec<(bool, &'static str, &'static str)> {
    let field = if dark { "#3b3b3b" } else { "#ffffff" };
    let field_text = if dark { "#ffffff" } else { "#000000" };
    let mut out: Vec<(bool, &'static str, &'static str)> = Vec::new();
    let mut push = |key: &'static str, value: &'static str| out.push((false, key, value));
    match kind {
        Kind::Text | Kind::Number | Kind::Password | Kind::Temporal(_) => {
            push("padding", "1px 2px");
            push(
                "border",
                if dark {
                    "2px inset #858585"
                } else {
                    "2px inset #767676"
                },
            );
            push("background-color", field);
            push("color", field_text);
            if matches!(kind, Kind::Temporal(_)) {
                // input_multiple_fields.css：多字段日期 / 时间输入的内边距与等宽字族。
                push("padding", "0");
                push("padding-inline-start", "1px");
                push("font-family", "monospace");
            }
        }
        Kind::ListBox => listbox::host_declarations(dark, disabled, &mut push),
        Kind::Color => {
            // html.css `input[type="color" i]`：方形按钮外观的固定尺寸、边框与内边距。
            // 前景与背景（ButtonText / ButtonFace，含禁用态）由 `Button::init` 给出，原生底板由
            // `Button::paint`（NativeThemeBase::PaintButton）绘制。边框分项声明，不触发
            // `Button::border` 的立体边框配色。
            push("box-sizing", "border-box");
            push("width", "50px");
            push("height", "27px");
            push("border-width", "1px");
            push("border-style", "solid");
            push(
                "border-color",
                match (dark, disabled) {
                    (false, false) => "#767676",
                    (true, false) => "#6b6b6b",
                    (false, true) => "rgba(118, 118, 118, 0.3)",
                    (true, true) => "rgba(195, 195, 195, 0.3)",
                },
            );
            push("padding", "1px 2px");
        }
        Kind::File => {
            // html.css `input[type="file" i]`：外观为 none，内边距、背景与边框回到初始值，颜色继承。
            push("padding", "0");
            push("border", "none");
            push("background-color", "transparent");
            push("color", "inherit");
            push("white-space", "pre");
        }
        Kind::TextArea => {
            push(
                "border",
                if dark {
                    "1px solid #858585"
                } else {
                    "1px solid #767676"
                },
            );
            push("padding", "2px");
            push("background-color", field);
            push("color", field_text);
            push("white-space", "pre-wrap");
            push("overflow-wrap", "break-word");
            // StyleAdjuster：textarea 的 overflow: visible 计算为 auto。
            push("overflow", "auto");
        }
        Kind::Select => {
            push("box-sizing", "border-box");
            push("white-space", "pre");
            push("color", field_text);
            // linux.css：弹出式下拉框的背景为 ButtonFace。
            push("background-color", if dark { "#6b6b6b" } else { "#efefef" });
            push(
                "border",
                if dark {
                    "1px solid #858585"
                } else {
                    "1px solid #767676"
                },
            );
            push("border-radius", "0");
            if disabled {
                push("opacity", "0.7");
                push("color", if dark { "#aaaaaa" } else { "#808080" });
                push("border-color", "rgba(118, 118, 118, 0.3)");
            }
        }
        Kind::InputButton => {
            push("box-sizing", "border-box");
            push("padding", "1px 6px");
            push("border", "2px outset");
            push("text-align", "center");
            push("white-space", "pre");
        }
        Kind::Checkbox | Kind::Radio => {
            push("padding", "0");
            push("border", "none");
            push("background-color", "transparent");
            push("box-sizing", "border-box");
            push(
                "margin",
                if kind == Kind::Checkbox {
                    "3px 3px 3px 4px"
                } else {
                    "3px 3px 0 5px"
                },
            );
        }
        Kind::Range => {
            push("padding", "0");
            push("border", "none");
            push("margin", "2px");
            push("color", if disabled { "#c5c5c5" } else { "#9d968e" });
        }
        Kind::Progress | Kind::Meter => {
            push("box-sizing", "border-box");
            push("display", "inline-block");
            push("height", "1em");
            push(
                "width",
                if kind == Kind::Progress {
                    "10em"
                } else {
                    "5em"
                },
            );
            push("vertical-align", "-0.2em");
        }
        Kind::Hidden | Kind::PickerIndicator(_) | Kind::SpinButton(_) | Kind::DateTimeEdit => {}
    }
    if disabled && (kind.text_like() || matches!(kind, Kind::TextArea | Kind::Temporal(_))) {
        push(
            "background-color",
            if dark {
                "rgba(59, 59, 59, 0.3)"
            } else {
                "rgba(239, 239, 239, 0.3)"
            },
        );
        push("color", if dark { "#aaaaaa" } else { "#545454" });
        push("border-color", "rgba(118, 118, 118, 0.3)");
    }
    // html.css：除复选框、单选框、滑块外的 input 一律 `overflow: clip !important`。
    if kind.text_like()
        || matches!(
            kind,
            Kind::InputButton | Kind::Temporal(_) | Kind::Color | Kind::File
        )
    {
        out.push((true, "overflow", "clip"));
    }
    if kind == Kind::File {
        out.push((true, "text-align", "start"));
    }
    if kind == Kind::Select {
        out.push((true, "overflow", "clip"));
    }
    if kind == Kind::Hidden {
        out.push((true, "display", "none"));
    }
    out
}

/// 级联前记录控件状态。作者声明只用于判定外观是否被接手。
pub(super) fn init<'a>(
    style: &mut ComputedStyle,
    dom: &DomTree,
    id: NodeId,
    kind: Kind,
    author: impl Iterator<Item = (&'a str, &'a str)>,
) {
    let appearance = style.appearance != "none";
    // menulist-button 保留下拉箭头，边框和底色按普通 CSS 盒绘制。
    let styled =
        styled(kind, author) || (kind == Kind::Select && style.appearance == "menulist-button");
    let disabled = button::disabled(dom, id);
    let checked = matches!(kind, Kind::Checkbox | Kind::Radio) && dom.attr(id, "checked").is_some();
    let (position, region) = match kind {
        Kind::Range => (range_position(dom, id), MeterBand::Optimal),
        Kind::Progress => (progress_position(dom, id), MeterBand::Optimal),
        Kind::Meter => meter_state(dom, id),
        _ => (0., MeterBand::Optimal),
    };
    // 列表框由 CSS 绘制背景与边框（ThemePainter 对 kListbox 返回 true）；file 的 UA 外观为 none。
    let themed = appearance
        && !styled
        && !matches!(
            kind,
            Kind::Meter
                | Kind::InputButton
                | Kind::Hidden
                | Kind::ListBox
                | Kind::File
                | Kind::Color
        );
    let active = button::autofocus(dom, id) && !disabled && dom.attr(id, "readonly").is_none();
    style.control = Some(Control {
        kind,
        appearance,
        themed,
        dark: style.dark_scheme,
        disabled,
        checked,
        active,
        position,
        region,
    });
}

/// 级联后的主题调整（`LayoutTheme::AdjustStyle`）。
pub(super) fn adjust(style: &mut ComputedStyle) {
    let Some(control) = style.control else {
        return;
    };
    // IsLaidOutAsWidget：控件的行内显示改为 inline-block。
    if style.display == Display::Inline {
        style.display = Display::InlineBlock;
    }
    if !control.appearance {
        return;
    }
    match control.kind {
        // AdjustCheckboxStyle / AdjustRadioStyle：清除内边距与边框。
        Kind::Checkbox | Kind::Radio => {
            style.padding = [0.; 4];
            style.border_width = [0.; 4];
        }
        // AdjustMenuListStyle 与 AdjustPushButtonStyle：行高锁定为 normal。
        Kind::Select | Kind::InputButton => style.line_height = LineHeight::Normal,
        _ => {}
    }
}

/// range 的值位置（HTML §4.10.5.1.13：默认取中点，按步长对齐后夹在 [min, max]）。
///
/// 对齐 Blink `RangeInputType::CreateStepRange` 与 `StepRange::ClampValue`：步长基准取
/// 合法的 min，否则取 value 属性，否则为 0；先夹进 [min, max]，按基准四舍五入到步长倍数，
/// 越界时只回退或前进一步，仍越界（步长过大或超出浮点精度）就用夹取后的原值。
fn range_position(dom: &DomTree, id: NodeId) -> f64 {
    let min = float_attr(dom, id, "min").unwrap_or(0.);
    // EnsureMaximum：max 小于 min 时取 min。
    let max = float_attr(dom, id, "max").unwrap_or(100.).max(min);
    let in_range = float_attr(dom, id, "value")
        .unwrap_or(min + (max - min) / 2.)
        .clamp(min, max);
    let step = match dom.attr(id, "step") {
        Some(s) if s.trim().eq_ignore_ascii_case("any") => None,
        _ => Some(
            float_attr(dom, id, "step")
                .filter(|s| *s > 0.)
                .unwrap_or(1.),
        ),
    };
    let value = match step {
        None => in_range,
        Some(step) => {
            // FindStepBase：min 属性 → value 属性 → 默认 0。
            let base = float_attr(dom, id, "min")
                .or_else(|| float_attr(dom, id, "value"))
                .unwrap_or(0.);
            clamp_to_step(in_range, base, step, min, max)
        }
    };
    if max > min {
        (value - min) / (max - min)
    } else {
        0.
    }
}

/// `StepRange::ClampValue` 的有步长分支：`in_range` 已在 [min, max] 内。
fn clamp_to_step(in_range: f64, base: f64, step: f64, min: f64, max: f64) -> f64 {
    let rounded = base + ((in_range - base) / step).round() * step;
    let clamped = if rounded > max {
        rounded - step
    } else if rounded < min {
        rounded + step
    } else {
        rounded
    };
    if clamped < min || clamped > max || !clamped.is_finite() {
        in_range
    } else {
        clamped
    }
}

/// progress 的进度；没有合法 value 时为不确定态（返回 -1）。
fn progress_position(dom: &DomTree, id: NodeId) -> f64 {
    let max = float_attr(dom, id, "max").filter(|m| *m > 0.).unwrap_or(1.);
    match float_attr(dom, id, "value") {
        Some(v) => v.clamp(0., max) / max,
        None => -1.,
    }
}

/// 量规被 low、high 两个边界分成的三段：低段 [min, low]、中段 [low, high]、高段 [high, max]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MeterSegment {
    Low,
    Middle,
    High,
}

/// 点 `x` 落在哪一段。恰好落在 low 或 high 上的点同属两段，归入离 `toward` 更近的那一段；
/// `toward` 为 `None` 时归中段。
fn meter_segment(x: f64, low: f64, high: f64, toward: Option<MeterSegment>) -> MeterSegment {
    if x < low {
        MeterSegment::Low
    } else if x > high {
        MeterSegment::High
    } else if x == low && toward == Some(MeterSegment::Low) {
        MeterSegment::Low
    } else if x == high && toward == Some(MeterSegment::High) {
        MeterSegment::High
    } else {
        MeterSegment::Middle
    }
}

/// HTML §4.10.14（<https://html.spec.whatwg.org/multipage/form-elements.html#the-meter-element>）：
/// optimum 所在的段是最佳区域；optimum 落在中段（含边界）时低段与高段都只是次佳，落在低段或
/// 高段时中段次佳、另一端的段更差。于是区域只取决于当前值所在段与 optimum 所在段相隔几段：
/// 0 段为最佳、1 段为次佳、2 段为更差。规范没有细分恰在边界上的值，这里归入靠近 optimum 的
/// 一段，与 Chrome 158 一致。各参数已按规范的边界规则夹取（min ≤ low ≤ high ≤ max）。
fn meter_band(value: f64, low: f64, high: f64, optimum: f64) -> MeterBand {
    let best = meter_segment(optimum, low, high, None);
    let here = meter_segment(value, low, high, Some(best));
    match (here as i8 - best as i8).unsigned_abs() {
        0 => MeterBand::Optimal,
        1 => MeterBand::Suboptimal,
        _ => MeterBand::EvenLessGood,
    }
}

/// meter 的比例与区域（HTML §4.10.14 的边界规则，区域见 `meter_band`）。
fn meter_state(dom: &DomTree, id: NodeId) -> (f64, MeterBand) {
    let min = float_attr(dom, id, "min").unwrap_or(0.);
    let max = float_attr(dom, id, "max").unwrap_or(1.).max(min);
    let value = float_attr(dom, id, "value").unwrap_or(0.).clamp(min, max);
    let low = float_attr(dom, id, "low").unwrap_or(min).clamp(min, max);
    let high = float_attr(dom, id, "high").unwrap_or(max).clamp(low, max);
    let optimum = float_attr(dom, id, "optimum")
        .unwrap_or((min + max) / 2.)
        .clamp(min, max);
    let region = meter_band(value, low, high, optimum);
    let position = if max > min {
        (value - min) / (max - min)
    } else {
        0.
    };
    (position, region)
}

// ---------------------------------------------------------------------------
// select 的选项

/// select 的选项列表：子 option 与子 optgroup 下的 option（HTML「list of options」）。
/// 排版副本里下拉框的真实子节点已被 `hide_children` 搬进不显示的容器，这里穿过该容器读取，
/// 让源 DOM 与排版副本得到同一份列表（`MenuListIntrinsicInlineSize` 按全部选项取最宽）。
fn options(dom: &DomTree, select: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    collect_options(dom, select, &mut out);
    out
}

fn collect_options(dom: &DomTree, parent: NodeId, out: &mut Vec<NodeId>) {
    for &c in &dom.node(parent).children {
        match dom.tag_name(c) {
            Some(HIDDEN_HOLDER) => collect_options(dom, c, out),
            Some("option") => out.push(c),
            Some("optgroup") => out.extend(
                dom.node(c)
                    .children
                    .iter()
                    .copied()
                    .filter(|&o| dom.tag_name(o) == Some("option")),
            ),
            _ => {}
        }
    }
}

fn option_disabled(dom: &DomTree, option: NodeId) -> bool {
    dom.attr(option, "disabled").is_some()
        || dom.node(option).parent.is_some_and(|p| {
            dom.tag_name(p) == Some("optgroup") && dom.attr(p, "disabled").is_some()
        })
}

/// 单选下拉框当前选中的 option：最后一个带 `selected` 的选项；都没有时取第一个未禁用的选项
/// （HTML「selectedness setting algorithm」）。
pub(crate) fn selected_option(dom: &DomTree, select: NodeId) -> Option<NodeId> {
    let list = options(dom, select);
    list.iter()
        .rev()
        .copied()
        .find(|&o| dom.attr(o, "selected").is_some())
        .or_else(|| list.iter().copied().find(|&o| !option_disabled(dom, o)))
}

/// `:checked`：勾选的复选框 / 单选框，或被选中的 option。
pub(super) fn matches_checked(dom: &DomTree, id: NodeId) -> bool {
    match dom.tag_name(id) {
        Some("input") => {
            matches!(Kind::of(dom, id), Some(Kind::Checkbox | Kind::Radio))
                && dom.attr(id, "checked").is_some()
        }
        Some("option") => {
            let mut select = dom.node(id).parent;
            if select.is_some_and(|p| dom.tag_name(p) == Some("optgroup")) {
                select = select.and_then(|p| dom.node(p).parent);
            }
            match select.and_then(|s| Kind::of(dom, s).map(|k| (s, k))) {
                Some((s, Kind::Select)) => selected_option(dom, s) == Some(id),
                Some((s, Kind::ListBox)) => listbox::option_checked(dom, s, id),
                _ => dom.attr(id, "selected").is_some(),
            }
        }
        _ => false,
    }
}

/// 子孙文本按树序拼接。
fn text_content(dom: &DomTree, id: NodeId, out: &mut String) {
    for &c in &dom.node(id).children {
        match &dom.node(c).kind {
            NodeKind::Text(t) => out.push_str(t),
            NodeKind::Element { .. } => text_content(dom, c, out),
            _ => {}
        }
    }
}

/// option 的标签：非空 `label` 属性，否则为去除并折叠 ASCII 空白后的文本。
fn option_label(dom: &DomTree, option: NodeId) -> String {
    if let Some(label) = dom.attr(option, "label").filter(|l| !l.is_empty()) {
        return label.to_owned();
    }
    let mut raw = String::new();
    text_content(dom, option, &mut raw);
    raw.split(|c: char| c.is_ascii_whitespace())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// 影子内容的文字，以及它是否为占位符。
fn shadow_text(dom: &DomTree, id: NodeId, kind: Kind) -> Option<(String, bool)> {
    let strip_newlines = |s: &str| {
        s.chars()
            .filter(|c| !matches!(c, '\r' | '\n'))
            .collect::<String>()
    };
    let placeholder = |normalize: &dyn Fn(&str) -> String| {
        dom.attr(id, "placeholder")
            .map(normalize)
            .filter(|p| !p.is_empty())
            .map_or((String::new(), false), |p| (p, true))
    };
    match kind {
        Kind::Text | Kind::Number | Kind::Password => {
            let value = strip_newlines(dom.attr(id, "value").unwrap_or(""));
            if value.is_empty() {
                return Some(placeholder(&strip_newlines));
            }
            // -webkit-text-security: disc，每个字符显示为 U+2022。
            Some(if kind == Kind::Password {
                (value.chars().map(|_| '\u{2022}').collect(), false)
            } else {
                (value, false)
            })
        }
        Kind::TextArea => {
            let normalize = |s: &str| s.replace("\r\n", "\n").replace('\r', "\n");
            let mut raw = String::new();
            for &c in &dom.node(id).children {
                if let NodeKind::Text(t) = &dom.node(c).kind {
                    raw.push_str(t);
                }
            }
            let value = normalize(&raw);
            if value.is_empty() {
                return Some(placeholder(&normalize));
            }
            Some((value, false))
        }
        Kind::Select => Some((
            selected_option(dom, id).map_or_else(String::new, |o| option_label(dom, o)),
            false,
        )),
        Kind::InputButton => Some((label(dom, id), false)),
        _ => None,
    }
}

impl DomTree {
    /// 按钮型 input 绘制的文字。不要把密码、文件或普通输入框的值当作按钮名称。
    pub fn input_button_label(&self, id: NodeId) -> Option<String> {
        (id < self.nodes.len() && Kind::of(self, id) == Some(Kind::InputButton))
            .then(|| label(self, id))
    }
}

/// 按钮型 input 的标签：value 属性；缺省时 submit / reset 用 Chromium 的默认文字。
fn label(dom: &DomTree, id: NodeId) -> String {
    if let Some(value) = dom.attr(id, "value") {
        return value.to_owned();
    }
    match dom
        .attr(id, "type")
        .map(|t| t.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("submit") => "Submit".into(),
        Some("reset") => "Reset".into(),
        _ => String::new(),
    }
}

// ---------------------------------------------------------------------------
// 影子内容

/// 单行文本框内部编辑区的行高（`TextControlInnerEditorElement::CreateInnerEditorStyle`）：
/// 小于字号，或作者给了比行高更高的固定 / 百分比高度时退回 normal。
pub(crate) fn inner_line_height(host: &ComputedStyle) -> LineHeight {
    let px = match host.line_height {
        LineHeight::Normal => return LineHeight::Normal,
        LineHeight::Number(n) => n * host.font_size,
        LineHeight::LengthPx(px) => px,
    };
    let tall = match host.height {
        LengthOrAuto::Px(h) => h > px,
        LengthOrAuto::Percent(_) | LengthOrAuto::Calc { .. } => true,
        _ => false,
    };
    if host.font_size >= px || tall {
        LineHeight::Normal
    } else {
        host.line_height
    }
}

fn inner_style(host: &ComputedStyle, control: Control, placeholder: bool) -> ComputedStyle {
    // 占位文字是影子树里的 `::placeholder` 元素（Blink `HTMLInputElement::UpdatePlaceholderText`），
    // 以控件为继承来源独立级联（UA 规则与作者规则，见 pseudo_style.rs）；没有级联结果时按
    // html.css 的 UA 规则取值。
    let cascaded = placeholder
        .then(|| {
            host.generated
                .iter()
                .find(|(kind, _, s)| *kind == Pseudo::Placeholder && s.display != Display::None)
        })
        .flatten();
    let mut s = match cascaded {
        Some((_, _, style)) => style.clone(),
        None => ComputedStyle::inherit_from(host),
    };
    s.display = Display::Block;
    match control.kind {
        Kind::Text | Kind::Number | Kind::Password => {
            s.white_space = WhiteSpace::Pre;
            s.overflow_wrap = OverflowWrap::Normal;
            s.line_height = inner_line_height(host);
        }
        Kind::Select => {
            s.white_space = WhiteSpace::Pre;
            // LayoutThemeDefault::PopupInternalPadding*：起始 4px，末端 1px 加箭头区 15px，上下 1px。
            if control.appearance {
                let (start, end) = (4., 16.);
                s.padding = if host.direction == Direction::Rtl {
                    [1., start, 1., end]
                } else {
                    [1., end, 1., start]
                };
            }
        }
        Kind::InputButton => s.white_space = WhiteSpace::Pre,
        _ => {}
    }
    if placeholder {
        // html.css `::-webkit-input-placeholder`：颜色 #757575（已由级联给出时以级联为准），行高 initial。
        if cascaded.is_none() {
            s.color = [0x75, 0x75, 0x75, 255];
        }
        s.line_height = LineHeight::Normal;
    }
    s
}

type Styles = BTreeMap<NodeId, ComputedStyle>;

pub(super) fn needs_shadow(styles: &Styles) -> bool {
    styles
        .values()
        .any(|s| s.display != Display::None && s.control.is_some_and(|c| c.kind.has_shadow()))
}

fn push_element(tree: &mut DomTree, parent: NodeId, tag: &str) -> NodeId {
    let id = tree.nodes.len();
    tree.nodes.push(DomNode {
        id,
        parent: Some(parent),
        children: Vec::new(),
        kind: NodeKind::Element {
            tag: tag.into(),
            attrs: BTreeMap::new(),
        },
    });
    tree.nodes[parent].children.push(id);
    id
}

/// 在 `parent` 末尾追加文字节点（空串不建节点）。
fn push_text(tree: &mut DomTree, parent: NodeId, text: String) {
    if text.is_empty() {
        return;
    }
    let child = tree.nodes.len();
    tree.nodes.push(DomNode {
        id: child,
        parent: Some(parent),
        children: Vec::new(),
        kind: NodeKind::Text(text),
    });
    tree.nodes[parent].children.push(child);
}

/// 排版副本里收纳控件真实子节点的不显示容器的标签名。
const HIDDEN_HOLDER: &str = "::-internal-hidden";

/// 把 `children` 移进 `parent` 下一个不显示的容器：真实子节点不参与排版与绘制，
/// 导出仍按源 DOM 输出它们。
fn hide_children(
    tree: &mut DomTree,
    computed: &mut Styles,
    parent: NodeId,
    parent_style: &ComputedStyle,
    children: Vec<NodeId>,
) {
    if children.is_empty() {
        return;
    }
    let holder = push_element(tree, parent, HIDDEN_HOLDER);
    for &c in &children {
        tree.nodes[c].parent = Some(holder);
    }
    tree.nodes[holder].children = children;
    let mut hidden = ComputedStyle::inherit_from(parent_style);
    hidden.display = Display::None;
    computed.insert(holder, hidden);
}

/// 在排版副本里建立控件的 UA 影子内容。`source` 是级联结果（只含源 DOM 节点）。
pub(super) fn expand(tree: &mut DomTree, computed: &mut Styles, source: &Styles) {
    for (&id, style) in source {
        let Some(control) = style.control else {
            continue;
        };
        if !control.kind.has_shadow() || style.display == Display::None {
            continue;
        }
        // 列表框的 option / optgroup 仍是真实子节点（经插槽进入扁平树），单独处理。
        if control.kind == Kind::ListBox {
            listbox::expand(tree, computed, source, id, style);
            continue;
        }
        // 先从完整子树读出影子文字，再搬走真实子节点。
        let text = shadow_text(tree, id, control.kind);
        let children = std::mem::take(&mut tree.nodes[id].children);
        match control.kind {
            Kind::Temporal(t) => temporal::build(tree, computed, id, style, control, t),
            Kind::Color => widgets::color(tree, computed, id, style),
            Kind::File => widgets::file(tree, computed, id, style),
            _ => {
                if let Some((text, placeholder)) = text {
                    // number 的内部编辑区位于装饰容器的视口里，调节按钮排在其后。
                    // textfield 隐藏数字控件的微调部件，固有尺寸仍按数字范围计算。
                    let parent = if control.kind == Kind::Number && style.appearance != "textfield"
                    {
                        widgets::spin_container(tree, computed, id, style, control)
                    } else {
                        id
                    };
                    let inner = push_element(tree, parent, "::-internal-inner");
                    computed.insert(inner, inner_style(style, control, placeholder));
                    push_text(tree, inner, text);
                }
            }
        }
        hide_children(tree, computed, id, style, children);
    }
}

// ---------------------------------------------------------------------------
// 排版

/// 控件内容在内容区块向居中（`-internal-align-content-block: center` 与 select 的 flex 居中）。
pub(crate) fn centers_content(style: &ComputedStyle) -> bool {
    style.control.is_some_and(|c| c.kind.centers_content())
}

/// Chrome 在文本框宽度上不采用 OS/2 平均字宽的字体族名（多为 macOS 自带字体，其 `xAvgCharWidth`
/// 不能代表拉丁字宽）。按字节序排列，便于二分查找；族名须与 `font-family` 首项完全相同。
/// 这是可观察的 Chrome 行为：在装有这些字体的 macOS 上，`<input>` 的默认宽度按 `0` 的字宽而不是
/// 平均字宽计算。
const AVG_WIDTH_UNTRUSTED_FAMILIES: [&str; 34] = [
    "#GungSeo",
    "#HeadLineA",
    "#PCMyungjo",
    "#PilGi",
    "American Typewriter",
    "Apple Braille",
    "Apple LiGothic",
    "Apple LiSung",
    "Apple Symbols",
    "AppleGothic",
    "AppleMyungjo",
    "Arial Hebrew",
    "Chalkboard",
    "Cochin",
    "Corsiva Hebrew",
    "Courier",
    "Euphemia UCAS",
    "Geneva",
    "Gill Sans",
    "Hei",
    "Helvetica",
    "Hoefler Text",
    "InaiMathi",
    "Kai",
    "Lucida Grande",
    "Marker Felt",
    "Monaco",
    "Mshtakan",
    "New Peninim MT",
    "Osaka",
    "Raanana",
    "STHeiti",
    "Symbol",
    "Times",
];

/// 平均字宽与最大字宽，用来求文本框的固有宽度。平均字宽取 OS/2 `xAvgCharWidth`；以下情形 Chrome
/// 不信任它，改用 `0` 的前进宽度且不再加最大字宽：没有该值、该值超过 `0` 字宽的 1.7 倍（这类字体
/// 把平均字宽按全角字填写），或首选族名在 [`AVG_WIDTH_UNTRUSTED_FAMILIES`] 里。
fn char_widths(fonts: &FontRegistry, style: &ComputedStyle) -> (f64, Option<f64>) {
    let Some(font) = fonts.primary_font(&style.font_family) else {
        return (style.font_size * 0.5, None);
    };
    let zero = crate::text::shape_run(
        "0",
        font,
        crate::text::ShapeOptions {
            font_size: style.font_size,
            font_weight: style.font_weight,
            rtl: false,
            vertical: false,
            lang: None,
            letter_spacing: 0.,
            word_spacing: 0.,
            han_kerning: false,
            prev_char: None,
            next_char: None,
            extra_features: &[],
            font: crate::font_features::FontContext::new(style, fonts),
        },
    )
    .total_advance;
    let Ok(face) = ttf_parser::Face::parse(&font.data, font.face_index) else {
        return (zero, None);
    };
    let size = crate::fonts::cached_font_size(style.font_size) as f32;
    let upem = f32::from(face.units_per_em().max(1));
    // ttf-parser 0.25 未暴露 xAvgCharWidth，直接读 OS/2 表偏移 2 处的 FWORD（i16，大端）。
    let avg = face
        .raw_face()
        .table(ttf_parser::Tag::from_bytes(b"OS/2"))
        .and_then(|os2| os2.get(2..4))
        .map_or(0., |b| {
            f32::from(i16::from_be_bytes([b[0], b[1]])) * size / upem
        });
    let family = style.font_family.first().map_or("", String::as_str);
    let suspicious = zero > 0. && f64::from(avg) > zero * 1.7;
    let invalid = avg <= 0.
        || suspicious
        || family.is_empty()
        || AVG_WIDTH_UNTRUSTED_FAMILIES.binary_search(&family).is_ok();
    if invalid {
        return (zero, None);
    }
    // 观察到的 Chrome 取值：平均字宽只在小数部分 ≥ 0.5 时进位到整数，否则不取整。
    let avg = avg.max(avg.round());
    let bbox = face.global_bounding_box();
    let max = (f32::from(bbox.x_max) * size / upem - f32::from(bbox.x_min) * size / upem).round();
    (f64::from(avg), Some(f64::from(max)))
}

/// `ComputeTextWidth`：以 `style` 的主字体排出 `text` 的前进宽度（应用 text-transform 与字距）。
fn text_width(fonts: &FontRegistry, style: &ComputedStyle, text: &str) -> f64 {
    let Some(font) = fonts.primary_font(&style.font_family) else {
        return 0.;
    };
    let text = crate::text::apply_text_transform(text, style.text_transform, None);
    crate::text::shape_run(
        &text,
        font,
        crate::text::ShapeOptions {
            font_size: style.font_size,
            font_weight: style.font_weight,
            rtl: false,
            vertical: false,
            lang: None,
            letter_spacing: style.letter_spacing,
            word_spacing: style.word_spacing,
            han_kerning: false,
            prev_char: None,
            next_char: None,
            extra_features: &[],
            font: crate::font_features::FontContext::new(style, fonts),
        },
    )
    .total_advance
}

/// 内容区的默认行向尺寸（`LayoutBox::DefaultIntrinsicContentInlineSize`）。
pub(crate) fn intrinsic_inline(
    dom: &DomTree,
    id: NodeId,
    style: &ComputedStyle,
    fonts: &FontRegistry,
    device_pixel_ratio: f64,
) -> Option<f64> {
    let control = style.control?;
    match control.kind {
        Kind::Text | Kind::Number | Kind::Password => {
            // NumberInputType::GetSizeWithDecoration：min、max 与 step 都有限时按三者的位数
            // 决定字数，并加上调节按钮的宽度（AdjustInnerSpinButtonStyle 的 15px）。
            let decorated = if control.kind == Kind::Number {
                widgets::number_size_with_decoration(dom, id)
            } else {
                None
            };
            let factor = match decorated {
                Some(size) => size,
                None => dom.attr(id, "size").and_then(non_negative).unwrap_or(20),
            };
            let factor = if factor == 0 { 20 } else { factor };
            let (avg, max) = char_widths(fonts, style);
            let mut width = avg as f32 * factor as f32;
            if let Some(max) = max.filter(|m| *m > avg) {
                width += (max - avg) as f32;
            }
            let spin = if decorated.is_some() {
                widgets::SPIN_BUTTON_WIDTH
            } else {
                0.
            };
            Some(f64::from(width.ceil()) + spin)
        }
        Kind::File => Some(widgets::file_width(dom, id, style, fonts)),
        Kind::DateTimeEdit => Some(temporal::edit_width(
            dom,
            id,
            style,
            fonts,
            device_pixel_ratio,
        )),
        Kind::TextArea => {
            let cols = dom
                .attr(id, "cols")
                .and_then(non_negative)
                .filter(|v| *v > 0)
                .unwrap_or(20);
            let (avg, _) = char_widths(fonts, style);
            // overflow-y 为 auto / scroll 时预留滚动条，厚度随 scrollbar-width（经典主题
            // auto 15 / thin 10 / none 0，与滚动容器共用 ScrollbarWidth::classic_thickness）。
            // CfT 158 实测（参考端同样带 --hide-scrollbars）：同一 textarea 依次为 182 / 177 / 167，
            // overflow: hidden 为 167。
            let scrollbar = if matches!(
                style.overflow_y,
                super::Overflow::Auto | super::Overflow::Scroll
            ) {
                style.overflow_ext.scrollbar_width.classic_thickness()
            } else {
                0.
            };
            Some(f64::from((avg as f32 * cols as f32).ceil()) + scrollbar)
        }
        Kind::Select => {
            let font = fonts.primary_font(&style.font_family);
            let widest = options(dom, id)
                .into_iter()
                .map(|o| {
                    let text = crate::text::apply_text_transform(
                        &option_label(dom, o),
                        style.text_transform,
                        None,
                    );
                    font.map_or(0., |f| {
                        crate::text::shape_run(
                            &text,
                            f,
                            crate::text::ShapeOptions {
                                font_size: style.font_size,
                                font_weight: style.font_weight,
                                rtl: false,
                                vertical: false,
                                lang: None,
                                letter_spacing: style.letter_spacing,
                                word_spacing: style.word_spacing,
                                han_kerning: false,
                                prev_char: None,
                                next_char: None,
                                extra_features: &[],
                                font: crate::font_features::FontContext::new(style, fonts),
                            },
                        )
                        .total_advance
                    })
                })
                .fold(0., f64::max);
            let paddings = if control.appearance { 4. + 16. } else { 0. };
            Some(widest.ceil() + paddings)
        }
        Kind::Checkbox | Kind::Radio if control.appearance => Some(13.),
        Kind::Range => Some(129.),
        _ => None,
    }
}

/// 内容区的默认块向尺寸（`LayoutBox::DefaultIntrinsicContentBlockSize`）。
/// `line_height` 把行高取值换算为像素（与行盒使用同一规则）。
pub(crate) fn intrinsic_block(
    dom: &DomTree,
    id: NodeId,
    style: &ComputedStyle,
    metrics: FontMetrics,
    line_height: impl Fn(LineHeight) -> f64,
) -> Option<f64> {
    let control = style.control?;
    match control.kind {
        Kind::Text | Kind::Number | Kind::Password => Some(line_height(inner_line_height(style))),
        // ListBoxItemBlockSize × ListBoxSize（参考环境隐藏滚动条，不扣滚动条厚度）。
        Kind::ListBox => Some(listbox::block_size(dom, id, style, metrics, &line_height)),
        Kind::TextArea => {
            let rows = dom
                .attr(id, "rows")
                .and_then(non_negative)
                .filter(|v| *v > 0)
                .unwrap_or(2);
            Some(line_height(style.line_height) * f64::from(rows))
        }
        // MenuListIntrinsicBlockSize：主字体高度加内部上下留白。
        Kind::Select if control.appearance => Some(metrics.ascent + metrics.descent + 2.),
        // -internal-empty-line-height: fabricated：空标签仍占一行。
        Kind::InputButton if label(dom, id).is_empty() => Some(line_height(style.line_height)),
        Kind::Checkbox | Kind::Radio if control.appearance => Some(13.),
        // 滑块容器的高度来自 16px 的滑块。
        Kind::Range => Some(16.),
        _ => None,
    }
}

/// 基线规则。返回值是基线到外边距盒顶的距离；`None` 表示沿用普通行内块的规则
/// （其中块向可滚动的滚动容器按 `ForceInlineBaselineSynthesis` 取外边距盒底，见 layout.rs）。
/// - 复选框、单选框：`AdjustCheckboxStyle` 把 `InlineBlockBaselineEdge` 设为 kBorderBox 并忽略
///   overflow，基线取边框盒底。
/// - 滑块：`FlexLayoutAlgorithm` 对 `IsSlider()` 清除基线；`RangeInputType::AdjustStyle` 把
///   InlineBlockBaselineEdge 设为 kBorderBox，合成基线取边框盒底（下外边距不计入）。
/// - textarea：默认 `overflow: auto` 是滚动容器，交给通用规则取外边距盒底；作者改为
///   `overflow: clip` 时不是滚动容器，基线取最后一行，空内容时按内部编辑区的空行合成。
/// - 文本框、下拉框、按钮型 input 是 `overflow: clip`（不是滚动容器），基线来自内部文字；
///   内部没有文字时按一行合成（`SetHasLineIfEmpty`）。
pub(crate) fn baseline(
    style: &ComputedStyle,
    border_box: Rect,
    margin_top: f64,
    flow_baseline: Option<f64>,
    metrics: FontMetrics,
    line_height: impl Fn(LineHeight) -> f64,
) -> Option<f64> {
    let control = style.control?;
    match control.kind {
        // 滑块：`RangeInputType::AdjustStyle` 同样把 InlineBlockBaselineEdge 设为 kBorderBox
        // （不论 appearance），弹性容器清除的基线按边框盒底合成，下外边距不影响基线。
        Kind::Checkbox | Kind::Radio if control.appearance => {
            Some(margin_top + border_box.height + style.baseline_shift)
        }
        Kind::Range => Some(margin_top + border_box.height + style.baseline_shift),
        Kind::TextArea if !scrolls_block(style) && flow_baseline.is_none() => {
            // 空 textarea：内部编辑区可编辑，按首行位置合成一条空行。
            let lh = line_height(style.line_height);
            let [bt, _, _, _] = style.border_width;
            let [pt, _, _, _] = style.padding;
            let half_leading =
                crate::text::floor_layout_unit((lh - metrics.ascent - metrics.descent) / 2.);
            Some(margin_top + bt + pt + half_leading + metrics.ascent + style.baseline_shift)
        }
        Kind::Text | Kind::Number | Kind::Password | Kind::Select | Kind::InputButton
            if flow_baseline.is_none() =>
        {
            let lh = match control.kind {
                Kind::Text | Kind::Number | Kind::Password => line_height(inner_line_height(style)),
                _ => line_height(style.line_height),
            };
            let [bt, _, bb, _] = style.border_width;
            let [pt, _, pb, _] = style.padding;
            let content = border_box.height - bt - bb - pt - pb;
            let inner_pad = if control.kind == Kind::Select && control.appearance {
                1.
            } else {
                0.
            };
            let line = lh + inner_pad * 2.;
            let dy = ((content - line) / 2.).max(0.);
            let half_leading =
                crate::text::floor_layout_unit((lh - metrics.ascent - metrics.descent) / 2.);
            Some(
                margin_top
                    + bt
                    + pt
                    + dy
                    + inner_pad
                    + half_leading
                    + metrics.ascent
                    + style.baseline_shift,
            )
        }
        _ => None,
    }
}

/// 块向溢出值可滚动（`ComputedStyle::IsOverflowValueScrollableBlock`：hidden / scroll / auto），
/// 即该盒是块向滚动容器；`clip` 与 `visible` 不是。
pub(crate) fn scrolls_block(style: &ComputedStyle) -> bool {
    let block = if style.writing_mode.is_vertical() {
        style.overflow_x
    } else {
        style.overflow_y
    };
    block.scrollable()
}

// ---------------------------------------------------------------------------
// 绘制（NativeThemeBase）

#[derive(Clone, Copy)]
enum Part {
    Accent,
    Border,
    CheckboxBackground,
    Fill,
    Lighten,
    Slider,
    SliderBorder,
}

/// `kColorWebNativeControl*` 的默认取值；禁用态对应各颜色表的 kDisabled 项。
fn color(part: Part, dark: bool, disabled: bool) -> [u8; 4] {
    let rgb = |v: u32| [(v >> 16) as u8, (v >> 8) as u8, v as u8, 255];
    let gray_a = |v: u8, a: u8| [v, v, v, a];
    match (part, dark, disabled) {
        (Part::Accent, false, false) | (Part::Slider, false, false) => rgb(0x0075ff),
        (Part::Accent, false, true) | (Part::Border, false, true) => gray_a(0x76, 0x4d),
        (Part::SliderBorder, false, true) => gray_a(0x76, 0x4d),
        (Part::Accent, true, false) | (Part::Slider, true, false) => rgb(0x99c8ff),
        (Part::Accent, true, true) | (Part::Slider, true, true) => rgb(0x757575),
        (Part::Border, false, false) => rgb(0x767676),
        (Part::Border, true, false) | (Part::SliderBorder, true, false) => rgb(0x858585),
        (Part::Border, true, true) | (Part::SliderBorder, true, true) => rgb(0x626262),
        (Part::CheckboxBackground, false, false) => rgb(0xffffff),
        (Part::CheckboxBackground, false, true) => gray_a(0xff, 0x99),
        (Part::CheckboxBackground, true, _) => rgb(0x3b3b3b),
        (Part::Fill, false, false) => rgb(0xefefef),
        (Part::Fill, false, true) => gray_a(0xef, 0x4d),
        (Part::Fill, true, false) => rgb(0x3b3b3b),
        (Part::Fill, true, true) => rgb(0x363636),
        (Part::Lighten, false, _) => gray_a(0xa9, 0x33),
        (Part::Lighten, true, _) => rgb(0x3b3b3b),
        (Part::Slider, false, true) => rgb(0xcbcbcb),
        // 浅色滑轨边框为 kColorWebNativeControlBorder 的 0x80 透明度。
        (Part::SliderBorder, false, false) => gray_a(0x76, 0x80),
    }
}

/// 主题绘制接收的整数边界（与 `button::Button::paint` 相同，按 CSS 像素取整）。
fn snap(rect: Rect) -> Rect {
    let x = rect.x.round();
    let y = rect.y.round();
    Rect {
        x,
        y,
        width: (rect.x + rect.width).round() - x,
        height: (rect.y + rect.height).round() - y,
    }
}

fn inset(r: Rect, dx: f64, dy: f64) -> Rect {
    Rect {
        x: r.x + dx,
        y: r.y + dy,
        width: (r.width - dx * 2.).max(0.),
        height: (r.height - dy * 2.).max(0.),
    }
}

/// Skia `SkRRect::setRectXY`：半径超出时按同一比例缩小。
fn clamp_radius(radius: f64, r: Rect) -> f64 {
    radius.min(r.width / 2.).min(r.height / 2.).max(0.)
}

fn fill(scene: &mut Scene, r: Rect, radius: f64, color: [u8; 4]) {
    if r.width > 0. && r.height > 0. {
        scene.box_item(r, [[radius; 2]; 4], None, color);
    }
}

/// 以 `r` 内缩半像素为中线、宽 1px 的描边，等价于外缘半径加 0.5 的圆角环。
fn stroke(scene: &mut Scene, r: Rect, radius: f64, color: [u8; 4]) {
    if r.width > 1. && r.height > 1. {
        let outer = clamp_radius(radius, inset(r, 0.5, 0.5)) + 0.5;
        scene.box_item(r, [[outer; 2]; 4], Some([1.; 4]), color);
    }
}

fn clipped(scene: &mut Scene, clip: Rect, radius: f64, draw: impl FnOnce(&mut Scene)) {
    scene.commands.push(Command::Push {
        opacity: 1.,
        clip: Some(Clip {
            rect: clip,
            radii: [[radius; 2]; 4],
            transform: None,
        }),
        fold: false,
        transformed: false,
    });
    draw(scene);
    scene.commands.push(Command::Pop);
}

/// 抗锯齿折线描边（对勾与下拉箭头）。几何在设备像素中给出，按帧的 DPR 栅格化。
fn polyline(
    scene: &mut Scene,
    bounds: Rect,
    points: impl Fn(f64) -> (Vec<[f64; 2]>, f64) + 'static,
    color: [u8; 4],
) {
    scene.raster_with_mode(move |dpr, _viewport, _mode| {
        let (pts, width) = points(dpr);
        let x0 = (bounds.x * dpr).floor();
        let y0 = (bounds.y * dpr).floor();
        let x1 = ((bounds.x + bounds.width) * dpr).ceil();
        let y1 = ((bounds.y + bounds.height) * dpr).ceil();
        if x1 <= x0 || y1 <= y0 || pts.len() < 2 {
            return Ok(None);
        }
        let mut pixmap =
            tiny_skia::Pixmap::new((x1 - x0) as u32, (y1 - y0) as u32).ok_or("控件图形分配失败")?;
        let mut pb = tiny_skia::PathBuilder::new();
        pb.move_to((pts[0][0] - x0) as f32, (pts[0][1] - y0) as f32);
        for p in &pts[1..] {
            pb.line_to((p[0] - x0) as f32, (p[1] - y0) as f32);
        }
        let Some(path) = pb.finish() else {
            return Ok(None);
        };
        let mut paint = tiny_skia::Paint::default();
        paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
        paint.anti_alias = true;
        let stroke = tiny_skia::Stroke {
            width: width as f32,
            ..Default::default()
        };
        pixmap.stroke_path(
            &path,
            &paint,
            &stroke,
            tiny_skia::Transform::identity(),
            None,
        );
        Ok(Some((
            Rect {
                x: x0 / dpr,
                y: y0 / dpr,
                width: (x1 - x0) / dpr,
                height: (y1 - y0) / dpr,
            },
            pixmap,
        )))
    });
}

fn content_box(rect: Rect, style: &ComputedStyle) -> Rect {
    let [bt, br, bb, bl] = style.border_width;
    let [pt, pr, pb, pl] = style.padding;
    Rect {
        x: rect.x + bl + pl,
        y: rect.y + bt + pt,
        width: (rect.width - bl - br - pl - pr).max(0.),
        height: (rect.height - bt - bb - pt - pb).max(0.),
    }
}

impl Control {
    /// 在背景阶段绘制控件外观；`rect` 是边框盒。
    pub(crate) fn paint(self, scene: &mut Scene, rect: Rect, style: &ComputedStyle) {
        if rect.width <= 0. || rect.height <= 0. {
            return;
        }
        match self.kind {
            Kind::Text | Kind::Number | Kind::Password | Kind::TextArea | Kind::Temporal(_)
                if self.themed =>
            {
                self.text_field(scene, rect, style.background_color[3] > 0, true);
            }
            Kind::PickerIndicator(t) => {
                widgets::paint_picker(scene, content_box(rect, style), t, self.dark, self.disabled)
            }
            Kind::SpinButton(true) => widgets::paint_spin(scene, rect, self.dark),
            Kind::Select if self.appearance => {
                if self.themed {
                    let border = style.border_width.iter().any(|w| *w > 0.);
                    self.text_field(scene, rect, style.background_color[3] > 0, border);
                }
                self.menu_arrow(scene, rect, style);
            }
            Kind::Checkbox if self.appearance => self.checkbox(scene, rect),
            Kind::Radio if self.appearance => self.radio(scene, rect),
            Kind::Range if self.appearance => self.slider(scene, rect, style),
            Kind::Progress if self.themed => self.progress(scene, rect, style),
            Kind::Progress => self.plain_progress(scene, content_box(rect, style), style),
            Kind::Meter if self.appearance => self.meter(scene, content_box(rect, style), style),
            Kind::Meter => widgets::plain_meter(
                scene,
                content_box(rect, style),
                style,
                self.position,
                self.region,
            ),
            _ => {}
        }
    }

    fn c(self, part: Part) -> [u8; 4] {
        color(part, self.dark, self.disabled)
    }

    /// NativeThemeBase::PaintTextField（文本框、textarea 与下拉框的底板）。
    fn text_field(self, scene: &mut Scene, rect: Rect, background: bool, border: bool) {
        let r = snap(rect);
        let bounds = inset(r, 0.5, 0.5);
        if background {
            if self.disabled {
                fill(scene, bounds, 2., self.c(Part::Lighten));
            }
            fill(scene, bounds, 2., self.c(Part::CheckboxBackground));
        }
        if border {
            stroke(scene, r, 2., self.c(Part::Border));
        }
    }

    /// 最大的居中正方形（`PaintCheckboxRadioCommon`）。
    fn square(rect: Rect) -> Rect {
        let r = snap(rect);
        let side = r.width.min(r.height);
        Rect {
            x: r.x + (r.width - side) / 2.,
            y: r.y + (r.height - side) / 2.,
            width: side,
            height: side,
        }
    }

    /// PaintCheckboxRadioCommon 的底色与边框；返回 false 表示尺寸过小只画了实心方块。
    fn check_common(self, scene: &mut Scene, sq: Rect, radius: f64, checkbox: bool) -> bool {
        let border = if self.checked {
            self.c(Part::Accent)
        } else {
            self.c(Part::Border)
        };
        if sq.width <= 2. {
            fill(scene, sq, 0., border);
            return false;
        }
        let background = inset(sq, 0.2, 0.2);
        let bg_radius = clamp_radius(radius, background);
        if self.disabled {
            fill(scene, background, bg_radius, self.c(Part::Lighten));
        }
        fill(
            scene,
            background,
            bg_radius,
            self.c(Part::CheckboxBackground),
        );
        if !checkbox || !self.checked {
            stroke(scene, sq, radius, border);
        }
        true
    }

    fn checkbox(self, scene: &mut Scene, rect: Rect) {
        let sq = Self::square(rect);
        if !self.check_common(scene, sq, 2., true) || !self.checked {
            return;
        }
        fill(scene, sq, clamp_radius(2., sq), self.c(Part::Accent));
        // 对勾：(0.2w, 中线) → 相对 (0.2w, 0.2h) → (右 - 0.2w, 上 + 0.2h)，线宽 0.16h。
        polyline(
            scene,
            sq,
            move |dpr| {
                let (x, y, w, h) = (sq.x * dpr, sq.y * dpr, sq.width * dpr, sq.height * dpr);
                let start = [x + w * 0.2, y + h / 2.];
                let mid = [start[0] + w * 0.2, start[1] + h * 0.2];
                let end = [x + w - w * 0.2, y + h * 0.2];
                (vec![start, mid, end], h * 0.16)
            },
            self.c(Part::CheckboxBackground),
        );
    }

    fn radio(self, scene: &mut Scene, rect: Rect) {
        let sq = Self::square(rect);
        let radius = sq.width / 2.;
        if !self.check_common(scene, sq, radius, false) || !self.checked {
            return;
        }
        let dot = inset(sq, sq.width * 0.2, sq.height * 0.2);
        fill(scene, dot, clamp_radius(radius, dot), self.c(Part::Accent));
    }

    /// PaintSliderTrack + PaintSliderThumb。轨道 8px 居中，两端各缩 1px 供滑块覆盖。
    fn slider(self, scene: &mut Scene, rect: Rect, style: &ComputedStyle) {
        let content = content_box(rect, style);
        let r = snap(content);
        let rtl = style.direction == Direction::Rtl;
        let cy = r.y + r.height / 2.;
        let top = r.y.max(cy - 4.);
        let bottom = (r.y + r.height).min(cy + 4.);
        let track = Rect {
            x: r.x + 1.,
            y: top,
            width: (r.width - 2.).max(0.),
            height: (bottom - top).max(0.),
        };
        let radius = clamp_radius(40., track);
        fill(scene, track, radius, self.c(Part::Fill));
        // 滑块在轨道里的偏移（LayoutUnit 后取整到整像素），从边框盒原点起算。
        let travel = (content.width - 16.).max(0.);
        let along = if rtl {
            1. - self.position
        } else {
            self.position
        };
        let offset = crate::text::snap_layout_unit(travel * along);
        let thumb_x = (content.x - rect.x + offset).round();
        let edge = r.x + thumb_x + 4.;
        let value_clip = if rtl {
            Rect {
                x: edge,
                y: r.y,
                width: (r.x + r.width - edge).max(0.),
                height: r.height,
            }
        } else {
            Rect {
                x: r.x,
                y: r.y,
                width: (edge - r.x).max(0.),
                height: r.height,
            }
        };
        let slider = self.c(Part::Slider);
        clipped(scene, value_clip, 0., |scene| {
            fill(scene, track, radius, slider)
        });
        stroke(scene, track, 40., self.c(Part::SliderBorder));
        let thumb = Rect {
            x: rect.x + thumb_x,
            y: content.y + crate::text::floor_layout_unit((content.height - 16.) / 2.),
            width: 16.,
            height: 16.,
        };
        let thumb = inset(snap(thumb), 0.5, 0.5);
        fill(scene, thumb, clamp_radius(8., thumb), slider);
    }

    /// PaintProgressBar：轨道厚度为高度的一半，确定态的值矩形宽度按整数截断。
    fn progress(self, scene: &mut Scene, rect: Rect, style: &ComputedStyle) {
        let r = snap(rect);
        let rtl = style.direction == Direction::Rtl;
        let half = r.height * 8. / 16. / 2.;
        let cy = r.y + r.height / 2.;
        let top = r.y.max(cy - half);
        let track = Rect {
            x: r.x,
            y: top,
            width: r.width,
            height: ((r.y + r.height).min(cy + half) - top).max(0.),
        };
        let radius = clamp_radius(40., track);
        fill(scene, track, radius, self.c(Part::Fill));
        let accent = self.c(Part::Accent);
        if self.position >= 0. {
            let mut width = (r.width * self.position).trunc();
            if width > 0. {
                width = width.max(2.);
            }
            let x = if rtl { r.x + r.width - width } else { r.x };
            let value = Rect {
                x,
                y: track.y,
                width,
                height: track.height,
            };
            clipped(scene, track, radius, |scene| fill(scene, value, 0., accent));
        } else {
            // IndeterminateProgressValueRectFor：值块宽为轨道的 1/5（kProgressActivityBlocks，整数除法），
            // 在 `movable = 宽 - 值块宽` 内往返。参考端在虚拟时钟 0 时刻截帧，
            // LayoutProgress::AnimationProgress 为 0，值块停在起始端；可移动距离不为正时不画值块。
            // NativeThemeBase::PaintProgressBar 再把非零值块的长度至少放到 2px。
            let mut width = (r.width / 5.).trunc();
            if r.width - width <= 0. {
                width = 0.;
            } else if width > 0. {
                width = width.max(2.);
            }
            let x = if rtl { r.x + r.width - width } else { r.x };
            let value = Rect {
                x,
                y: track.y,
                width,
                height: track.height,
            };
            fill(scene, value, clamp_radius(40., value), accent);
        }
        stroke(scene, track, 40., self.c(Part::SliderBorder));
    }

    /// `appearance: none` 的 progress 按影子元素的 UA 样式绘制：灰色轨道与绿色进度。
    fn plain_progress(self, scene: &mut Scene, content: Rect, style: &ComputedStyle) {
        fill(scene, content, 0., [0x80, 0x80, 0x80, 255]);
        if self.position >= 0. {
            let width = crate::text::floor_layout_unit(content.width * self.position);
            let x = if style.direction == Direction::Rtl {
                content.x + content.width - width
            } else {
                content.x
            };
            let value = Rect {
                x,
                width,
                ..content
            };
            fill(scene, value, 0., [0, 0x80, 0, 255]);
        }
    }

    /// meter 由 CSS 影子元素绘制（ThemePainter 对 kMeter 返回 true）：网格 1fr 2fr 1fr 的中间行
    /// 放置圆角 20px、1px 边框的条，值元素按比例占条的内容宽度并被条的圆角裁剪。
    fn meter(self, scene: &mut Scene, content: Rect, style: &ComputedStyle) {
        let quarter = crate::text::snap_layout_unit(content.height / 4.);
        let bar = Rect {
            x: content.x,
            y: content.y + quarter,
            width: content.width,
            height: crate::text::snap_layout_unit(content.height / 2.),
        };
        if bar.width <= 0. || bar.height <= 0. {
            return;
        }
        // CSS 圆角重叠规则：各边两角半径之和不得超过边长。
        let radius = 20. * 1_f64.min(bar.width / 40.).min(bar.height / 40.);
        let (background, border) = if self.dark {
            ([0x3b, 0x3b, 0x3b, 255], [0x85, 0x85, 0x85, 255])
        } else {
            ([0xef, 0xef, 0xef, 255], [0x76, 0x76, 0x76, 0x4d])
        };
        fill(scene, bar, radius, background);
        scene.box_item(bar, [[radius; 2]; 4], Some([1.; 4]), border);
        let inner = inset(bar, 1., 1.);
        let width = crate::text::floor_layout_unit(inner.width * self.position);
        let x = if style.direction == Direction::Rtl {
            inner.x + inner.width - width
        } else {
            inner.x
        };
        let value = Rect { x, width, ..inner };
        let gauge = match (self.region, self.dark) {
            (MeterBand::Optimal, false) => [0x10, 0x7c, 0x10, 255],
            (MeterBand::Optimal, true) => [0x74, 0xb3, 0x74, 255],
            (MeterBand::Suboptimal, false) => [0xff, 0xb9, 0x00, 255],
            (MeterBand::Suboptimal, true) => [0xf2, 0xc8, 0x12, 255],
            (MeterBand::EvenLessGood, false) => [0xd8, 0x3b, 0x01, 255],
            (MeterBand::EvenLessGood, true) => [0xe9, 0x8f, 0x6d, 255],
        };
        clipped(scene, inner, (radius - 1.).max(0.), |scene| {
            fill(scene, value, 0., gauge)
        });
    }

    /// NativeThemeBase::PaintMenuList 的箭头：2 设备像素宽的 V 形折线，颜色取文字色。
    /// 位置：边框内侧 15 DIP 宽的箭头区（行内末端，RTL 时在始端）里居中，在设备像素里取整（Chrome 实测）。
    fn menu_arrow(self, scene: &mut Scene, rect: Rect, style: &ComputedStyle) {
        let r = snap(rect);
        let [_, br, _, bl] = style.border_width;
        let rtl = style.direction == Direction::Rtl;
        let color = style.color;
        // 竖排的左右箭头尚未建模。
        if style.writing_mode.is_vertical() {
            return;
        }
        polyline(
            scene,
            r,
            move |dpr| {
                let (x, y, w, h) = (
                    (r.x * dpr).round(),
                    (r.y * dpr).round(),
                    (r.width * dpr).round(),
                    (r.height * dpr).round(),
                );
                let content_l = x + (bl * dpr).floor();
                let content_r = x + w - (br * dpr).floor();
                let mid_y = y + (h / 2.).floor();
                // 箭头区宽 15 DIP（滚动条按钮宽度），箭头底宽 8 DIP、高为其一半。
                let box_width = 15. * dpr;
                let size = 8. * dpr;
                let arrow_x = if rtl {
                    content_l + (box_width - size) / 2.
                } else {
                    content_r - (box_width + size) / 2.
                }
                .trunc();
                let arrow_w = size.trunc();
                let arrow_h = (size / 2.).floor();
                let mut ax = arrow_x;
                let mut ay = mid_y - (arrow_h / 2.).floor();
                let (mut aw, mut ah) = (arrow_w, arrow_h);
                // 与绘制区求交；被裁时按 2:1 比例缩小并居中。
                let (cl, ct) = (ax.max(x), ay.max(y));
                let (cr, cb) = ((ax + aw).min(x + w), (ay + ah).min(y + h));
                let (iw, ih) = ((cr - cl).max(0.), (cb - ct).max(0.));
                if iw != aw || ih != ah {
                    let height_clip = (ah - ih) * 2.;
                    let width_clip = aw - iw;
                    if height_clip > width_clip {
                        aw = ih * 2.;
                        ah = ih;
                    } else {
                        aw = iw;
                        ah = (iw / 2.).trunc();
                    }
                    ax = arrow_x + ((arrow_w - aw) / 2.).trunc();
                    ay = mid_y - (ah / 2.).trunc();
                }
                let pts = vec![[ax, ay], [ax + (aw / 2.).trunc(), ay + ah], [ax + aw, ay]];
                (pts, 2.)
            },
            color,
        );
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn untrusted_avg_width_families_are_sorted() {
        let list = super::AVG_WIDTH_UNTRUSTED_FAMILIES;
        assert!(list.windows(2).all(|w| w[0] < w[1]));
    }

    use super::*;

    fn dom(html: &str) -> DomTree {
        DomTree::parse(html)
    }

    fn find(dom: &DomTree, tag: &str) -> NodeId {
        dom.nodes
            .iter()
            .find(|n| dom.tag_name(n.id) == Some(tag))
            .unwrap()
            .id
    }

    #[test]
    fn kinds_follow_type_attribute_case_insensitively() {
        let d = dom("<input type=CheckBox><select multiple></select>");
        assert_eq!(Kind::of(&d, find(&d, "input")), Some(Kind::Checkbox));
        assert_eq!(Kind::of(&d, find(&d, "select")), Some(Kind::ListBox));
        let d = dom("<input type=bogus>");
        assert_eq!(Kind::of(&d, find(&d, "input")), Some(Kind::Text));
    }

    #[test]
    fn new_input_types_have_their_own_kinds() {
        for (ty, kind) in [
            ("number", Kind::Number),
            ("color", Kind::Color),
            ("FILE", Kind::File),
            ("date", Kind::Temporal(temporal::Type::Date)),
            (
                "datetime-local",
                Kind::Temporal(temporal::Type::DateTimeLocal),
            ),
            ("Week", Kind::Temporal(temporal::Type::Week)),
        ] {
            let d = dom(&format!("<input type={ty}>"));
            assert_eq!(Kind::of(&d, find(&d, "input")), Some(kind), "{ty}");
        }
        let d = dom("<input type=image>");
        assert_eq!(Kind::of(&d, find(&d, "input")), None);
        let d = dom("<select size=2></select>");
        assert_eq!(Kind::of(&d, find(&d, "select")), Some(Kind::ListBox));
        let d = dom("<select size=1></select>");
        assert_eq!(Kind::of(&d, find(&d, "select")), Some(Kind::Select));
    }

    #[test]
    fn only_block_scrollable_overflow_values_make_scroll_containers() {
        let mut s = ComputedStyle::root_default(16., LineHeight::Normal);
        for (value, scrolls) in [
            (super::super::Overflow::Visible, false),
            (super::super::Overflow::Clip, false),
            (super::super::Overflow::Hidden, true),
            (super::super::Overflow::Scroll, true),
            (super::super::Overflow::Auto, true),
        ] {
            s.overflow_y = value;
            assert_eq!(scrolls_block(&s), scrolls);
        }
    }

    #[test]
    fn range_value_defaults_to_midpoint_and_snaps_to_step() {
        let d = dom("<input type=range>");
        assert_eq!(range_position(&d, find(&d, "input")), 0.5);
        let d = dom("<input type=range min=0 max=10 step=3 value=8>");
        assert_eq!(range_position(&d, find(&d, "input")), 0.9);
    }

    #[test]
    fn range_step_below_value_ulp_terminates_and_keeps_clamped_value() {
        // 步长小于 value 量级的 ulp：减一步不改变值，旧实现在此死循环。
        let d = dom("<input type=range min=-0.3 step=0.3 max=1e17 value=1e17>");
        assert_eq!(range_position(&d, find(&d, "input")), 1.);
    }

    #[test]
    fn range_step_base_falls_back_to_value_attribute() {
        // 没有 min 时步长基准取 value 属性：7 本身就在步长网格上，不再对齐到 5 的倍数。
        let d = dom("<input type=range step=5 value=7>");
        assert_eq!(range_position(&d, find(&d, "input")), 0.07);
        // 对齐后越过 max 时只回退一步。
        let d = dom("<input type=range min=0 max=10 step=4 value=10>");
        assert_eq!(range_position(&d, find(&d, "input")), 0.8);
        // 步长大于区间：基准 50 的网格在 [0, 10] 内没有点，回退后仍越界，用夹取后的 10。
        let d = dom("<input type=range max=10 step=30 value=50>");
        assert_eq!(range_position(&d, find(&d, "input")), 1.);
    }

    #[test]
    fn meter_regions_follow_optimum_side() {
        let d = dom("<meter min=0 max=100 low=30 high=70 optimum=10 value=50></meter>");
        assert_eq!(meter_state(&d, find(&d, "meter")).1, MeterBand::Suboptimal);
        let d = dom("<meter min=0 max=100 low=30 high=70 optimum=10 value=90></meter>");
        assert_eq!(
            meter_state(&d, find(&d, "meter")).1,
            MeterBand::EvenLessGood
        );
        let d = dom("<meter value=0.4></meter>");
        assert_eq!(
            meter_state(&d, find(&d, "meter")),
            (0.4, MeterBand::Optimal)
        );
    }

    /// 改写前按 optimum 所在侧分支判断的实现，只作对照。
    fn branchy_band(value: f64, low: f64, high: f64, optimum: f64) -> MeterBand {
        if optimum < low {
            if value <= low {
                MeterBand::Optimal
            } else if value <= high {
                MeterBand::Suboptimal
            } else {
                MeterBand::EvenLessGood
            }
        } else if high < optimum {
            if high <= value {
                MeterBand::Optimal
            } else if low <= value {
                MeterBand::Suboptimal
            } else {
                MeterBand::EvenLessGood
            }
        } else if low <= value && value <= high {
            MeterBand::Optimal
        } else {
            MeterBand::Suboptimal
        }
    }

    /// 在 0..=6 的半整数网格上穷举 min ≤ low ≤ high ≤ max 与 value、optimum（含全部边界重合），
    /// 分段距离写法与分支写法逐一相同。
    #[test]
    fn meter_band_matches_branchy_rules_exhaustively() {
        let grid: Vec<f64> = (0..=12).map(|i| f64::from(i) / 2.).collect();
        let mut cases = 0u32;
        for &low in &grid {
            for &high in grid.iter().filter(|&&h| h >= low) {
                for &value in &grid {
                    for &optimum in &grid {
                        assert_eq!(
                            meter_band(value, low, high, optimum),
                            branchy_band(value, low, high, optimum),
                            "value={value} low={low} high={high} optimum={optimum}"
                        );
                        cases += 1;
                    }
                }
            }
        }
        assert_eq!(cases, 91 * 13 * 13);
    }

    #[test]
    fn select_shows_last_selected_or_first_enabled_option() {
        let d = dom("<select><option disabled>a<option> b \n c <option>d</select>");
        let s = find(&d, "select");
        assert_eq!(
            shadow_text(&d, s, Kind::Select),
            Some(("b c".into(), false))
        );
        let d = dom("<select><option selected>a<option selected label=L>b</select>");
        let s = find(&d, "select");
        assert_eq!(shadow_text(&d, s, Kind::Select), Some(("L".into(), false)));
    }

    #[test]
    fn password_and_placeholder_text() {
        let d = dom("<input type=password value=abc>");
        assert_eq!(
            shadow_text(&d, find(&d, "input"), Kind::Password),
            Some(("\u{2022}\u{2022}\u{2022}".into(), false))
        );
        let d = dom("<input placeholder='find'>");
        assert_eq!(
            shadow_text(&d, find(&d, "input"), Kind::Text),
            Some(("find".into(), true))
        );
    }
}
