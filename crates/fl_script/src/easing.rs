//! CSS Easing Functions 2：`linear`、`cubic-bezier()`（含 `ease*` 关键字）、`steps()`（含 `step-*`）
//! 与 `linear()` 折线缓动。
//!
//! 三次贝塞尔的求解逐步移植 Chromium `ui/gfx/geometry/cubic_bezier.cc`（11 点样条初值 → 4 次牛顿迭代 →
//! 二分兜底，精度 1e-7；区间外按端点切线外推），阶跃函数按规范 §3.2（含 before flag 的边界规则），
//! `linear()` 按 §2.1 补全缺省位置、单调化后分段线性插值，区间外沿首 / 末段外推。
//! 全部只用四则运算与 `f64::floor`（精确运算），各平台逐位一致。

/// 阶跃函数的跳变位置（CSS Easing 2 §3.1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepPosition {
    /// `jump-start`（`start`）。
    Start,
    /// `jump-end`（`end`，缺省）。
    End,
    /// `jump-none`。
    None,
    /// `jump-both`。
    Both,
}

/// 已解析的缓动函数。
#[derive(Debug, Clone, PartialEq)]
pub enum Easing {
    Linear,
    CubicBezier(Bezier),
    Steps {
        count: u32,
        position: StepPosition,
    },
    /// `linear()` 的控制点 `(输入, 输出)`，已补全缺省输入并单调化。
    Points(Vec<(f64, f64)>),
}

impl Default for Easing {
    fn default() -> Self {
        Self::ease()
    }
}

impl Easing {
    /// `ease`：CSS 动画 / 过渡的默认缓动。
    pub fn ease() -> Self {
        Self::CubicBezier(Bezier::new(0.25, 0.1, 0.25, 1.0))
    }

    /// 解析 `<easing-function>`；非法返回 `None`（整条声明 / 关键帧缓动失效）。
    pub fn parse(raw: &str) -> Option<Self> {
        let lower = raw.trim().to_ascii_lowercase();
        let s = lower.as_str();
        let bezier = |x1, y1, x2, y2| Some(Self::CubicBezier(Bezier::new(x1, y1, x2, y2)));
        match s {
            "linear" => return Some(Self::Linear),
            "ease" => return bezier(0.25, 0.1, 0.25, 1.0),
            "ease-in" => return bezier(0.42, 0.0, 1.0, 1.0),
            "ease-out" => return bezier(0.0, 0.0, 0.58, 1.0),
            "ease-in-out" => return bezier(0.42, 0.0, 0.58, 1.0),
            "step-start" => {
                return Some(Self::Steps {
                    count: 1,
                    position: StepPosition::Start,
                })
            }
            "step-end" => {
                return Some(Self::Steps {
                    count: 1,
                    position: StepPosition::End,
                })
            }
            _ => {}
        }
        let open = s.find('(')?;
        if !s.ends_with(')') {
            return None;
        }
        let name = &s[..open];
        let inner = &s[open + 1..s.len() - 1];
        match name {
            "cubic-bezier" => {
                let args: Vec<f64> = inner
                    .split(',')
                    .map(|a| parse_number(a.trim()))
                    .collect::<Option<_>>()?;
                let [x1, y1, x2, y2] = args[..] else {
                    return None;
                };
                // x 坐标必须落在 [0, 1]，否则不是函数（规范 §2.2）。
                if !(0.0..=1.0).contains(&x1) || !(0.0..=1.0).contains(&x2) {
                    return None;
                }
                bezier(x1, y1, x2, y2)
            }
            "steps" => {
                let mut parts = inner.split(',').map(str::trim);
                let count_raw = parts.next()?;
                let position = match parts.next() {
                    None | Some("end" | "jump-end") => StepPosition::End,
                    Some("start" | "jump-start") => StepPosition::Start,
                    Some("jump-none") => StepPosition::None,
                    Some("jump-both") => StepPosition::Both,
                    Some(_) => return None,
                };
                if parts.next().is_some() {
                    return None;
                }
                let count = parse_integer(count_raw)?;
                let min = if position == StepPosition::None { 2 } else { 1 };
                (count >= min).then_some(Self::Steps { count, position })
            }
            "linear" => parse_linear_points(inner).map(Self::Points),
            _ => None,
        }
    }

    /// 求缓动输出。`before_flag` 只影响阶跃函数在跳变点上的取值（Web Animations §4.10.2）。
    pub fn apply(&self, input: f64, before_flag: bool) -> f64 {
        match self {
            Self::Linear => input,
            Self::CubicBezier(b) => b.solve(input),
            Self::Steps { count, position } => steps(*count, *position, input, before_flag),
            Self::Points(points) => linear_points(points, input),
        }
    }
}

/// CSS Easing 2 §3.2 阶跃函数输出。
fn steps(count: u32, position: StepPosition, input: f64, before_flag: bool) -> f64 {
    let steps = f64::from(count);
    let mut current = (input * steps).floor();
    if matches!(position, StepPosition::Start | StepPosition::Both) {
        current += 1.0;
    }
    let scaled = input * steps;
    if before_flag && scaled == scaled.floor() {
        current -= 1.0;
    }
    if input >= 0.0 && current < 0.0 {
        current = 0.0;
    }
    let jumps = match position {
        StepPosition::Both => steps + 1.0,
        StepPosition::None => steps - 1.0,
        StepPosition::Start | StepPosition::End => steps,
    };
    if input <= 1.0 && current > jumps {
        current = jumps;
    }
    current / jumps
}

/// 每个停点的数字只能在百分比组之前或之后，不能把两个百分比拆开。
fn append_linear_stop(raw: &mut Vec<(f64, Option<f64>)>, stop: &str) -> Option<()> {
    let mut parts = stop.split_ascii_whitespace();
    let first = parts.next()?;
    let second = parts.next();
    let third = parts.next();
    if parts.next().is_some() {
        return None;
    }
    let pct = |part: &str| parse_number(part.strip_suffix('%')?).map(|v| v / 100.);
    let (value, left, right) = match (first.ends_with('%'), second, third) {
        (false, None, None) => (parse_number(first)?, None, None),
        (false, Some(b), c) => (
            parse_number(first)?,
            Some(pct(b)?),
            match c {
                Some(c) => Some(pct(c)?),
                None => None,
            },
        ),
        (true, Some(b), None) => (parse_number(b)?, Some(pct(first)?), None),
        (true, Some(b), Some(c)) => (parse_number(c)?, Some(pct(first)?), Some(pct(b)?)),
        _ => return None,
    };
    raw.push((value, left));
    if let Some(pos) = right {
        raw.push((value, Some(pos)));
    }
    Some(())
}

/// CSS Easing 2 §2.1：`linear()` 的控制点表。每项是 `<number>` 加 0–2 个百分比位置。
fn parse_linear_points(inner: &str) -> Option<Vec<(f64, f64)>> {
    // 至少两项，不可将同一项的两个百分比当成两个独立的停点。
    if !inner.contains(',') {
        return None;
    }
    let mut raw: Vec<(f64, Option<f64>)> = Vec::new();
    for stop in inner.split(',') {
        append_linear_stop(&mut raw, stop)?;
    }
    if raw.len() < 2 {
        return None;
    }
    // 首项缺省输入为 0、末项为 1；之后每个输入不小于前面最大的输入。
    let last = raw.len() - 1;
    if raw[0].1.is_none() {
        raw[0].1 = Some(0.0);
    }
    if raw[last].1.is_none() {
        raw[last].1 = Some(1.0);
    }
    let mut largest = f64::NEG_INFINITY;
    for item in &mut raw {
        if let Some(v) = item.1.as_mut() {
            if *v < largest {
                *v = largest;
            }
            largest = *v;
        }
    }
    // 连续缺省输入的项在两侧已知输入之间等距分布。
    let mut i = 0;
    while i < raw.len() {
        if raw[i].1.is_some() {
            i += 1;
            continue;
        }
        let start = i - 1;
        let mut end = i;
        while raw[end].1.is_none() {
            end += 1;
        }
        let (a, b) = (raw[start].1.unwrap_or(0.0), raw[end].1.unwrap_or(1.0));
        let span = (end - start) as f64;
        for (k, item) in raw.iter_mut().enumerate().take(end).skip(i) {
            item.1 = Some(a + (b - a) * (k - start) as f64 / span);
        }
        i = end;
    }
    Some(
        raw.into_iter()
            .map(|(out, input)| (input.unwrap_or(0.0), out))
            .collect(),
    )
}

/// CSS Easing 2 §2.1.2：取最后一个输入不大于进度的点为 A（到末点时退一位），与下一点线性插值。
fn linear_points(points: &[(f64, f64)], input: f64) -> f64 {
    let mut a = points.iter().rposition(|&(x, _)| x <= input).unwrap_or(0);
    if a == points.len() - 1 {
        a -= 1;
    }
    let (ax, ay) = points[a];
    let (bx, by) = points[a + 1];
    if ax == bx {
        return by;
    }
    ay + (input - ax) / (bx - ax) * (by - ay)
}

/// 逐步移植 Chromium `gfx::CubicBezier`。
#[derive(Debug, Clone, PartialEq)]
pub struct Bezier {
    ax: f64,
    bx: f64,
    cx: f64,
    ay: f64,
    by: f64,
    cy: f64,
    start_gradient: f64,
    end_gradient: f64,
    samples: [f64; SPLINE_SAMPLES],
}

const SPLINE_SAMPLES: usize = 11;
const BEZIER_EPSILON: f64 = 1e-7;
const MAX_NEWTON_ITERATIONS: usize = 4;

impl Bezier {
    pub fn new(x1: f64, y1: f64, x2: f64, y2: f64) -> Self {
        let cx = 3.0 * x1;
        let bx = 3.0 * (x2 - x1) - cx;
        let ax = 1.0 - cx - bx;
        let cy = 3.0 * y1;
        let by = 3.0 * (y2 - y1) - cy;
        let ay = 1.0 - cy - by;
        // 区间外外推用的端点切线（与 Chromium InitGradients 相同的退化分支）。
        let start_gradient = if x1 > 0.0 {
            y1 / x1
        } else if y1 == 0.0 && x2 > 0.0 {
            y2 / x2
        } else if y1 == 0.0 && y2 == 0.0 {
            1.0
        } else {
            0.0
        };
        let end_gradient = if x2 < 1.0 {
            (y2 - 1.0) / (x2 - 1.0)
        } else if y2 == 1.0 && x1 < 1.0 {
            (y1 - 1.0) / (x1 - 1.0)
        } else if y2 == 1.0 && y1 == 1.0 {
            1.0
        } else {
            0.0
        };
        let delta = 1.0 / (SPLINE_SAMPLES - 1) as f64;
        let samples = core::array::from_fn(|i| {
            let t = i as f64 * delta;
            ((ax * t + bx) * t + cx) * t
        });
        Self {
            ax,
            bx,
            cx,
            ay,
            by,
            cy,
            start_gradient,
            end_gradient,
            samples,
        }
    }

    fn sample_x(&self, t: f64) -> f64 {
        ((self.ax * t + self.bx) * t + self.cx) * t
    }

    fn sample_y(&self, t: f64) -> f64 {
        ((self.ay * t + self.by) * t + self.cy) * t
    }

    fn sample_dx(&self, t: f64) -> f64 {
        (3.0 * self.ax * t + 2.0 * self.bx) * t + self.cx
    }

    fn solve_x(&self, x: f64) -> f64 {
        let delta = 1.0 / (SPLINE_SAMPLES - 1) as f64;
        let (mut t0, mut t1, mut t2) = (0.0, 0.0, x);
        for i in 1..SPLINE_SAMPLES {
            if x <= self.samples[i] {
                t1 = delta * i as f64;
                t0 = t1 - delta;
                t2 = t0
                    + (t1 - t0) * (x - self.samples[i - 1])
                        / (self.samples[i] - self.samples[i - 1]);
                break;
            }
        }
        let mut x2 = 0.0;
        for _ in 0..MAX_NEWTON_ITERATIONS {
            x2 = self.sample_x(t2) - x;
            if x2.abs() < BEZIER_EPSILON {
                return t2;
            }
            let d2 = self.sample_dx(t2);
            if d2.abs() < BEZIER_EPSILON {
                break;
            }
            t2 -= x2 / d2;
        }
        if x2.abs() < BEZIER_EPSILON {
            return t2;
        }
        while t0 < t1 {
            x2 = self.sample_x(t2);
            if (x2 - x).abs() < BEZIER_EPSILON {
                return t2;
            }
            if x > x2 {
                t0 = t2;
            } else {
                t1 = t2;
            }
            t2 = (t1 + t0) * 0.5;
        }
        t2
    }

    /// 输入在 [0, 1] 外时按端点切线线性外推（Chromium `SolveWithEpsilon`）。
    pub fn solve(&self, x: f64) -> f64 {
        if x < 0.0 {
            return self.start_gradient * x;
        }
        if x > 1.0 {
            return 1.0 + self.end_gradient * (x - 1.0);
        }
        self.sample_y(self.solve_x(x))
    }
}

/// CSS Syntax §4.3.12。尾随小数点和没有数字的指数不属于数值记号。
pub(crate) fn number_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let sign = |i| usize::from(matches!(bytes.get(i), Some(b'+' | b'-')));
    let digits = |mut i: usize| {
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let start = sign(0);
    let mut end = digits(start);
    if bytes.get(end) == Some(&b'.') && bytes.get(end + 1).is_some_and(u8::is_ascii_digit) {
        end = digits(end + 1);
    }
    if end == start {
        return None;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let exp = end + 1 + sign(end + 1);
        if bytes.get(exp).is_some_and(u8::is_ascii_digit) {
            end = digits(exp);
        }
    }
    Some(end)
}

/// CSS 数值。声明、关键帧位置与脚本缓动模型共用同一记号边界。
pub fn parse_number(s: &str) -> Option<f64> {
    let s = s.trim();
    if number_end(s)? != s.len() {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn parse_integer(s: &str) -> Option<u32> {
    s.parse::<u32>().ok()
}

#[cfg(test)]
mod tests {
    use super::Easing;

    #[test]
    fn linear_stops_keep_both_positions_together_and_require_two_items() {
        let expected = Easing::Points(vec![(0., 0.), (0.3, 0.), (1., 1.)]);
        for stops in ["0 0% 30%,1", "0% 30% 0,1"] {
            assert_eq!(
                Easing::parse(&format!("linear({stops})")),
                Some(expected.clone()),
                "{stops}"
            );
        }
        for stops in [
            "0% 0 30%,1",
            "0 0% 30%",
            "0,1 100%,",
            "0 25% 40% 60%, 1",
            "0 30% junk, 1",
        ] {
            assert!(
                Easing::parse(&format!("linear({stops})")).is_none(),
                "{stops}"
            );
        }
        assert_eq!(
            Easing::parse("linear(1% 0,90% 1)"),
            Some(Easing::Points(vec![(0.01, 0.), (0.9, 1.)]))
        );
    }
}
