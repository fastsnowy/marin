// pidkey <pid> <key code> [count]: posts key presses to one process only.
import CoreGraphics
import Foundation

let a = CommandLine.arguments
let pid = pid_t(a[1])!
let code = CGKeyCode(a[2])!
let n = a.count > 3 ? Int(a[3])! : 1
for _ in 0..<n {
  for down in [true, false] {
    CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down)?.postToPid(pid)
    usleep(15_000)
  }
  usleep(25_000)
}
