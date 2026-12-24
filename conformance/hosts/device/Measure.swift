import Cocoa
import FlutterMacOS

// 同时采主体和该 WKWebView 的内容进程。各自的生存期峰值不可相加。
func memory(_ pid: pid_t) -> [String: UInt64] {
  // 内核分次读取进程统计量，申请内存时可能读到先前的峰值。
  // 重读整对数值，不截掉先前观测到的占用，不把无效读数计入结果。
  var observed: UInt64 = 0
  for attempt in 0..<8 {
    // 首次读数矛盾时给内核更新统计量的机会，采样发生在帧计时之外。
    if attempt > 0 { usleep(250) }
    var info = rusage_info_v4()
    let status = withUnsafeMutablePointer(to: &info) { ptr in
      ptr.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) {
        proc_pid_rusage(pid, RUSAGE_INFO_V4, $0)
      }
    }
    guard status == 0 else { fail("进程内存读取失败，状态 \(status)") }
    observed = max(observed, info.ri_phys_footprint)
    if info.ri_lifetime_max_phys_footprint >= observed, info.ri_phys_footprint > 0 {
      return ["current": info.ri_phys_footprint, "peak": info.ri_lifetime_max_phys_footprint]
    }
  }
  fail("进程峰值未能覆盖当前占用 \(observed)")
}

final class Measurements {
  private let scene: Scenario
  private var last = ""
  private var samples = 0
  private var seen: [String: String] = [:]
  private let htmlHash: String
  private let fontHash: String
  init(_ scenario: Scenario) {
    scene = scenario
    htmlHash = digest(Data(scenario.html.utf8))
    fontHash = digest(scenario.font)
  }

  private func verify(_ bytes: Data, _ stage: String, _ value: Int) -> [String: Any] {
    let expected = scene.width * scene.height * scene.dpr * scene.dpr
    guard bytes.count == expected * 4 else { fail("像素长度错误 \(bytes.count)") }
    let paper = scene.background
    let ink = scene.foreground
    var light = 0
    var dark = 0
    bytes.withUnsafeBytes { raw in
      let pixels = raw.bindMemory(to: UInt8.self)
      for i in stride(from: 0, to: pixels.count, by: 4) {
        guard pixels[i + 3] == 255 else { continue }
        let r = Int(pixels[i])
        let g = Int(pixels[i + 1])
        let b = Int(pixels[i + 2])
        if abs(r - paper[0]) + abs(g - paper[1]) + abs(b - paper[2]) <= 9 { light += 1 }
        if abs(r - ink[0]) + abs(g - ink[1]) + abs(b - ink[2]) <= 90 { dark += 1 }
      }
    }
    guard light > expected / 3, dark > expected / 100 else {
      fail("\(stage) 无正文或主题异常，纸色 \(light)，墨色 \(dark)")
    }
    let sum = digest(bytes)
    if scene.changes.contains(stage) && sum == last {
      fail("\(stage) \(value) 画面未更新")
    }
    let key = stage + String(value)
    if let previous = seen[key], previous != sum { fail("同一状态像素不稳定 \(key)") }
    seen[key] = sum
    last = sum
    return ["paper": light, "ink": dark, "rgba": sum]
  }

  func accept(_ values: [String: Any], content: pid_t?) {
    guard let stage = values["stage"] as? String, let index = values["index"] as? Int,
      let us = values["us"] as? Int, us > 0, let value = values["value"] as? Int,
      let image = values["rgba"] as? FlutterStandardTypedData
    else { fail("采样数据无效") }
    let host = memory(getpid())
    var row: [String: Any] = [
      "backend": scene.web ? "webkit" : "flutter", "theme": scene.theme,
      "mode": scene.mode, "width": scene.width, "height": scene.height, "dpr": scene.dpr,
      "html": htmlHash, "font": fontHash, "stage": stage, "index": index, "us": us,
      "value": value, "host": host, "units": scene.units,
    ]
    row["phases"] = values["phases"]
    if let item = scene.item { row["item"] = item }
    if scene.web {
      guard let content else { fail("未取得本帧的 WebKit 内容进程") }
      row["content"] = memory(content)
      row["contentPid"] = content
    }
    row["check"] = verify(image.data, stage, value)
    guard let encoded = try? JSONSerialization.data(withJSONObject: row, options: [.sortedKeys])
    else {
      fail("不能编码记录")
    }
    FileHandle.standardOutput.write(encoded + Data([10]))
    samples += 1
  }

  func finish() {
    guard samples == scene.samples else { fail("样本不完整") }
    exit(0)
  }
}
