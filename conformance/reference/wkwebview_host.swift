// WebKit 参考端的 WKWebView 宿主（macOS 14+）：extract_webkit.mjs 经标准输入输出驱动它，
// 用系统自带的 WebKit（与 Safari 同一引擎）渲染用例。
//
// 编译：swiftc -O conformance/reference/wkwebview_host.swift -o <输出路径>
// 协议：每行一个 JSON 请求，每行一个 JSON 应答（同一 id）。请求不是合法 JSON 时回 {"id":0,"ok":false,...}。
//   {"id":1,"cmd":"hello"}                          → {"id":1,"ok":true,"value":{"webkit":"<WebKit 版本>"}}
//   {"id":2,"cmd":"open","url":"file:///…","readAccess":"/…","width":360,"height":640,"scripts":["…"]}
//        新建一个非持久化 WKWebView，按顺序注册文档创建时执行的脚本（所有框架），导航并等 load 完成
//        → {"id":2,"ok":true,"value":{"dpr":2}}
//   {"id":3,"cmd":"eval","js":"<表达式>"}            表达式的值（Promise 会等待）按 JSON 回传
//   {"id":4,"cmd":"screenshot"}                     → {"id":4,"ok":true,"value":"<PNG base64>"}
//   {"id":5,"cmd":"blocked"}                        → 打开以来被拦下的外网请求与主框架的后续导航
//        {"requests":["CONNECT host:443", "http://host/path", …],"navigations":["file:///…", …]}
//   {"id":6,"cmd":"close"}                          关闭当前页面
//
// 外网请求：页面的数据存储把代理指向宿主自建的本地 HTTP 代理（WKWebsiteDataStore.proxyConfigurations），
// 代理拒绝一切连接并逐条记下目标（CONNECT 的 host:port 或绝对 URL），由 blocked 命令回传给提取器的守卫。
// 主框架导航：load 完成后脚本发起的主框架导航一律取消并记下，提取器据此判失败。
// 窗口：放在所有屏幕之外，并关闭 WKWebView 的窗口遮挡检测（SPI _setWindowOcclusionDetectionEnabled:）。
// 实测（macOS 27.2）不关时离屏窗口里 document.visibilityState 为 hidden、requestAnimationFrame 每秒 0 帧；
// 窗口被遮挡或锁屏同理。提取器靠真实帧等待渲染落定，所以 SPI 不存在即报错退出，不静默降级。
// 时区：进程池配置的 timeZoneOverride（SPI _WKProcessPoolConfiguration）设为 UTC（与引擎垫片一致：
// 本地时间按 UTC 解释）。WebContent 进程由 launchd 拉起，不继承宿主的 TZ 环境变量（实测）。
// --measure-dpr <宽> <高> 在相同位置创建离屏窗口并输出其实际倍率，不启动页面或代理。
import AppKit
import Foundation
import Network
import WebKit

/// 拒绝一切连接、逐条记下目标的本地 HTTP 代理。
final class DenyProxy {
    private let listener: NWListener
    private let queue = DispatchQueue(label: "fl-deny-proxy")
    private var targets: [String] = []
    private let lock = NSLock()

    init() throws {
        let params = NWParameters.tcp
        params.requiredLocalEndpoint = NWEndpoint.hostPort(host: "127.0.0.1", port: .any)
        listener = try NWListener(using: params)
        listener.newConnectionHandler = { [weak self] conn in self?.accept(conn) }
    }

    /// 启动并等到拿到端口。
    func start() throws -> NWEndpoint.Port {
        let ready = DispatchSemaphore(value: 0)
        var failure: NWError?
        listener.stateUpdateHandler = { state in
            switch state {
            case .ready: ready.signal()
            case .failed(let e):
                failure = e
                ready.signal()
            default: break
            }
        }
        listener.start(queue: queue)
        ready.wait()
        if let failure { throw failure }
        guard let port = listener.port else { throw NWError.posix(.EADDRNOTAVAIL) }
        return port
    }

    /// 已记下的目标（打开页面以来）。
    func list() -> [String] {
        lock.lock()
        defer { lock.unlock() }
        return targets
    }

    /// 打开新页面时清空。
    func reset() {
        lock.lock()
        targets = []
        lock.unlock()
    }

    private func record(_ target: String) {
        lock.lock()
        targets.append(target)
        lock.unlock()
    }

    private func accept(_ conn: NWConnection) {
        conn.start(queue: queue)
        receiveHead(conn, Data())
    }

    /// 读到请求头结束（空行）为止，解析请求行，回 403 并断开。
    private func receiveHead(_ conn: NWConnection, _ head: Data) {
        conn.receive(minimumIncompleteLength: 1, maximumLength: 16 * 1024) { [weak self] data, _, done, error in
            guard let self else { return }
            var buf = head
            if let data { buf.append(data) }
            let end = buf.range(of: Data("\r\n\r\n".utf8))
            if end == nil && !done && error == nil && buf.count < 64 * 1024 {
                self.receiveHead(conn, buf)
                return
            }
            let line = String(decoding: buf.prefix(while: { $0 != 0x0D && $0 != 0x0A }), as: UTF8.self)
            let parts = line.split(separator: " ")
            if parts.count >= 2 {
                let method = parts[0].uppercased()
                let target = String(parts[1])
                // CONNECT 带的是 host:port（https、wss 与经隧道的 http 都走它），其它方法带绝对 URL。
                self.record(method == "CONNECT" ? "CONNECT \(target)" : target)
            } else {
                self.record("<无法解析的代理请求：\(line)>")
            }
            let body = Data("HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".utf8)
            conn.send(content: body, completion: .contentProcessed { _ in conn.cancel() })
        }
    }
}

/// 调 WebKit 的 SPI；不存在即报错退出（宿主不能在缺能力时继续出不可信的结果）。
func requireSelector(_ target: NSObject, _ name: String) -> Selector {
    let sel = NSSelectorFromString(name)
    if !target.responds(to: sel) {
        FileHandle.standardError.write(Data("此版本的 WebKit 没有 \(name)，宿主无法保证确定性\n".utf8))
        exit(2)
    }
    return sel
}

/// 关闭窗口遮挡检测：离屏 / 被遮挡 / 锁屏时页面仍按可见处理，requestAnimationFrame 照常出帧。
func disableOcclusionDetection(_ webView: WKWebView) {
    let sel = requireSelector(webView, "_setWindowOcclusionDetectionEnabled:")
    typealias Setter = @convention(c) (AnyObject, Selector, Bool) -> Void
    let setter = unsafeBitCast(webView.method(for: sel), to: Setter.self)
    setter(webView, sel, false)
}

/// 时区固定为 UTC 的进程池（所有页面共用）。
func makeUtcProcessPool() -> WKProcessPool {
    guard let configClass = NSClassFromString("_WKProcessPoolConfiguration") as? NSObject.Type else {
        FileHandle.standardError.write(Data("此版本的 WebKit 没有 _WKProcessPoolConfiguration\n".utf8))
        exit(2)
    }
    let poolConfig = configClass.init()
    _ = requireSelector(poolConfig, "setTimeZoneOverride:")
    poolConfig.setValue("UTC", forKey: "timeZoneOverride")
    let pool = WKProcessPool()
    let initSel = requireSelector(pool, "_initWithConfiguration:")
    guard let configured = WKProcessPool.perform(NSSelectorFromString("alloc"))?.takeUnretainedValue()
        .perform(initSel, with: poolConfig)?.takeRetainedValue() as? WKProcessPool
    else {
        FileHandle.standardError.write(Data("无法用 _initWithConfiguration: 建进程池\n".utf8))
        exit(2)
    }
    return configured
}

// 完全离屏的窗口没有所属屏幕。即使显式传入主屏，实际后备存储的倍率也可能不同。
func offscreenWindow(_ frame: NSRect, content: NSView) -> NSWindow {
    let window = NSWindow(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
    window.contentView = content
    let screens = NSScreen.screens.map(\.frame).reduce(NSRect.zero) { $0.union($1) }
    window.setFrameOrigin(NSPoint(x: screens.minX - frame.width - 10_000, y: screens.minY - frame.height - 10_000))
    window.orderFrontRegardless()
    return window
}

final class Host: NSObject, WKNavigationDelegate {
    private var window: NSWindow?
    private var webView: WKWebView?
    private var pendingLoad: ((String?) -> Void)?
    private var loaded = false
    private var navigations: [String] = []
    private let proxy: DenyProxy
    private let proxyPort: NWEndpoint.Port
    private let processPool = makeUtcProcessPool()

    init(proxy: DenyProxy, port: NWEndpoint.Port) {
        self.proxy = proxy
        self.proxyPort = port
    }

    /// 写出一行应答（主线程调用）。
    func reply(_ id: Int, ok: Bool, value: Any? = nil, error: String? = nil) {
        var obj: [String: Any] = ["id": id, "ok": ok]
        if let value { obj["value"] = value }
        if let error { obj["error"] = error }
        guard let data = try? JSONSerialization.data(withJSONObject: obj, options: [.fragmentsAllowed]) else {
            FileHandle.standardOutput.write(Data("{\"id\":\(id),\"ok\":false,\"error\":\"应答无法序列化\"}\n".utf8))
            return
        }
        FileHandle.standardOutput.write(data)
        FileHandle.standardOutput.write(Data("\n".utf8))
    }

    func handle(_ req: [String: Any]) {
        let id = req["id"] as? Int ?? 0
        switch req["cmd"] as? String ?? "" {
        case "hello":
            let version = Bundle(for: WKWebView.self).infoDictionary?["CFBundleVersion"] as? String ?? "?"
            reply(id, ok: true, value: ["webkit": version])
        case "open":
            open(req) { err in
                if let err { self.reply(id, ok: false, error: err) } else {
                    self.reply(id, ok: true, value: ["dpr": self.window?.backingScaleFactor ?? 0])
                }
            }
        case "eval":
            guard let webView, let js = req["js"] as? String else {
                reply(id, ok: false, error: "没有打开的页面或缺少 js")
                return
            }
            // 统一按 JSON 文本回传：undefined 记作 null，避免 WebKit 的对象桥接丢精度或丢字段。
            let body = "const v = await (\(js)); return v === undefined ? 'null' : JSON.stringify(v);"
            webView.callAsyncJavaScript(body, arguments: [:], in: nil, in: .page) { result in
                switch result {
                case .success(let v):
                    let text = v as? String ?? "null"
                    let parsed = try? JSONSerialization.jsonObject(with: Data(text.utf8), options: [.fragmentsAllowed])
                    self.reply(id, ok: true, value: parsed ?? NSNull())
                case .failure(let e):
                    let info = (e as NSError).userInfo
                    let message = info["WKJavaScriptExceptionMessage"] as? String ?? e.localizedDescription
                    self.reply(id, ok: false, error: message)
                }
            }
        case "screenshot":
            guard let webView else {
                reply(id, ok: false, error: "没有打开的页面")
                return
            }
            let config = WKSnapshotConfiguration()
            config.rect = webView.bounds
            config.afterScreenUpdates = true
            webView.takeSnapshot(with: config) { image, error in
                guard let image, let tiff = image.tiffRepresentation, let rep = NSBitmapImageRep(data: tiff),
                    let png = rep.representation(using: .png, properties: [:])
                else {
                    self.reply(id, ok: false, error: error?.localizedDescription ?? "截图失败")
                    return
                }
                self.reply(id, ok: true, value: png.base64EncodedString())
            }
        case "blocked":
            reply(id, ok: true, value: ["requests": proxy.list(), "navigations": navigations])
        case "close":
            closePage()
            reply(id, ok: true)
        default:
            reply(id, ok: false, error: "未知命令")
        }
    }

    private func closePage() {
        webView?.navigationDelegate = nil
        webView?.removeFromSuperview()
        webView = nil
        window?.orderOut(nil)
        window = nil
    }

    private func open(_ req: [String: Any], done: @escaping (String?) -> Void) {
        guard let urlText = req["url"] as? String, let url = URL(string: urlText),
            let access = req["readAccess"] as? String,
            let width = req["width"] as? Double, let height = req["height"] as? Double
        else {
            done("open 缺少 url / readAccess / width / height")
            return
        }
        let scripts = req["scripts"] as? [String] ?? []
        closePage()
        proxy.reset()
        navigations = []
        loaded = false
        let config = WKWebViewConfiguration()
        config.processPool = processPool
        let store = WKWebsiteDataStore.nonPersistent()
        store.proxyConfigurations = [
            ProxyConfiguration(httpCONNECTProxy: .hostPort(host: "127.0.0.1", port: proxyPort), tlsOptions: nil)
        ]
        config.websiteDataStore = store
        for source in scripts {
            config.userContentController.addUserScript(
                WKUserScript(source: source, injectionTime: .atDocumentStart, forMainFrameOnly: false))
        }
        let frame = NSRect(x: 0, y: 0, width: width, height: height)
        let webView = WKWebView(frame: frame, configuration: config)
        disableOcclusionDetection(webView)
        webView.navigationDelegate = self
        self.window = offscreenWindow(frame, content: webView)
        self.webView = webView
        self.pendingLoad = done
        webView.loadFileURL(url, allowingReadAccessTo: URL(fileURLWithPath: access))
    }

    /// load 完成之后的主框架跨文档导航（脚本改 location、reload、提交表单等）一律取消并记下；
    /// 同文档的锚点跳转与子框架导航照常进行。
    func webView(
        _ webView: WKWebView, decidePolicyFor navigationAction: WKNavigationAction,
        decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
    ) {
        let main = navigationAction.targetFrame?.isMainFrame ?? true
        let target = navigationAction.request.url
        let sameDocument =
            target?.fragment != nil && target?.absoluteString.split(separator: "#").first
                == webView.url?.absoluteString.split(separator: "#").first
        if main && loaded && !sameDocument {
            navigations.append(navigationAction.request.url?.absoluteString ?? "<未知地址>")
            decisionHandler(.cancel)
            return
        }
        decisionHandler(.allow)
    }

    func webView(_: WKWebView, didFinish _: WKNavigation!) {
        loaded = true
        pendingLoad?(nil)
        pendingLoad = nil
    }

    func webView(_: WKWebView, didFail _: WKNavigation!, withError error: Error) {
        pendingLoad?("导航失败：\(error.localizedDescription)")
        pendingLoad = nil
    }

    func webView(
        _: WKWebView, didFailProvisionalNavigation _: WKNavigation!, withError error: Error
    ) {
        pendingLoad?("导航失败：\(error.localizedDescription)")
        pendingLoad = nil
    }
}

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
if CommandLine.arguments.dropFirst().first == "--measure-dpr" {
    let args = CommandLine.arguments
    guard args.count == 4,
        let width = Double(args[2]), width.isFinite, width > 0,
        let height = Double(args[3]), height.isFinite, height > 0
    else {
        FileHandle.standardError.write(Data("--measure-dpr 需要正数宽高\n".utf8))
        exit(2)
    }
    DispatchQueue.main.async {
        let frame = NSRect(x: 0, y: 0, width: width, height: height)
        let window = offscreenWindow(frame, content: NSView(frame: frame))
        print(window.backingScaleFactor)
        window.orderOut(nil)
        exit(0)
    }
    app.run()
    exit(2)
}
let proxy: DenyProxy
let port: NWEndpoint.Port
do {
    proxy = try DenyProxy()
    port = try proxy.start()
} catch {
    FileHandle.standardError.write(Data("本地拒绝代理启动失败：\(error)\n".utf8))
    exit(2)
}
let host = Host(proxy: proxy, port: port)
Thread.detachNewThread {
    while let line = readLine() {
        guard let data = line.data(using: .utf8),
            let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else {
            DispatchQueue.main.async { host.reply(0, ok: false, error: "请求不是合法的 JSON 对象") }
            continue
        }
        DispatchQueue.main.async { host.handle(obj) }
    }
    DispatchQueue.main.async { exit(0) }
}
app.run()
