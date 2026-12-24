import Cocoa
import FlutterMacOS

// 仅授权读取内置日文字体。会话接管一次强引用，销毁时归还该引用。
private final class Resources {
  let font: Data
  init(_ font: Data) { self.font = font }
}

private let readFont: FlReadResourceFn = { context, kind, key, length, maximum, write, writer in
  guard let context, kind == FL_RESOURCE_FONT, let key, let write,
    UnsafeBufferPointer(start: key, count: length).elementsEqual("font.ttf".utf8)
  else { return 0 }
  let bytes = Unmanaged<Resources>.fromOpaque(context).takeUnretainedValue().font
  guard bytes.count <= maximum else { return 0 }
  return bytes.withUnsafeBytes {
    write(writer, $0.bindMemory(to: UInt8.self).baseAddress, bytes.count)
  }
}

private func check(_ status: UInt32, _ operation: String) {
  guard status == FL_OK else { fail("宿主调用 \(operation) 失败 \(status)") }
}

final class Host {
  private let queue = DispatchQueue(label: "local.fushi.session")
  private var session: UInt32 = 0
  private let font: Data
  private let scripts: Bool
  init(_ font: Data, scripts: Bool) {
    self.font = font
    self.scripts = scripts
  }

  private func open() {
    let data = Unmanaged.passRetained(Resources(font))
    var callbacks = FlResourceCallbacks(
      user_data: data.toOpaque(), read: readFont,
      drop_data: { if let p = $0 { Unmanaged<Resources>.fromOpaque(p).release() } })
    let status = fl_session_open(1, 0, scripts ? 1 : 0, &callbacks, &session)
    if status != FL_OK { data.release() }
    check(status, "open")
  }

  private func part(_ output: FlOutput, _ kind: UInt32, _ length: UInt64)
    -> FlutterStandardTypedData
  {
    var data = Data(count: Int(length))
    data.withUnsafeMutableBytes { raw in
      check(
        fl_session_read(
          session, output.handle, kind, 0,
          raw.bindMemory(to: UInt8.self).baseAddress, raw.count), "read")
    }
    return FlutterStandardTypedData(bytes: data)
  }

  func send(_ request: Data, _ reply: @escaping FlutterResult) {
    queue.async { [self] in
      if session == 0 { open() }
      var output = FlOutput()
      request.withUnsafeBytes { bytes in
        check(
          fl_session_send(
            session, 1, bytes.bindMemory(to: UInt8.self).baseAddress,
            bytes.count, &output), "send")
      }
      let parts = [
        part(output, FL_PART_METADATA, output.metadata_len),
        part(output, FL_PART_PNG, output.png_len),
      ]
      check(fl_session_release(session, output.handle), "release")
      DispatchQueue.main.async { reply(parts) }
    }
  }

  func close(_ reply: @escaping FlutterResult) {
    queue.async { [self] in
      check(fl_session_destroy(session), "destroy")
      session = 0
      DispatchQueue.main.async { reply(nil) }
    }
  }
}
