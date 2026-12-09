// Selects a keyboard input source by id and prints the one that was selected before.
// Usage: ime <input source id>   (e.g. com.apple.inputmethod.Kotoeri.RomajiTyping.Japanese)
//        ime                     (prints the current one)
import Carbon
import Foundation

let current = TISCopyCurrentKeyboardInputSource().takeRetainedValue()
let currentId = Unmanaged<CFString>.fromOpaque(TISGetInputSourceProperty(current, kTISPropertyInputSourceID)).takeUnretainedValue() as String
print(currentId)
guard CommandLine.arguments.count == 2 else { exit(0) }
let filter = [kTISPropertyInputSourceID as String: CommandLine.arguments[1]] as CFDictionary
guard let list = TISCreateInputSourceList(filter, false)?.takeRetainedValue() as? [TISInputSource], let source = list.first else {
  FileHandle.standardError.write("no input source \(CommandLine.arguments[1])\n".data(using: .utf8)!)
  exit(1)
}
exit(TISSelectInputSource(source) == noErr ? 0 : 1)
