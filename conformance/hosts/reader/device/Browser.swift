import Cocoa
import FlutterMacOS
import WebKit

private let origin = URL(string: "fl-local://bench/reader.html")!

private final class Local: NSObject, WKURLSchemeHandler {
  let scene: Scenario
  init(_ scenario: Scenario) { scene = scenario }

  func webView(_ webView: WKWebView, start task: WKURLSchemeTask) {
    guard let url = task.request.url else { fail("缺少资源地址") }
    let bytes: Data
    let mime: String
    switch url.absoluteString {
    case origin.absoluteString:
      bytes = Data(scene.html.utf8)
      mime = "text/html"
    case "fl-local://bench/font.ttf":
      bytes = scene.font
      mime = "font/ttf"
    default: fail("禁止请求外部资源")
    }
    let response = URLResponse(
      url: url, mimeType: mime, expectedContentLength: bytes.count,
      textEncodingName: mime == "text/html" ? "utf-8" : nil)
    task.didReceive(response)
    task.didReceive(bytes)
    task.didFinish()
  }

  func webView(_ webView: WKWebView, stop task: WKURLSchemeTask) {}
}

final class Browser: NSObject, WKNavigationDelegate {
  private let scene: Scenario
  private let view: WKWebView
  private var pending: FlutterResult?
  private var bitmap: CGImage?

  init(_ scenario: Scenario, parent: NSView) {
    scene = scenario
    let configuration = WKWebViewConfiguration()
    configuration.websiteDataStore = .nonPersistent()
    configuration.setURLSchemeHandler(Local(scenario), forURLScheme: "fl-local")
    view = WKWebView(frame: parent.bounds, configuration: configuration)
    super.init()
    view.navigationDelegate = self
    // 与仓库的 WebKit 参考宿主一样，离屏时保持视图更新。仅限本机诊断。
    let sel = NSSelectorFromString("_setWindowOcclusionDetectionEnabled:")
    guard view.responds(to: sel) else { fail("此 WebKit 无法禁用离屏节流") }
    typealias Setter = @convention(c) (AnyObject, Selector, Bool) -> Void
    unsafeBitCast(view.method(for: sel), to: Setter.self)(view, sel, false)
    parent.addSubview(view)
  }

  var process: pid_t? {
    let sel = NSSelectorFromString("_webProcessIdentifier")
    guard view.responds(to: sel) else { return nil }
    typealias Getter = @convention(c) (AnyObject, Selector) -> pid_t
    let pid = unsafeBitCast(view.method(for: sel), to: Getter.self)(view, sel)
    return pid > 0 ? pid : nil
  }

  func send(_ message: [String: Any], _ result: @escaping FlutterResult) {
    guard pending == nil, bitmap == nil, let op = message["operation"] as? String,
      let value = message["value"] as? Int
    else { fail("非法或重叠的网页操作") }
    pending = result
    if op == "load" {
      view.load(URLRequest(url: origin, cachePolicy: .reloadIgnoringLocalCacheData))
    } else {
      perform(op, value: value)
    }
  }

  func webView(
    _ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
    decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
  ) {
    decisionHandler(action.request.url == origin ? .allow : .cancel)
  }

  func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
    perform("load", value: 0)
  }

  func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
    fail("网页加载失败 \(error)")
  }

  func webView(
    _ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!,
    withError error: Error
  ) {
    fail("网页连接失败 \(error)")
  }

  func webViewWebContentProcessDidTerminate(_ webView: WKWebView) { fail("网页内容进程已退出") }

  private func perform(_ op: String, value: Int) {
    let js = """
      const root = document.documentElement, body = document.body;
      if (innerWidth !== w || innerHeight !== h || devicePixelRatio !== dpr ||
          getComputedStyle(root).writingMode !== mode) throw Error('网页视口或书写方向不匹配');
      const vertical = mode === 'vertical-rl';
      if (op === 'load') {
        root.style.fontSize = '16px';
        if (!(await document.fonts.load('16px T', '風')).length) throw Error('锁定字体未加载');
        await document.fonts.ready;
      } else if (op === 'reflow') {
        root.style.fontSize = value + 'px';
        if (parseFloat(getComputedStyle(body).fontSize) !== value) throw Error('改字号未生效');
      } else if (op === 'scroll') {
        scrollTo(vertical ? -value : 0, vertical ? 0 : value);
        if ((vertical ? -scrollX : scrollY) !== value) throw Error('滚动越界');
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
        if ((vertical ? body.scrollTop : body.scrollLeft) !== value*step ||
            (vertical ? body.scrollHeight : body.scrollWidth) < 3*step) {
          throw Error('分页越界 '+[body.scrollWidth, body.scrollHeight, body.scrollLeft, body.scrollTop]);
        }
      } else throw Error('未知操作');
      return body.getBoundingClientRect().width;
      """
    view.callAsyncJavaScript(
      js,
      arguments: [
        "op": op, "value": value, "w": scene.width,
        "h": scene.height, "dpr": scene.dpr, "mode": scene.mode,
      ], in: nil, in: .page
    ) { result in
      switch result {
      case .success: self.snapshot()
      case .failure(let error): fail("网页操作 \(op) 失败 \((error as NSError).userInfo)")
      }
    }
  }

  private func snapshot() {
    let config = WKSnapshotConfiguration()
    config.rect = view.bounds
    config.afterScreenUpdates = true
    view.takeSnapshot(with: config) { [self] image, error in
      let w = scene.width * scene.dpr
      let h = scene.height * scene.dpr
      guard let output = image?.cgImage(forProposedRect: nil, context: nil, hints: nil),
        output.width == w, output.height == h
      else {
        fail("截图尺寸不匹配或无图像 \(error?.localizedDescription ?? "")")
      }
      bitmap = output
      let reply = pending
      pending = nil
      reply?(nil)
    }
  }

  func readback() -> FlutterStandardTypedData {
    guard let output = bitmap else { fail("未生成网页快照") }
    bitmap = nil
    let w = output.width
    let h = output.height
    var rgba = Data(count: w * h * 4)
    rgba.withUnsafeMutableBytes { p in
      guard
        let canvas = CGContext(
          data: p.baseAddress, width: w, height: h, bitsPerComponent: 8,
          bytesPerRow: 4 * w, space: CGColorSpace(name: CGColorSpace.sRGB)!,
          bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
      else { fail("不能创建 RGBA 画布") }
      canvas.draw(output, in: CGRect(x: 0, y: 0, width: w, height: h))
    }
    return FlutterStandardTypedData(bytes: rgba)
  }
}
