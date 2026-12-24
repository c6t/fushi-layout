import Cocoa

struct Scenario: LocalScenario {
  let settings: ViewSettings
  let html: String
  let units: Int

  init(_ args: [String], scale: CGFloat) {
    let view = ViewSettings(args, scale: scale, extra: 0)
    settings = view
    // 从 host_stages 的原创日文样本构造章节。段首的节序保证相邻页的内容不同。
    let digits = Array("〇一二三四五六七八九")
    var content = ""
    var total = 0
    for i in 1...48 {
      let first = "第\(digits[i/10])\(digits[i%10])節。風がやみ、通りの向こうで小さな灯がともった。"
      let base = "夜空"
      let end = "を見上げた。"
      content += "<p>\(first)<ruby>\(base)<rt>よぞら</rt></ruby>\(end)</p>"
      total += (first + base + end).filter { $0 != "、" && $0 != "。" }.count
    }
    units = total
    html = """
      <!doctype html><html lang="ja" data-fl-flow="neutral"><head><meta charset="utf-8">
      <meta http-equiv="Content-Security-Policy" content="default-src 'none'; font-src fl-local:; style-src 'unsafe-inline'">
      <style>@font-face{font-family:T;src:url(font.ttf)}
      html{writing-mode:\(view.mode);background:\(view.bg)}
      body{margin:0;font:1rem/1.75 T;color:\(view.fg);background:\(view.bg)}
      p{margin:0;padding:0 0 0.25em}rt{font-size:0.5em}
      ::-webkit-scrollbar{display:none}</style></head><body>\(content)</body></html>
      """
  }
}

extension Scenario {
  var samples: Int { 4 * count + 2 }
  var scripts: Bool { false }
  var item: String? { nil }
  var changes: Set<String> { ["reflow", "scroll", "turn"] }

  func verifyWeb(_ op: String, value: Int, result: Any) -> Bool {
    guard let actual = result as? [String: Any], let width = actual["width"] as? Double,
      actual["operation"] as? String == op, actual["value"] as? Double == Double(value)
    else { return false }
    return width.isFinite && width > 0
  }

  var operation: String {
    """
    const root = document.documentElement, body = document.body;
    if (innerWidth !== w || innerHeight !== h || devicePixelRatio !== dpr ||
        getComputedStyle(root).writingMode !== mode) throw Error('网页视口或书写方向不匹配');
    const vertical = mode === 'vertical-rl';
    let applied = 0;
    if (op === 'load') {
      root.style.fontSize = '16px';
      if (!(await document.fonts.load('16px T', '風')).length) throw Error('锁定字体未加载');
      await document.fonts.ready;
    } else if (op === 'reflow') {
      root.style.fontSize = value + 'px';
      applied = parseFloat(getComputedStyle(body).fontSize);
      if (applied !== value) throw Error('改字号未生效');
    } else if (op === 'scroll') {
      scrollTo(vertical ? -value : 0, vertical ? 0 : value);
      applied = vertical ? -scrollX : scrollY;
      if (applied !== value) throw Error('滚动越界');
    } else if (op === 'page') {
      if (!body.style.columnWidth) {
        scrollTo(0, 0);
        root.style.overflow = 'hidden';
        Object.assign(body.style, {
          width:w+'px', height:h+'px', columnGap:'0px', columnFill:'auto',
          columnWidth:(vertical ? h : w)+'px', overflow:'hidden'
        });
      }
      const step = vertical ? h : w;
      body.scrollTo(vertical ? 0 : value*step, vertical ? value*step : 0);
      applied = (vertical ? body.scrollTop : body.scrollLeft) / step;
      if (applied !== value ||
          (vertical ? body.scrollHeight : body.scrollWidth) < 3*step) {
        throw Error('分页越界 '+[body.scrollWidth, body.scrollHeight, body.scrollLeft, body.scrollTop]);
      }
    } else throw Error('未知操作');
    return {operation: op, value: applied, width: body.getBoundingClientRect().width};
    """
  }
}
