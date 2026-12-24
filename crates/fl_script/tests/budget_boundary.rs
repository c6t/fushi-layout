//! 主框架垫片和页面使用两个预算。整千步轮询的首个区间也必须隔离。
use fl_script::{ScriptConfig, ScriptSession};

fn session(flags: u8) -> ScriptSession {
    let config = ScriptConfig {
        enforce_call_time_limit: false,
        live_viewport: flags & 1 != 0,
        media_requests: flags & 2 != 0,
        realtime: flags & 4 != 0,
        ..ScriptConfig::default()
    };
    ScriptSession::new("<!doctype html><body></body>", config).unwrap()
}

#[test]
fn first_page_poll_does_not_inherit_bootstrap_progress() {
    let trace = |flags| {
        let mut page = session(flags);
        let initial = page.steps_used().unwrap();
        let mut charges = Vec::new();
        for _ in 0..25 {
            let result = page.eval_script("for (var i=0;i<107;i++){};i").unwrap();
            assert_eq!(result, "107");
            charges.push(page.steps_used().unwrap() - initial);
        }
        charges
    };
    let reference = trace(0);
    for flags in 1..8 {
        assert_eq!(trace(flags), reference, "宿主配置 {flags}");
    }
    // 新上下文从第一次轮询即扣费。剩余区间跨脚本保留，调用不能重置页面预算。
    assert_eq!(reference[0], 1_000);
    assert_eq!(reference[1], 1_000);
    assert!(reference[24] > reference[1]);
}

/// 子框架安装要扣页面预算，但不重开父框架尚未用完的轮询区间。
#[test]
fn subframe_setup_does_not_reset_the_parent_counter() {
    let trace = |open: bool| {
        let config = ScriptConfig {
            enforce_call_time_limit: false,
            ..ScriptConfig::default()
        };
        let mut page =
            ScriptSession::new("<!doctype html><body><iframe></iframe>", config.clone()).unwrap();
        let owner = page.frame_elements().unwrap()[0].handle;
        let code = "for (var i=0;i<107;i++){};i";
        page.eval_script(code).unwrap();
        let before = page.steps_used().unwrap();
        let _child = open.then(|| {
            let child = page
                .open_frame(
                    owner,
                    "<!doctype html><body>",
                    config,
                    fl_script::OriginPolicy::Inherit,
                )
                .unwrap();
            assert!(page.steps_used().unwrap() > before);
            child
        });
        let start = page.steps_used().unwrap();
        (0..12)
            .map(|_| {
                page.eval_script(code).unwrap();
                page.steps_used().unwrap() - start
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(trace(true), trace(false));
}
