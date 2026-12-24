import Cocoa
import FlutterMacOS
import WebKit

/// 只注册本次测量需要的两种内存资源。文档与字体必须同源，外部 URL 一律拒绝。
private enum Resource: String {
  case page = "reader.html"
  case font = "font.ttf"

  static let scheme = "fl-local"

  var url: URL {
    var components = URLComponents()
    components.scheme = Self.scheme
    components.host = "bench"
    components.path = "/" + rawValue
    guard let result = components.url else { fail("无效的本地采样资源") }
    return result
  }
}

private final class Local: NSObject, WKURLSchemeHandler {
  let scene: Scenario
  init(_ scenario: Scenario) { scene = scenario }

  func webView(_: WKWebView, start task: WKURLSchemeTask) {
    guard let url = task.request.url else { fail("缺少资源地址") }
    let bytes: Data
    let mime: String
    switch url.absoluteString {
    case Resource.page.url.absoluteString:
      bytes = Data(scene.html.utf8)
      mime = "text/html"
    case Resource.font.url.absoluteString:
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

  func webView(_: WKWebView, stop _: WKURLSchemeTask) {
    // start 在当前调用内同步返回内存数据，没有后台任务需要取消。
  }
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
    configuration.setURLSchemeHandler(Local(scenario), forURLScheme: Resource.scheme)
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
      view.load(URLRequest(url: Resource.page.url, cachePolicy: .reloadIgnoringLocalCacheData))
    } else {
      perform(op, value: value)
    }
  }

  func webView(
    _: WKWebView, decidePolicyFor action: WKNavigationAction,
    decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
  ) {
    decisionHandler(action.request.url == Resource.page.url ? .allow : .cancel)
  }

  func webView(_: WKWebView, didFinish _: WKNavigation!) {
    perform("load", value: 0)
  }

  func webView(_: WKWebView, didFail _: WKNavigation!, withError error: Error) {
    fail("网页加载失败 \(error)")
  }

  func webView(
    _: WKWebView, didFailProvisionalNavigation _: WKNavigation!,
    withError error: Error
  ) {
    fail("网页连接失败 \(error)")
  }

  func webViewWebContentProcessDidTerminate(_: WKWebView) { fail("网页内容进程已退出") }

  private func perform(_ op: String, value: Int) {
    let js = scene.operation
    view.callAsyncJavaScript(
      js,
      arguments: [
        "op": op, "value": value, "w": scene.width,
        "h": scene.height, "dpr": scene.dpr, "mode": scene.mode,
      ], in: nil, in: .page
    ) { result in
      switch result {
      case .success(let response):
        guard self.scene.verifyWeb(op, value: value, result: response) else {
          fail("网页操作没有得到预期的文档状态")
        }
        self.snapshot()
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
