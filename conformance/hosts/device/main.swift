import Cocoa
import FlutterMacOS

let application = NSApplication.shared
application.setActivationPolicy(.accessory)
let window = NSWindow(
  contentRect: NSRect(x: 0, y: 0, width: 400, height: 600),
  styleMask: [.borderless], backing: .buffered, defer: false)
let bounds = NSScreen.screens.map(\.frame).reduce(NSRect.zero) { $0.union($1) }
window.setFrameOrigin(NSPoint(x: bounds.minX - 10440, y: bounds.minY - 10620))
let scene = Scenario(CommandLine.arguments, scale: window.backingScaleFactor)
let metrics = Measurements(scene)
let controller = FlutterViewController()
let channel = FlutterMethodChannel(
  name: "measure", binaryMessenger: controller.engine.binaryMessenger)
let host = Host(scene.font, scripts: scene.scripts)
var browser: Browser?
channel.setMethodCallHandler { call, result in
  switch call.method {
  case "config": result(scene.config)
  case "send":
    guard !scene.web, let bytes = call.arguments as? FlutterStandardTypedData else {
      fail("请求数据无效")
    }
    host.send(bytes.data, result)
  case "close": host.close(result)
  case "web":
    guard scene.web, let msg = call.arguments as? [String: Any] else { fail("网页命令无效") }
    if browser == nil { browser = Browser(scene, parent: controller.view) }
    browser?.send(msg, result)
  case "readback":
    guard let browser else { fail("缺少网页实例") }
    result(browser.readback())
  case "sample":
    guard let values = call.arguments as? [String: Any] else { fail("样本字典无效") }
    metrics.accept(values, content: browser?.process)
    result(nil)
  case "done": metrics.finish()
  case "failed": fail(call.arguments as? String ?? "Flutter 调用失败")
  default: fail("未知命令 \(call.method)")
  }
}
window.contentViewController = controller
window.ignoresMouseEvents = true
window.orderFrontRegardless()
window.setContentSize(NSSize(width: scene.width, height: scene.height))
window.contentView?.layoutSubtreeIfNeeded()
DispatchQueue.main.asyncAfter(deadline: .now() + 180) { fail("运行超时") }
application.run()
