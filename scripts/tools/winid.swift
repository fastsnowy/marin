import CoreGraphics
let owner = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "marin"
let list = CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as! [[String: Any]]
for w in list where (w[kCGWindowOwnerName as String] as? String) == owner {
  let b = w[kCGWindowBounds as String] as? [String: Any] ?? [:]
  print(w[kCGWindowNumber as String]!, w[kCGWindowLayer as String]!, b["Width"] ?? 0, b["Height"] ?? 0, w[kCGWindowIsOnscreen as String] ?? false)
}
