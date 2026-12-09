// Scrolls inside a window's content area by a burst of pixel wheel events, as a trackpad
// gesture sends them: <count> events of (<dy>, <dx>) pixels, one every <interval_ms>.
// Usage: wheel <owner> <content_height> <x> <y> <dy> <dx> <count> <interval_ms>
// Coordinates are points from the content's top-left; negative dy scrolls down.
import CoreGraphics
import Foundation

let a = CommandLine.arguments
guard a.count == 9, let contentH = Double(a[2]), let x = Double(a[3]), let y = Double(a[4]), let dy = Int32(a[5]), let dx = Int32(a[6]),
  let count = Int(a[7]), let interval = UInt32(a[8])
else {
  FileHandle.standardError.write("usage: wheel <owner> <content_height> <x> <y> <dy> <dx> <count> <interval_ms>\n".data(using: .utf8)!)
  exit(2)
}
let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as! [[String: Any]]
guard let w = list.first(where: { ($0[kCGWindowOwnerName as String] as? String) == a[1] && ($0[kCGWindowLayer as String] as? Int) == 0 }),
  let b = w[kCGWindowBounds as String] as? [String: Double], let wx = b["X"], let wy = b["Y"], let wh = b["Height"]
else {
  FileHandle.standardError.write("no on-screen window of \(a[1])\n".data(using: .utf8)!)
  exit(1)
}
let source = CGEventSource(stateID: .hidSystemState)
let point = CGPoint(x: wx + x, y: wy + (wh - contentH) + y)
CGEvent(mouseEventSource: source, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: .left)?.post(tap: .cghidEventTap)
usleep(100_000)
for _ in 0..<count {
  CGEvent(scrollWheelEvent2Source: source, units: .pixel, wheelCount: 2, wheel1: dy, wheel2: dx, wheel3: 0)?.post(tap: .cghidEventTap)
  usleep(interval * 1000)
}
