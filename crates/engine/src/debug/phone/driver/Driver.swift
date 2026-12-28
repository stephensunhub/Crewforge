// 代劳程序：作为界面测试装进模拟器，一直运行，按 Crewforge 的要求读界面、点击、输入、截图。
// 只用苹果公开的 XCUITest。每个连接一问一答：收一行 JSON，回一段 JSON。
import Network
import XCTest

final class Driver: XCTestCase {
  private var app: XCUIApplication?
  private let springboard = XCUIApplication(bundleIdentifier: "com.apple.springboard")
  private let token = ProcessInfo.processInfo.environment["TOKEN"] ?? ""
  /// 这次操作里 XCTest 报的问题
  private var problem: String?

  func testServe() throws {
    continueAfterFailure = true
    let port = NWEndpoint.Port(ProcessInfo.processInfo.environment["PORT"] ?? "")!
    let parameters = NWParameters.tcp
    parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: port)
    let listener = try NWListener(using: parameters)
    let queue = DispatchQueue(label: "driver")
    listener.newConnectionHandler = { connection in
      connection.start(queue: queue)
      self.read(connection, Data())
    }
    listener.start(queue: queue)
    while true { RunLoop.main.run(until: Date().addingTimeInterval(1)) }
  }

  // 失败只作为这次操作的结果交回去，不当成测试失败，不然会越攒越多
  override func record(_ issue: XCTIssue) { problem = issue.compactDescription }

  private func read(_ connection: NWConnection, _ before: Data) {
    connection.receive(minimumIncompleteLength: 1, maximumLength: 1 << 20) { data, _, done, error in
      let all = before + (data ?? Data())
      guard let end = all.firstIndex(of: 10) else {
        if done || error != nil { connection.cancel() } else { self.read(connection, all) }
        return
      }
      let reply = { (result: [String: Any]) in
        let bytes = (try? JSONSerialization.data(withJSONObject: result)) ?? Data("{\"error\":\"回应写不出来\"}".utf8)
        connection.send(content: bytes, contentContext: .finalMessage, isComplete: true, completion: .contentProcessed { _ in connection.cancel() })
      }
      guard let ask = try? JSONSerialization.jsonObject(with: all[..<end]) as? [String: Any], ask["token"] as? String == self.token else {
        return reply(["error": "口令不对"])
      }
      // 截图不用等正在做的操作
      if ask["do"] as? String == "shot" { return DispatchQueue.global().async { reply(self.shot(ask)) } }
      DispatchQueue.main.async {
        self.problem = nil
        var result = self.perform(ask)
        if let problem = self.problem, result["error"] == nil { result["error"] = problem }
        reply(result)
      }
    }
  }

  /// 正在前面的：应用在后台，或系统弹了框（比如要权限）时，是系统桌面。
  private func front() -> XCUIApplication {
    guard let app, app.state == .runningForeground, !springboard.alerts.firstMatch.exists else { return springboard }
    return app
  }

  private func point(_ ask: [String: Any], _ x: String = "x", _ y: String = "y", on base: XCUIApplication) -> XCUICoordinate {
    base.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: ask[x] as? Double ?? 0, dy: ask[y] as? Double ?? 0))
  }

  private func perform(_ ask: [String: Any]) -> [String: Any] {
    switch ask["do"] as? String ?? "" {
    case "ping": return [:]
    case "launch":
      let next = XCUIApplication(bundleIdentifier: ask["id"] as? String ?? "")
      next.launch()
      app = next
    case "tree": return tree()
    case "tap": point(ask, on: front()).tap()
    case "press": point(ask, on: front()).press(forDuration: ask["seconds"] as? Double ?? 1)
    case "swipe":
      let base = front()
      point(ask, on: base).press(forDuration: 0.03, thenDragTo: point(ask, "x2", "y2", on: base), withVelocity: .fast, thenHoldForDuration: 0)
    case "type":
      let base = front()
      let clear = ask["clear"] as? Int ?? 0
      let text = String(repeating: XCUIKeyboardKey.delete.rawValue, count: clear) + (ask["text"] as? String ?? "")
      if !text.isEmpty { base.typeText(text) }
    case "home": XCUIDevice.shared.press(.home)
    default: return ["error": "没有这个动作"]
    }
    return [:]
  }

  private func shot(_ ask: [String: Any]) -> [String: Any] {
    let picture = XCUIScreen.main.screenshot().image
    let scale = ask["scale"] as? Double ?? 1.5
    let format = UIGraphicsImageRendererFormat()
    format.scale = scale
    format.opaque = true
    let data = UIGraphicsImageRenderer(size: picture.size, format: format).jpegData(withCompressionQuality: 0.75) { _ in picture.draw(in: CGRect(origin: .zero, size: picture.size)) }
    return ["data": data.base64EncodedString(), "width": picture.size.width, "height": picture.size.height]
  }

  private func tree() -> [String: Any] {
    let base = front()
    let root: XCUIElementSnapshot
    do { root = try base.snapshot() } catch { return ["error": "读不到界面：\(error.localizedDescription)"] }
    var rows: [[String: Any]] = []
    /// 键盘和候选词一起占到的最高处
    var cover: CGFloat?
    func hasKeyboard(_ element: XCUIElementSnapshot) -> Bool { element.elementType == .keyboard || element.children.contains(where: hasKeyboard) }
    func top(_ element: XCUIElementSnapshot) -> CGFloat {
      let own = element.label.isEmpty && element.elementType != .keyboard || element.frame.isEmpty ? .infinity : element.frame.minY
      return element.children.map(top).min().map { min($0, own) } ?? own
    }
    func walk(_ element: XCUIElementSnapshot, _ above: String) {
      if element.elementType == .keyboard { cover = min(cover ?? .infinity, element.frame.minY); return }
      let hint = element.placeholderValue ?? ""
      let label = element.label.isEmpty ? hint : element.label
      let value = element.value.map { "\($0)" } ?? ""
      let box = element.frame
      let input = [.textField, .secureTextField, .searchField, .textView].contains(element.elementType)
      // 里面的文字和外面的名字一样时只留外面那个
      if element.elementType != .application, element.elementType != .toolbar, input || !label.isEmpty && label != above {
        rows.append([
          "type": element.elementType.rawValue, "label": label, "value": value == hint ? "" : value,
          "x": box.midX, "y": box.midY, "w": box.width, "h": box.height, "enabled": element.isEnabled, "selected": element.isSelected, "focused": element.hasFocus,
        ])
      }
      element.children.forEach { walk($0, label.isEmpty ? above : label) }
    }
    // 键盘在自己单独的窗口里，里面的候选词、按键都不算应用的内容
    let windows = root.children
    if windows.count > 1, let last = windows.last(where: hasKeyboard) {
      cover = top(last)
      windows.filter { !hasKeyboard($0) }.forEach { walk($0, "") }
    } else {
      walk(root, "")
    }
    let screen = root.frame
    var result: [String: Any] = ["rows": rows, "width": screen.width, "height": screen.height, "system": base === springboard, "title": root.label]
    if let cover, cover.isFinite { result["keyboard"] = cover }
    return result
  }
}
