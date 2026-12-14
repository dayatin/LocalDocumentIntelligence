import Cocoa
import FlutterMacOS

class MainFlutterWindow: NSWindow, NSDraggingDestination {
  private var fileDropChannel: FlutterMethodChannel?
  private var fileOpenChannel: FlutterMethodChannel?

  override func awakeFromNib() {
    let flutterViewController = FlutterViewController()
    let windowFrame = self.frame
    self.title = "DocIntel"
    self.contentViewController = flutterViewController
    self.setFrame(windowFrame, display: true)

    RegisterGeneratedPlugins(registry: flutterViewController)

    fileDropChannel = FlutterMethodChannel(
      name: "dev.docintel/file_drop",
      binaryMessenger: flutterViewController.engine.binaryMessenger
    )
    fileOpenChannel = FlutterMethodChannel(
      name: "dev.docintel/file_open",
      binaryMessenger: flutterViewController.engine.binaryMessenger
    )
    fileOpenChannel?.setMethodCallHandler { call, result in
      if call.method == "consumePendingFiles" {
        let pending = (NSApp.delegate as? AppDelegate)?.takePendingOpenPaths() ?? []
        result(pending)
      } else {
        result(FlutterMethodNotImplemented)
      }
    }
    if let appDelegate = NSApp.delegate as? AppDelegate {
      appDelegate.fileOpenChannel = fileOpenChannel
    }
    self.registerForDraggedTypes([.fileURL])

    super.awakeFromNib()
  }

  func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
    let canRead = sender.draggingPasteboard.canReadObject(
      forClasses: [NSURL.self],
      options: [.urlReadingFileURLsOnly: true]
    )
    return canRead ? .copy : []
  }

  func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
    guard
      let urls = sender.draggingPasteboard.readObjects(
        forClasses: [NSURL.self],
        options: [.urlReadingFileURLsOnly: true]
      ) as? [URL]
    else {
      return false
    }
    let paths = urls.filter { $0.isFileURL }.map { $0.path }
    guard !paths.isEmpty else {
      return false
    }
    fileDropChannel?.invokeMethod("dropFiles", arguments: paths)
    return true
  }
}
