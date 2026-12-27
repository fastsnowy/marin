// rec <window id> <out.mov>: records one window at 60 fps with the pointer until SIGINT. Prints "recording <unix time>" once frames flow.
import AVFoundation
import AppKit
import ScreenCaptureKit

setbuf(stdout, nil)
_ = NSApplication.shared  // connects to the window server
final class D: NSObject, SCRecordingOutputDelegate, SCStreamDelegate {
  var done: CheckedContinuation<Void, Never>?
  func recordingOutputDidStartRecording(_ r: SCRecordingOutput) { print("recording \(Date().timeIntervalSince1970)") }
  func recordingOutputDidFinishRecording(_ r: SCRecordingOutput) {
    done?.resume()
    done = nil
  }
  func recordingOutput(_ r: SCRecordingOutput, didFailWithError e: Error) {
    print("failed \(e)")
    exit(1)
  }
  func stream(_ s: SCStream, didStopWithError e: Error) { print("stopped \(e)") }
}
let id = CGWindowID(CommandLine.arguments[1])!
let out = URL(fileURLWithPath: CommandLine.arguments[2])
try? FileManager.default.removeItem(at: out)
signal(SIGINT, SIG_IGN)
let sig = DispatchSource.makeSignalSource(signal: SIGINT, queue: .global())
let stops = AsyncStream<Void> { c in
  sig.setEventHandler { c.yield() }
  sig.resume()
}
let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
guard let w = content.windows.first(where: { $0.windowID == id }) else {
  print("no window \(id)")
  exit(1)
}
let c = SCStreamConfiguration()
c.width = Int(w.frame.width) * 2
c.height = Int(w.frame.height) * 2
c.minimumFrameInterval = CMTime(value: 1, timescale: 60)
c.showsCursor = true
c.ignoreShadowsSingleWindow = true
c.queueDepth = 8
let rc = SCRecordingOutputConfiguration()
rc.outputURL = out
rc.videoCodecType = .hevc
rc.outputFileType = .mov
let d = D()
let s = SCStream(filter: SCContentFilter(desktopIndependentWindow: w), configuration: c, delegate: d)
try s.addRecordingOutput(SCRecordingOutput(configuration: rc, delegate: d))
try await s.startCapture()
for await _ in stops { break }
await withCheckedContinuation { k in
  d.done = k
  Task { try? await s.stopCapture() }
}
print("done")
