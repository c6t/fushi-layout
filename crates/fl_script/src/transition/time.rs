//! CSS Values 4 §6.2、§10。先检查时间量纲和表达式类型，最后按属性范围约束。
//! 秒为计算单位。脚本事件和动画帧在交付计时参数时统一换成毫秒。
use crate::{easing::number_end, interrupt::Poller};

#[derive(Clone, Copy)]
struct Quantity {
    number: f64,
    time: i32,
}

impl Quantity {
    fn new(number: f64, time: i32) -> Option<Self> {
        number.is_finite().then_some(Self { number, time })
    }

    fn same_unit(self, other: Self) -> Option<f64> {
        (self.time == other.time).then_some(other.number)
    }
}

struct Expression<'a> {
    remaining: &'a str,
    poll: Poller,
}

impl Expression<'_> {
    fn space(&mut self) -> bool {
        let previous = self.remaining.len();
        self.remaining = self
            .remaining
            .trim_start_matches(|c: char| c.is_ascii_whitespace());
        previous != self.remaining.len()
    }

    fn eat(&mut self, token: &str) -> bool {
        if let Some(rest) = self.remaining.strip_prefix(token) {
            self.remaining = rest;
            true
        } else {
            false
        }
    }

    fn number(&mut self) -> Option<Quantity> {
        let end = number_end(self.remaining)?;
        let value = self.remaining[..end].parse().ok()?;
        self.remaining = &self.remaining[end..];
        if self.eat("ms") {
            Quantity::new(value / 1000.0, 1)
        } else {
            Quantity::new(value, i32::from(self.eat("s")))
        }
    }

    fn atom(&mut self, depth: usize) -> Option<Quantity> {
        self.space();
        if self.poll.tick() {
            return None;
        }
        if number_end(self.remaining).is_some() {
            self.number()
        } else {
            self.function(depth + 1)
        }
    }

    fn product(&mut self, depth: usize) -> Option<Quantity> {
        let mut value = self.atom(depth)?;
        loop {
            // 若下一步是加减，留出运算符左侧的空白交给 sum 检查。
            let before = self.remaining;
            self.space();
            if self.eat("*") {
                let rhs = self.atom(depth)?;
                value =
                    Quantity::new(value.number * rhs.number, value.time.checked_add(rhs.time)?)?;
            } else if self.eat("/") {
                let rhs = self.atom(depth)?;
                value =
                    Quantity::new(value.number / rhs.number, value.time.checked_sub(rhs.time)?)?;
            } else {
                self.remaining = before;
                return Some(value);
            }
        }
    }

    fn sum(&mut self, depth: usize) -> Option<Quantity> {
        let mut value = self.product(depth)?;
        loop {
            let space = self.space();
            let sign = if self.eat("+") {
                1.0
            } else if self.eat("-") {
                -1.0
            } else {
                return Some(value);
            };
            if !space || !self.space() {
                return None;
            }
            let rhs = value.same_unit(self.product(depth)?)?;
            value = Quantity::new(value.number + sign * rhs, value.time)?;
        }
    }

    fn function(&mut self, depth: usize) -> Option<Quantity> {
        // CSS Values 4 §10 要求至少支持 32 层。只递归嵌套函数，不递归运算符链。
        if depth > 32 {
            return None;
        }
        let (name, args) = self.remaining.split_once('(')?;
        if !(matches!(name, "calc" | "min" | "max" | "clamp") || depth > 1 && name.is_empty()) {
            return None;
        }
        self.remaining = args;
        let mut first = self.sum(depth)?;
        match name {
            "min" | "max" => {
                while self.eat(",") {
                    let next = first.same_unit(self.sum(depth)?)?;
                    first.number = if name == "min" {
                        first.number.min(next)
                    } else {
                        first.number.max(next)
                    };
                }
            }
            "clamp" => {
                self.eat(",").then_some(())?;
                let middle = first.same_unit(self.sum(depth)?)?;
                self.eat(",").then_some(())?;
                let upper = first.same_unit(self.sum(depth)?)?;
                first.number = first.number.max(middle.min(upper));
            }
            _ => {}
        }
        self.eat(")").then_some(first)
    }
}

/// 直接给出的负持续时间使整条声明无效。数学函数的结果在计算值阶段钳制。
pub(super) fn seconds(raw: &str, duration: bool) -> Option<f64> {
    let lower = raw.trim().to_ascii_lowercase();
    let mut input = Expression {
        remaining: &lower,
        poll: Poller::new(),
    };
    let math = lower.contains('(');
    let value = if math {
        input.function(1)?
    } else {
        input.number()?
    };
    if !input.remaining.is_empty() || value.time != 1 || !(value.number * 1000.0).is_finite() {
        return None;
    }
    if duration && value.number < 0.0 {
        return math.then_some(0.0);
    }
    Some(value.number)
}

#[cfg(test)]
mod tests {
    use super::seconds;
    #[test]
    fn time_types_precedence_range_and_units() {
        for (s, expected) in [
            ("0.1s", 0.1),
            ("1e+2mS", 0.1),
            ("-.2s", -0.2),
            ("calc(1s / 2 - 50ms)", 0.45),
            ("min(1s, 5 * 50ms)", 0.25),
            ("MAX(20ms, (100ms + .15s))", 0.25),
            ("clamp(0s, 9s, 1s)", 1.0),
            ("calc(2s * (3s / 6s))", 1.0),
        ] {
            assert_eq!(seconds(s, false), Some(expected), "{s}");
        }
        assert_eq!(seconds("calc(-1s)", true), Some(0.0));
        for bad in [
            "0",
            "2.s",
            "1 s",
            "-1ms",
            "1e309s",
            "1e308s",
            "calc(2 + 1s)",
            "calc(1s / 0)",
            "calc(1s- 1s)",
            "calc(1s * 2s)",
            "calc(1s / 2s)",
            "min(1s,)",
            "(1s)",
        ] {
            assert_eq!(seconds(bad, true), None, "{bad}");
        }
    }
}
