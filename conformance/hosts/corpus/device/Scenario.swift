import Cocoa
import CryptoKit

// 只构造仓库内原创的固定内容。不能从采样命令、清单或页面传入脚本、样式和网络地址。
enum Category: String {
  case popup, lyrics, srs, manga, tools

  var interactive: Bool { self == .popup || self == .srs }

  var words: [String] {
    switch self {
    case .popup: return ["星明かり【名詞】", "星の光で辺りが明るいこと"]
    case .lyrics: return ["遠い光をたどる", "朝の海へ向かう"]
    case .srs: return ["裏返して読みを確認", "ほしあかり"]
    case .manga: return ["港まで少し急ごう", "船はまだ出ないよ"]
    case .tools: return ["辞書の文字見本", "振り仮名と余白の確認"]
    }
  }

  var style: String {
    switch self {
    case .popup: return "#toggle{border:2px solid;font-weight:700}"
    case .lyrics: return "p{letter-spacing:1px}span{display:block}"
    case .srs: return "#toggle{text-align:center;border:2px solid;border-radius:8px}"
    case .manga:
      return """
        p{width:132px;height:136px;padding:8px;transform:translate(4px,4px);
        border:2px solid;border-radius:16px}
        """
    case .tools: return "p{padding:0.25em;border-block-end:1px solid}"
    }
  }

  var prefix: String {
    if interactive { return "<div id=toggle role=button tabindex=0>\(words[0])</div>" }
    if self == .manga { return "<p>\(words[0])</p><p>\(words[1])</p>" }
    return "<span id=one>\(words[0])</span><span id=two>\(words[1])</span>"
  }

  func paragraph(_ index: String) -> String {
    let start = "<b>\(index)</b>　"
    switch self {
    case .popup:
      return start + "用例　<ruby>星<rt>ほし</rt></ruby>明かりの下で、古い地図を開いた。"
    case .lyrics:
      return start + "窓を開けて　新しい風を迎えよう。"
    case .srs:
      return start + "例文　夜空に星が一つ輝く。<ruby>夜空<rt>よぞら</rt></ruby>を見上げた。"
    case .manga: return start + "次の角を右に曲がると船着き場だ。"
    case .tools:
      return start + "見出し語と解説。<ruby>言葉<rt>ことば</rt></ruby>の使い方を読み比べる。"
    }
  }

  var toggleScript: String {
    guard interactive else { return "" }
    return """
      const toggle = document.getElementById('toggle');
      let active = false;
      toggle.onclick = function () {
        active = !active;
        toggle.textContent = active ? '\(words[1])' : '\(words[0])';
      };
      """
  }
}

struct Scenario: LocalScenario {
  let settings: ViewSettings
  let html: String
  let category: Category
  let units = 60

  init(_ args: [String], scale: CGFloat) {
    let view = ViewSettings(args, scale: scale, extra: 1)
    settings = view
    guard let subject = Category(rawValue: args[6]) else { fail("内容类别不在矩阵内") }
    category = subject
    let digits = Array("〇一二三四五六七八九")
    var content = subject.prefix
    for i in 1...units {
      let number = "\(digits[i / 10])\(digits[i % 10])"
      content += "<p>\(subject.paragraph(number))</p>"
    }
    let script = subject.toggleScript
    let hash = Data(SHA256.hash(data: Data(script.utf8))).base64EncodedString()
    let permission = subject.interactive ? "'sha256-\(hash)'" : "'none'"
    if subject.interactive { content += "<script>\(script)</script>" }
    html = """
      <!doctype html><html lang="ja" data-fl-flow="neutral"><head><meta charset="utf-8">
      <meta http-equiv="Content-Security-Policy" content="default-src 'none'; font-src fl-local:; style-src 'unsafe-inline'; script-src \(permission)">
      <style>@font-face{font-family:T;src:url(font.ttf)}
      html{writing-mode:\(view.mode);background:\(view.bg)}
      body{margin:0;font:1rem/1.75 T;color:\(view.fg);background:\(view.bg)}
      p{margin:0;padding-block-end:0.5em}rt{font-size:0.5em}
      #toggle{padding:6px;font-size:1.125em;line-height:2}
      ::-webkit-scrollbar{display:none}
      \(subject.style)</style></head><body data-kind="\(subject.rawValue)">\(content)</body></html>
      """
  }

  var samples: Int { 1 + 4 * count }
  var scripts: Bool { category.interactive }
  var item: String? { category.rawValue }
  var changes: Set<String> { ["action", "scroll", "turn"] }

  func verifyWeb(_ op: String, value: Int, result: Any) -> Bool {
    guard ["load", "action", "scroll", "turn"].contains(op), let actual = result as? Int else { return false }
    return actual == value
  }
}
extension Scenario {
  var operation: String {
    """
    const root = document.documentElement, body = document.body, kind = body.dataset.kind;
    const vertical = mode === 'vertical-rl';
    if (innerWidth !== w || innerHeight !== h || devicePixelRatio !== dpr ||
        getComputedStyle(root).writingMode !== mode || kind !== '\(category.rawValue)') {
      throw Error('网页环境与采样项不符');
    }
    if (op === 'load') {
      root.style.fontSize = '16px';
      if (!(await document.fonts.load('16px T', '星')).length) throw Error('锁定字体未加载');
      await document.fonts.ready;
      if (body.querySelectorAll('p').length !== \(units) + (kind === 'manga' ? 2 : 0)) {
        throw Error('文档内容不完整');
      }
      return 0;
    }
    if (op === 'turn' || op === 'scroll') {
      getSelection().removeAllRanges();
      document.getElementById('mark')?.remove();
      if (kind === 'lyrics') {
        for (const id of ['one','two']) document.getElementById(id).style.background = '';
      }
      const distance = op === 'scroll' ? value : value * (vertical ? w : h);
      scrollTo(vertical ? -distance : 0, vertical ? 0 : distance);
      if ((vertical ? -scrollX : scrollY) !== distance) throw Error('超出滚动范围');
      return value;
    }
    if (op !== 'action') throw Error('未知操作');
    const answer = ['\(category.words[0])', '\(category.words[1])'];
    if (kind === 'popup' || kind === 'srs') {
      const target = document.elementFromPoint(vertical ? w - 24 : 24, 24);
      if (target.id !== 'toggle') throw Error('未命中目标');
      target.click();
      return answer.indexOf(target.textContent);
    }
    if (kind === 'lyrics') {
      const lines = ['one', 'two'].map(id => document.getElementById(id));
      for (const line of lines) line.style.background = '';
      const chosen = lines.filter(line => line.textContent === answer[value]);
      if (chosen.length !== 1) throw Error('歌词定位失败');
      chosen[0].style.background = 'rgba(81,178,235,.412)';
      return lines.indexOf(chosen[0]);
    }
    if (kind === 'manga') {
      const x = vertical ? w - 20 - value * 152 : 22;
      const y = vertical ? 22 : 28 + value * 156;
      const range = document.caretRangeFromPoint(x, y);
      if (!range || range.startContainer.nodeType !== Node.TEXT_NODE ||
          range.startContainer.data !== answer[value]) throw Error('未命中气泡正文');
      range.setEnd(range.startContainer,range.startOffset + 1);
      const selection = getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
      if (selection.toString().length !== 1) throw Error('选区未生效');
      // 离屏快照不一定绘制系统选区。用命中范围的真实坐标叠加与原生端相同的标记层。
      const rect = range.getBoundingClientRect();
      selection.removeAllRanges();
      if (!(rect.width > 0 && rect.height > 0)) throw Error('所选文字没有几何');
      document.getElementById('mark')?.remove();
      const marker = document.createElement('div');
      marker.id = 'mark';
      Object.assign(marker.style, {
        position:'fixed', pointerEvents:'none', zIndex:1, background:'rgba(241,177,37,.361)',
        left:rect.left+'px', top:rect.top+'px', width:rect.width+'px', height:rect.height+'px'
      });
      body.appendChild(marker);
      if (marker.getBoundingClientRect().width <= 0) throw Error('高亮层没有显示');
      return answer.indexOf(range.startContainer.data);
    }
    if (kind === 'tools') {
      root.style.fontSize = value ? '20px' : '16px';
      return [16,20].indexOf(parseFloat(getComputedStyle(body).fontSize));
    }
    throw Error('未知内容类型');
    """
  }
}
