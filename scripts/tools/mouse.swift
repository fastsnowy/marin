// Clicks or scrolls inside a window's content area, in points from its top-left corner.
// Usage: mouse <owner> <content_height> click <x> <y>
//        mouse <owner> <content_height> move <x> <y>
//        mouse <owner> <content_height> drag <x> <y> <x2> <y2> [hold_ms]   (holds before releasing)
//        mouse <owner> <content_height> scroll <x> <y> <dy> [dx]   (pixels; negative dy scrolls down)
//        mouse type <text>   (to the focused window)
// The title bar height is the window height minus the content height the app reports, so the
// coordinates match the app's own layout.
import CoreGraphics
import Foundation

let args = CommandLine.arguments
let source = CGEventSource(stateID: .hidSystemState)
if args.count == 3 && args[1] == "type" {
  // Types text as Unicode key events, the way a committed IME string arrives.
  let text = Array(args[2].utf16)
  for down in [true, false] {
    let e = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: down)
    e?.keyboardSetUnicodeString(stringLength: text.count, unicodeString: text)
    e?.post(tap: .cghidEventTap)
    usleep(20_000)
  }
  exit(0)
}
guard args.count >= 6, let contentH = Double(args[2]), let x = Double(args[4]), let y = Double(args[5]) else {
  FileHandle.standardError.write("usage: mouse <owner> <content_height> click|scroll <x> <y> [dy] [dx] | mouse type <text>\n".data(using: .utf8)!)
  exit(2)
}
let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as! [[String: Any]]
guard let w = list.first(where: { ($0[kCGWindowOwnerName as String] as? String) == args[1] && ($0[kCGWindowLayer as String] as? Int) == 0 }),
  let b = w[kCGWindowBounds as String] as? [String: Double], let wx = b["X"], let wy = b["Y"], let wh = b["Height"]
else {
  FileHandle.standardError.write("no on-screen window of \(args[1])\n".data(using: .utf8)!)
  exit(1)
}
let point = CGPoint(x: wx + x, y: wy + (wh - contentH) + y)
CGEvent(mouseEventSource: source, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: .left)?.post(tap: .cghidEventTap)
usleep(100_000)
switch args[3] {
case "click":
  CGEvent(mouseEventSource: source, mouseType: .leftMouseDown, mouseCursorPosition: point, mouseButton: .left)?.post(tap: .cghidEventTap)
  usleep(50_000)
  CGEvent(mouseEventSource: source, mouseType: .leftMouseUp, mouseCursorPosition: point, mouseButton: .left)?.post(tap: .cghidEventTap)
case "move":
  break
case "drag":
  guard args.count >= 8, let x2 = Double(args[6]), let y2 = Double(args[7]) else { exit(2) }
  CGEvent(mouseEventSource: source, mouseType: .leftMouseDown, mouseCursorPosition: point, mouseButton: .left)?.post(tap: .cghidEventTap)
  for i in 1...20 {
    let t = Double(i) / 20
    let p = CGPoint(x: point.x + (wx + x2 - point.x) * t, y: point.y + (wy + (wh - contentH) + y2 - point.y) * t)
    CGEvent(mouseEventSource: source, mouseType: .leftMouseDragged, mouseCursorPosition: p, mouseButton: .left)?.post(tap: .cghidEventTap)
    usleep(16_000)
  }
  let end = CGPoint(x: wx + x2, y: wy + (wh - contentH) + y2)
  if args.count >= 9, let hold = Double(args[8]) { usleep(UInt32(hold * 1000)) }
  CGEvent(mouseEventSource: source, mouseType: .leftMouseUp, mouseCursorPosition: end, mouseButton: .left)?.post(tap: .cghidEventTap)
case "scroll":
  let dy = Int32(args.count > 6 ? Double(args[6]) ?? 0 : 0)
  let dx = Int32(args.count > 7 ? Double(args[7]) ?? 0 : 0)
  CGEvent(scrollWheelEvent2Source: source, units: .pixel, wheelCount: 2, wheel1: dy, wheel2: dx, wheel3: 0)?.post(tap: .cghidEventTap)
default:
  FileHandle.standardError.write("unknown action \(args[3])\n".data(using: .utf8)!)
  exit(2)
}
