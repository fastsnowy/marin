// glide <window id> <x> <y> <ms> [click | drag x2 y2 ms2 | scroll dy steps]: eases the pointer to a point of the window (points, from its top left).
import CoreGraphics
import Foundation

let a = CommandLine.arguments
let id = CGWindowID(a[1])!
let info =
  (CGWindowListCopyWindowInfo([.optionIncludingWindow], id) as! [[String: Any]])[0][kCGWindowBounds as String]
  as! [String: Double]
let at = { (x: String, y: String) in CGPoint(x: info["X"]! + Double(x)!, y: info["Y"]! + Double(y)!) }
func post(_ t: CGEventType, _ p: CGPoint) {
  CGEvent(mouseEventSource: nil, mouseType: t, mouseCursorPosition: p, mouseButton: .left)?.post(tap: .cghidEventTap)
}
func glide(_ to: CGPoint, _ ms: Double, _ t: CGEventType) {
  let from = CGEvent(source: nil)!.location
  let n = max(1, Int(ms / 8))
  for i in 1...n {
    let u = Double(i) / Double(n)
    let e = u * u * (3 - 2 * u)
    post(t, CGPoint(x: from.x + (to.x - from.x) * e, y: from.y + (to.y - from.y) * e))
    usleep(8000)
  }
}
let p = at(a[2], a[3])
glide(p, Double(a[4])!, .mouseMoved)
if a.count > 5, a[5] == "scroll" {  // eased over the steps, 16 ms apart
  let n = Int(a[7])!
  let dy = Double(a[6])!
  var sent = 0.0
  for i in 1...n {
    let u = Double(i) / Double(n)
    let to = (dy * u * u * (3 - 2 * u)).rounded()
    CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1, wheel1: Int32(to - sent), wheel2: 0, wheel3: 0)?
      .post(tap: .cghidEventTap)
    sent = to
    usleep(16_000)
  }
} else if a.count > 5 {
  usleep(120_000)
  post(.leftMouseDown, p)
  usleep(70_000)
  if a[5] == "drag" {
    let q = at(a[6], a[7])
    glide(q, Double(a[8])!, .leftMouseDragged)
    usleep(150_000)
    post(.leftMouseUp, q)
  } else {
    post(.leftMouseUp, p)
  }
}
