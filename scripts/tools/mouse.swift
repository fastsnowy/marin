// Clicks or scrolls inside a window's content area, in points from its top-left corner.
// Usage: mouse <owner> <content_height> click <x> <y>
//        mouse <owner> <content_height> scroll <x> <y> <dy> [dx]   (pixels; negative dy scrolls down)
// The title bar height is the window height minus the content height the app reports, so the
// coordinates match the app's own layout.
import CoreGraphics
import Foundation

let args = CommandLine.arguments
guard args.count >= 6, let contentH = Double(args[2]), let x = Double(args[4]), let y = Double(args[5]) else {
  FileHandle.standardError.write("usage: mouse <owner> <content_height> click|scroll <x> <y> [dy] [dx]\n".data(using: .utf8)!)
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
let source = CGEventSource(stateID: .hidSystemState)
CGEvent(mouseEventSource: source, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: .left)?.post(tap: .cghidEventTap)
usleep(100_000)
switch args[3] {
case "click":
  CGEvent(mouseEventSource: source, mouseType: .leftMouseDown, mouseCursorPosition: point, mouseButton: .left)?.post(tap: .cghidEventTap)
  usleep(50_000)
  CGEvent(mouseEventSource: source, mouseType: .leftMouseUp, mouseCursorPosition: point, mouseButton: .left)?.post(tap: .cghidEventTap)
case "scroll":
  let dy = Int32(args.count > 6 ? Double(args[6]) ?? 0 : 0)
  let dx = Int32(args.count > 7 ? Double(args[7]) ?? 0 : 0)
  CGEvent(scrollWheelEvent2Source: source, units: .pixel, wheelCount: 2, wheel1: dy, wheel2: dx, wheel3: 0)?.post(tap: .cghidEventTap)
default:
  FileHandle.standardError.write("unknown action \(args[3])\n".data(using: .utf8)!)
  exit(2)
}
