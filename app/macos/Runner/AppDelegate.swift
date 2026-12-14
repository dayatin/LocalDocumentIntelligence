import Cocoa
import FlutterMacOS

@main
class AppDelegate: FlutterAppDelegate {
  private var pendingOpenPaths: [String] = []
  private var hasConsumedPending = false
  var fileOpenChannel: FlutterMethodChannel?

  override func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
    return true
  }

  override func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool {
    return true
  }

  override func application(_ application: NSApplication, open urls: [URL]) {
    let paths = urls.filter { $0.isFileURL }.map { $0.path }
    enqueueOrDispatch(paths: paths)
  }

  override func application(_ sender: NSApplication, openFile filename: String) -> Bool {
    enqueueOrDispatch(paths: [filename])
    return true
  }

  func takePendingOpenPaths() -> [String] {
    hasConsumedPending = true
    let paths = pendingOpenPaths
    pendingOpenPaths.removeAll()
    return paths
  }

  private func enqueueOrDispatch(paths: [String]) {
    guard !paths.isEmpty else {
      return
    }
    if hasConsumedPending, let channel = fileOpenChannel {
      channel.invokeMethod("openFiles", arguments: paths)
    } else {
      pendingOpenPaths.append(contentsOf: paths)
    }
  }
}
