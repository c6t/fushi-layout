//! WHATWG Console 的可观察转换、窗口隔离和虚拟时钟。
use fl_script::{ConsoleReport, ScriptConfig, ScriptSession};

fn session() -> ScriptSession {
    ScriptSession::new("<!doctype html><p>测试</p>", ScriptConfig::default()).unwrap()
}

#[test]
fn captured_errors_are_separate_from_uncaught_script_failures() {
    let mut s = ScriptSession::new(
        r#"<!doctype html><script>
        try { throw Error('原始错误'); } catch (error) { console.error(error); }
        console.assert(true); console.assert(false, '断言');
        console.log(); console.warn('警告'); console.log('正文');
        </script><script>throw Error('未捕获')</script>"#,
        ScriptConfig::default(),
    )
    .unwrap();
    let result = s.run_document_scripts().unwrap();
    assert_eq!(result.errors.len(), 1);
    assert!(result.errors[0].contains("未捕获"));
    let report = s.take_console_report().unwrap();
    assert_eq!(
        report.messages,
        [("assert", 1), ("error", 1), ("log", 1), ("warn", 1)].into()
    );
    assert_eq!(s.take_console_report().unwrap(), ConsoleReport::default());
    assert_eq!(s.take_script_errors().unwrap(), result.errors);
    assert!(s.take_script_errors().unwrap().is_empty());
}

#[test]
fn formatting_visits_only_consumed_values_and_does_not_keep_objects() {
    let mut s = session();
    let observed = s
        .eval_script(
            r#"
            let calls = 0;
            const item = { toString() { ++calls; return '42.5'; } };
            const stop = { toString() { throw Error('不应转换'); } };
            const print = console.log;
            print('%s %d %f %i %o %O', item, item, item, item, stop, stop, stop);
            print(stop); print('%d/%i/%f', Symbol(), Symbol(), Symbol());
            console.assert(true, '%s', stop);
            let error;
            try { print('%s', stop); } catch (e) { error = e.message; }
            [calls, error, Object.prototype.toString.call(console)].join()
            "#,
        )
        .unwrap();
    assert_eq!(observed, "4,不应转换,[object console]");
    assert_eq!(
        s.take_console_report().unwrap().messages,
        [("log", 3)].into()
    );
}

#[test]
fn labels_do_not_escape_the_realm_and_timers_use_virtual_time() {
    let config = ScriptConfig {
        realtime: true,
        ..ScriptConfig::default()
    };
    let mut s = ScriptSession::new("<!doctype html><p>测试</p>", config).unwrap();
    s.eval_script(
        r#"
        console.group('私有标签'); console.groupCollapsed(); console.groupEnd();
        console.count('私有标签'); console.countReset('私有标签'); console.countReset();
        console.time('私有标签'); console.time('私有标签');
        console.clear(); 'ok'
        "#,
    )
    .unwrap();
    s.advance_frame(17).unwrap();
    s.eval_script("console.timeLog('私有标签'); console.timeEnd('私有标签'); 'ok'")
        .unwrap();
    let report = s.take_console_report().unwrap();
    assert_eq!(report.max_group_depth, 2);
    assert_eq!(report.max_timer_ms, 17);
    assert_eq!(report.messages["countReset"], 1);
    assert_eq!(report.messages["warn"], 1);
    assert_eq!(report.messages["timeLog"], 1);
    assert_eq!(report.messages["timeEnd"], 1);
    assert!(!format!("{report:?}").contains("私有标签"));
    let mut other = session();
    other
        .eval_script("console.timeEnd('私有标签'); 'ok'")
        .unwrap();
    assert_eq!(
        other.take_console_report().unwrap().messages,
        [("warn", 1)].into()
    );
}
