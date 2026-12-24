//! 样式、脚本过渡与快照采样计算相同的缓动函数。
pub(crate) use fl_script::easing::{parse_number, Easing};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keywords_and_bezier_endpoints() {
        for kw in ["ease", "ease-in", "ease-out", "ease-in-out", "linear"] {
            let e = Easing::parse(kw).unwrap();
            assert!(e.apply(0.0, false).abs() < 1e-9, "{kw}");
            assert!((e.apply(1.0, false) - 1.0).abs() < 1e-9, "{kw}");
        }
        let e = Easing::parse("cubic-bezier(0.25, 0.1, 0.25, 1)").unwrap();
        assert_eq!(e, Easing::ease());
        assert!(Easing::parse("cubic-bezier(1.5, 0, 0, 1)").is_none());
        // 中点：ease 在 0.5 处约为 0.8024。
        assert!((Easing::ease().apply(0.5, false) - 0.8024033877399112).abs() < 1e-6);
    }

    #[test]
    fn steps_follow_before_flag() {
        let e = Easing::parse("steps(4)").unwrap();
        assert_eq!(e.apply(0.5, false), 0.5);
        assert_eq!(e.apply(0.3, false), 0.25);
        assert_eq!(e.apply(1.0, false), 1.0);
        let s = Easing::parse("step-start").unwrap();
        assert_eq!(s.apply(0.0, false), 1.0);
        assert_eq!(s.apply(0.0, true), 0.0);
        let both = Easing::parse("steps(2, jump-both)").unwrap();
        assert!((both.apply(0.0, false) - 1.0 / 3.0).abs() < 1e-12);
        let none = Easing::parse("steps(3, jump-none)").unwrap();
        assert_eq!(none.apply(0.5, false), 0.5);
        assert!(Easing::parse("steps(1, jump-none)").is_none());
        assert!(Easing::parse("steps(0)").is_none());
    }

    #[test]
    fn linear_points_fill_and_extrapolate() {
        let e = Easing::parse("linear(0, 0.25, 1)").unwrap();
        assert_eq!(e.apply(0.25, false), 0.125);
        assert_eq!(e.apply(0.75, false), 0.625);
        let e = Easing::parse("linear(0, 1 50% 75%, 0)").unwrap();
        assert_eq!(e.apply(0.6, false), 1.0);
        assert_eq!(e.apply(2.0, false), -4.0);
        assert!(Easing::parse("linear(1)").is_none());
    }
}
