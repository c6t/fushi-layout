import Cocoa

/// 两类采样入口使用相同的字体、颜色、像素比与逻辑视口。
struct ViewSettings {
  let web: Bool
  let theme: String
  let mode: String
  let count: Int
  let width = 440
  let height = 620
  let font: Data
  let dpr: Int
  let background: [Int]
  let foreground: [Int]
  let bg: String
  let fg: String

  init(_ args: [String], scale: CGFloat, extra: Int) {
    guard args.count == 6 + extra, ["flutter", "webkit"].contains(args[1]),
      ["light", "dark", "sepia"].contains(args[3]),
      ["horizontal-tb", "vertical-rl"].contains(args[4]),
      let n = Int(args[5]), (2...30).contains(n), n.isMultiple(of: 2),
      scale == CGFloat(Int(scale)), scale > 0
    else {
      fail("后端、字体、主题、书写方向、采样次数或内容类型无效")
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
    bg = String(format: "#%06x", colors.0)
    fg = String(format: "#%06x", colors.1)
  }
}

protocol LocalScenario {
  var settings: ViewSettings { get }
  var item: String? { get }
  var html: String { get }
  var units: Int { get }
}

extension LocalScenario {
  var width: Int { settings.width }
  var height: Int { settings.height }
  var dpr: Int { settings.dpr }
  var web: Bool { settings.web }
  var theme: String { settings.theme }
  var mode: String { settings.mode }
  var count: Int { settings.count }
  var font: Data { settings.font }
  var foreground: [Int] { settings.foreground }
  var background: [Int] { settings.background }

  var config: [String: Any] {
    var result: [String: Any] = [
      "web": web, "theme": theme, "mode": mode, "dpr": dpr, "width": width, "height": height,
      "count": count, "html": html, "units": units,
    ]
    if let item { result["item"] = item }
    return result
  }
}
