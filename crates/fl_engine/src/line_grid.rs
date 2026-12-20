//! 东亚基本版面（JLREQ §2.2 / §4.2 `kihon-hanmen`）与 CSS Line Grid 1 行网格几何计算。
//!
//! - [`compute_kihon_hanmen`]：将可用行内宽度对齐到正文全角字宽的整数倍（字诘数），
//!   并把零碎余白对称分配至版心两侧，消除行尾零碎空隙；
//! - [`snap_line_box_to_grid`]：按 JLREQ §3.3.3 与 CSS Line Grid 1 规则将行盒的上下伸展
//!   吸附到行网格：当注音（`<rt>`）能装入标准行间留白时，行盒严格锁定在 `1 * grid_step`，
//!   避免单行含注音撑裂行距（行間ムラ）；超出单格时按整步进（`Baseline` 取 `1.0 * grid_step`，
//!   `Contain` 取 `0.5 * grid_step`）向上吸附，保持全页行网格节奏齐整。

use crate::style::LineSnap;

/// `f64` 精确表示连续整数的上限（`2^53`），防止极端数值转换 `usize` 溢出。
const MAX_EXACT_LINE_CHARS: f64 = 9_007_199_254_740_992.0;

/// 东亚基本版面（`kihon-hanmen`）的几何计算结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KihonHanmen {
    /// 单全角正文字符的行内前进宽度（CSS px）。
    pub char_advance: f64,
    /// 每行容纳的最大整数全角字数（字诘数，≥ 1）。
    pub chars_per_line: usize,
    /// 基本版面精确行长（`chars_per_line as f64 * char_advance`）。
    pub line_length: f64,
    /// 分配至版心两侧的对称余白补偿（`(available_inline - line_length) * 0.5`）。
    pub inline_margin_adjust: f64,
    /// 行网格标准步长（行送り，CSS px）。
    pub line_step: f64,
}

/// 根据可用行内尺寸、正文全角字宽与基准行步长计算东亚基本版面（`kihon-hanmen`）。
///
/// 仅当三项输入均为有限正数且 `available_inline >= fullwidth_advance` 时返回 `Some`；
/// 否则返回 `None`。
pub fn compute_kihon_hanmen(
    available_inline: f64,
    fullwidth_advance: f64,
    base_line_step: f64,
) -> Option<KihonHanmen> {
    if !available_inline.is_finite()
        || !fullwidth_advance.is_finite()
        || !base_line_step.is_finite()
        || fullwidth_advance <= 0.0
        || base_line_step <= 0.0
        || available_inline < fullwidth_advance
    {
        return None;
    }
    let count_f = (available_inline / fullwidth_advance).floor();
    if !(1.0..=MAX_EXACT_LINE_CHARS).contains(&count_f) {
        return None;
    }
    let chars_per_line = count_f as usize;
    let line_length = chars_per_line as f64 * fullwidth_advance;
    let inline_margin_adjust = (available_inline - line_length).max(0.0) * 0.5;
    Some(KihonHanmen {
        char_advance: fullwidth_advance,
        chars_per_line,
        line_length,
        inline_margin_adjust,
        line_step: base_line_step,
    })
}

/// 按 JLREQ §3.3.3 与 CSS Line Grid 1 规则将单行行盒吸附到行网格，返回 `(ascent, descent)`。
///
/// - `mode == LineSnap::None` 或 `grid_step` 非正 / 非有限时不做行格吸附，直接返回含注音的
///   自然行盒 `(natural_ascent + annotation_over, natural_descent + annotation_under)`；
/// - 当正文字面高度与上下注音总高不超过 `grid_step`（如标准 `1.75em` / `1.8em` 行步长配合
///   `50%` `<rt>`）时，行盒总高严格锁定为 `1.0 * grid_step`：
///   - `LineSnap::Baseline` 保持基线位于标准行格基线处（`natural_ascent + (grid_step - em_height) * 0.5`），
///     确保含 `<ruby>` 行与普通正文行的基线间距完全一致；
///   - `LineSnap::Contain` 在单格内居中包容整个带注音行盒，使上下边缘均不裁切注音；
/// - 当双层注音或大字号超出单格时：
///   - `LineSnap::Baseline` 按 `1.0 * grid_step` 整数倍向上吸附，确保后续行的基线相位不漂移；
///   - `LineSnap::Contain` 按 `0.5 * grid_step` 半格步进向上吸附，兼顾紧凑度与全页行格节奏。
pub fn snap_line_box_to_grid(
    natural_ascent: f64,
    natural_descent: f64,
    annotation_over: f64,
    annotation_under: f64,
    grid_step: f64,
    mode: LineSnap,
) -> (f64, f64) {
    let clean = |v: f64| if v.is_finite() && v > 0.0 { v } else { 0.0 };
    let nat_a = clean(natural_ascent);
    let nat_d = clean(natural_descent);
    let ann_over = clean(annotation_over);
    let ann_under = clean(annotation_under);
    let req_over = nat_a + ann_over;
    let req_under = nat_d + ann_under;

    if mode == LineSnap::None || !grid_step.is_finite() || grid_step <= 0.0 {
        return (req_over, req_under);
    }

    let em_height = nat_a + nat_d;
    let req_total = req_over + req_under;
    let eps = grid_step * 1e-9;

    if req_total <= grid_step + eps {
        match mode {
            LineSnap::Baseline => {
                // 标准行间留白在字面上下对称分配，含标准 50% 注音时基线位置保持纹丝不动。
                let half_leading = (grid_step - em_height).max(0.0) * 0.5;
                let ascent = nat_a + half_leading;
                let descent = (grid_step - ascent).max(0.0);
                return (ascent, descent);
            }
            LineSnap::Contain => {
                let slack = (grid_step - req_total).max(0.0);
                let ascent = req_over + slack * 0.5;
                let descent = (grid_step - ascent).max(0.0);
                return (ascent, descent);
            }
            LineSnap::None => unreachable!(),
        }
    }

    let step = match mode {
        LineSnap::Baseline => grid_step,
        LineSnap::Contain => grid_step * 0.5,
        LineSnap::None => unreachable!(),
    };
    let steps = ((req_total - eps) / step).ceil().max(2.0);
    let snapped_total = steps * step;
    let slack = (snapped_total - req_total).max(0.0);
    let ascent = req_over + slack * 0.5;
    let descent = (snapped_total - ascent).max(0.0);
    (ascent, descent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kihon_hanmen_aligns_line_length_and_splits_margins_symmetrically() {
        let exact = compute_kihon_hanmen(320.0, 16.0, 28.0).unwrap();
        assert_eq!(exact.chars_per_line, 20);
        assert_eq!(exact.char_advance, 16.0);
        assert_eq!(exact.line_length, 320.0);
        assert_eq!(exact.inline_margin_adjust, 0.0);
        assert_eq!(exact.line_step, 28.0);

        let padded = compute_kihon_hanmen(330.0, 16.0, 28.8).unwrap();
        assert_eq!(padded.chars_per_line, 20);
        assert_eq!(padded.line_length, 320.0);
        assert!((padded.inline_margin_adjust - 5.0).abs() < 1e-12);
        assert!((padded.line_length + 2.0 * padded.inline_margin_adjust - 330.0).abs() < 1e-12);
        assert_eq!(padded.line_step, 28.8);

        // 恰好容纳一个全角字。
        let one = compute_kihon_hanmen(16.0, 16.0, 24.0).unwrap();
        assert_eq!(one.chars_per_line, 1);
        assert_eq!(one.line_length, 16.0);
        assert_eq!(one.inline_margin_adjust, 0.0);

        // 非法或不足一字宽时返回 None。
        assert_eq!(compute_kihon_hanmen(15.9, 16.0, 28.0), None);
        assert_eq!(compute_kihon_hanmen(320.0, 0.0, 28.0), None);
        assert_eq!(compute_kihon_hanmen(320.0, -16.0, 28.0), None);
        assert_eq!(compute_kihon_hanmen(320.0, 16.0, 0.0), None);
        assert_eq!(compute_kihon_hanmen(f64::NAN, 16.0, 28.0), None);
        assert_eq!(compute_kihon_hanmen(f64::INFINITY, 16.0, 28.0), None);
    }

    #[test]
    fn snap_line_box_locks_standard_ruby_into_single_grid_step() {
        // 16px 正文（ascent 14.08 + descent 1.92），1.75em 行网格步长 = 28px（行间留白 12px）。
        let grid_step = 28.0;
        let plain = snap_line_box_to_grid(14.08, 1.92, 0.0, 0.0, grid_step, LineSnap::Baseline);
        let with_ruby = snap_line_box_to_grid(14.08, 1.92, 8.0, 0.0, grid_step, LineSnap::Baseline);
        // 50% `<rt>`（8px）完全落入 12px 行间，基线与总高严格保持不变，消除行間ムラ。
        assert!((plain.0 + plain.1 - grid_step).abs() < 1e-12);
        assert!((with_ruby.0 - plain.0).abs() < 1e-12);
        assert!((with_ruby.1 - plain.1).abs() < 1e-12);

        // Contain 模式同样严格锁定在单格内，且上下均完整包容带注音行盒。
        let contained = snap_line_box_to_grid(14.08, 1.92, 8.0, 0.0, grid_step, LineSnap::Contain);
        assert!((contained.0 + contained.1 - grid_step).abs() < 1e-12);
        assert!(contained.0 >= 14.08 + 8.0 - 1e-12);
        assert!(contained.1 >= 1.92 - 1e-12);

        // 恰好填满单格（16 + 12 = 28px）不发生误跳格。
        let exact_fit =
            snap_line_box_to_grid(14.08, 1.92, 12.0, 0.0, grid_step, LineSnap::Baseline);
        assert!((exact_fit.0 + exact_fit.1 - grid_step).abs() < 1e-12);
    }

    #[test]
    fn snap_line_box_steps_up_cleanly_for_double_ruby_and_headings() {
        let grid_step = 28.0;
        // 双侧注音：16 + 8 + 8 = 32px > 28px。
        let double_contain =
            snap_line_box_to_grid(14.0, 2.0, 8.0, 8.0, grid_step, LineSnap::Contain);
        assert!((double_contain.0 + double_contain.1 - 1.5 * grid_step).abs() < 1e-12);
        assert!(double_contain.0 >= 22.0 - 1e-12);
        assert!(double_contain.1 >= 10.0 - 1e-12);

        let double_baseline =
            snap_line_box_to_grid(14.0, 2.0, 8.0, 8.0, grid_step, LineSnap::Baseline);
        assert!((double_baseline.0 + double_baseline.1 - 2.0 * grid_step).abs() < 1e-12);
        assert!(double_baseline.0 >= 22.0 - 1e-12);
        assert!(double_baseline.1 >= 10.0 - 1e-12);

        // 大字号标题（36px）：Baseline 吸附至 2 格（56px），Contain 吸附至 1.5 格（42px）。
        let h_baseline = snap_line_box_to_grid(28.0, 8.0, 0.0, 0.0, grid_step, LineSnap::Baseline);
        assert!((h_baseline.0 + h_baseline.1 - 56.0).abs() < 1e-12);
        assert!(h_baseline.0 >= 28.0 && h_baseline.1 >= 8.0);

        let h_contain = snap_line_box_to_grid(28.0, 8.0, 0.0, 0.0, grid_step, LineSnap::Contain);
        assert!((h_contain.0 + h_contain.1 - 42.0).abs() < 1e-12);
        assert!(h_contain.0 >= 28.0 && h_contain.1 >= 8.0);

        // LineSnap::None 与无效 grid_step 原样返回自然 + 注音高度。
        assert_eq!(
            snap_line_box_to_grid(14.0, 2.0, 8.0, 0.0, grid_step, LineSnap::None),
            (22.0, 2.0)
        );
        assert_eq!(
            snap_line_box_to_grid(14.0, 2.0, 8.0, 0.0, 0.0, LineSnap::Baseline),
            (22.0, 2.0)
        );
    }
}
