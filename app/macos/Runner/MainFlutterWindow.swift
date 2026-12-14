import Cocoa
import FlutterMacOS

class MainFlutterWindow: NSWindow, NSDraggingDestination {
  private var fileDropChannel: FlutterMethodChannel?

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
