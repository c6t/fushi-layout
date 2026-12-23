import Cocoa
import CryptoKit

func fail(_ message: String) -> Never {
  FileHandle.standardError.write(Data((message + "\n").utf8))
  exit(2)
}

func digest(_ bytes: Data) -> String {
  SHA256.hash(data: bytes).map { String(format: "%02x", $0) }.joined()
}

struct Scenario {
  let web: Bool
  let theme: String
  let mode: String
  let count: Int
  let width = 440
  let height = 620
  let font: Data
  let dpr: Int
  let html: String
  let units: Int
  let background: [Int]
  let foreground: [Int]

  init(_ args: [String], scale: CGFloat) {
    guard args.count == 6, ["flutter", "webkit"].contains(args[1]),
      ["light", "dark", "sepia"].contains(args[3]),
      ["horizontal-tb", "vertical-rl"].contains(args[4]),
      let n = Int(args[5]), (2...30).contains(n), n.isMultiple(of: 2),
      scale == CGFloat(Int(scale)), scale > 0
    else {
      fail("用法 FlCompare flutter|webkit 字体 light|dark|sepia horizontal-tb|vertical-rl 偶数采样次数")
    }
    web = args[1] == "webkit"
    guard let font = try? Data(contentsOf: URL(fileURLWithPath: args[2])), !font.isEmpty else {
      fail("字体不可读")
    }
    self.font = font
    mode = args[4]
    theme = args[3]
    count = n
    dpr = Int(scale)
    let colors: (Int, Int)
    switch theme {
    case "dark": colors = (0x121212, 0xeaeaea)
    case "sepia": colors = (0xf4ecd8, 0x3b2f1e)
    default: colors = (0xffffff, 0x111111)
    }
    background = [16, 8, 0].map { (colors.0 >> $0) & 255 }
    foreground = [16, 8, 0].map { (colors.1 >> $0) & 255 }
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
    let bg = String(format: "#%06x", colors.0)
    let fg = String(format: "#%06x", colors.1)
    html = """
      <!doctype html><html lang="ja" data-fl-flow="neutral"><head><meta charset="utf-8">
      <meta http-equiv="Content-Security-Policy" content="default-src 'none'; font-src fl-local:; style-src 'unsafe-inline'">
      <style>@font-face{font-family:T;src:url(font.ttf)}
      html{writing-mode:\(mode);background:\(bg)}
      body{margin:0;font:1rem/1.75 T;color:\(fg);background:\(bg)}
      p{margin:0;padding:0 0 0.25em}rt{font-size:0.5em}
      ::-webkit-scrollbar{display:none}</style></head><body>\(content)</body></html>
      """
  }

  var config: [String: Any] {
    [
      "web": web, "theme": theme, "mode": mode, "dpr": dpr, "width": width, "height": height,
      "count": count, "html": html, "units": units,
    ]
  }
}
