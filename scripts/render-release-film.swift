// Render a release film page frame by frame with WebKit, offscreen.
// Used by scripts/render-release-film. No window is shown and no app is driven:
// the web view lives in a borderless window placed off every screen.
//
//   render-release-film-bin PAGE.html FOLDER FPS OUT_DIR
//
// PAGE.html is written by scripts/release-film.py. It has no clock of its own:
// window.filmDuration is its length and window.seek(t) draws the frame at t.
// Each frame is drawn, then snapshotted at 1920x1080 pixels (the page is laid
// out at 1600x900 CSS pixels) and written as OUT_DIR/00001.png and on. Light
// theme always, so the film does not depend on the machine's appearance.
import AppKit
import WebKit

let args = CommandLine.arguments
guard args.count == 5, let parsedFps = Double(args[3]), parsedFps > 0 else {
    FileHandle.standardError.write("usage: render-release-film-bin PAGE.html FOLDER FPS OUT_DIR\n".data(using: .utf8)!)
    exit(2)
}
let fps: Double = parsedFps
let page = URL(fileURLWithPath: args[1])
let root = URL(fileURLWithPath: args[2], isDirectory: true)
let out = URL(fileURLWithPath: args[4], isDirectory: true)
let width = 1600.0, height = 900.0, pixels = 1920.0

func fail(_ message: String, _ code: Int32 = 1) -> Never {
    FileHandle.standardError.write("FAIL \(message)\n".data(using: .utf8)!)
    exit(code)
}

final class Renderer: NSObject, WKNavigationDelegate {
    let view: WKWebView
    let window: NSWindow
    var frames = 0
    var index = 0

    override init() {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        view = WKWebView(frame: NSRect(x: 0, y: 0, width: width, height: height), configuration: config)
        window = NSWindow(contentRect: NSRect(x: -20000, y: -20000, width: width, height: height),
                          styleMask: [.borderless], backing: .buffered, defer: false)
        super.init()
        window.contentView = view
        view.navigationDelegate = self
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        view.evaluateJavaScript("document.fonts.ready.then(() => window.filmDuration)") { _, _ in
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.8) { self.start() }
        }
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        fail("the page did not load: \(error)")
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        fail("the page did not load: \(error)")
    }

    func start() {
        view.evaluateJavaScript("window.filmDuration") { result, _ in
            guard let duration = (result as? NSNumber)?.doubleValue, duration > 0 else {
                fail("the page has no window.filmDuration")
            }
            self.frames = Int((duration * fps).rounded(.up))
            self.writeCues(duration)
            print("..   \(self.frames) frames, \(String(format: "%.1f", duration)) s at \(Int(fps)) fps")
            self.next()
        }
    }

    // OUT_DIR/cues.json: the film's length, the poster's time, and window.filmCues for the sound track.
    func writeCues(_ duration: Double) {
        view.evaluateJavaScript("JSON.stringify({duration: window.filmDuration, poster: window.filmPoster, cues: window.filmCues || []})") { result, error in
            guard let text = result as? String, let data = text.data(using: .utf8) else {
                fail("the page has no window.filmCues: \(String(describing: error))")
            }
            do { try data.write(to: out.appendingPathComponent("cues.json")) } catch { fail("cannot write cues.json: \(error)") }
        }
    }

    func next() {
        if index >= frames {
            print("ok   wrote \(frames) frames to \(out.path)")
            exit(0)
        }
        let t = Double(index) / fps
        view.evaluateJavaScript("window.seek(\(t))") { _, error in
            if let error = error { fail("seek(\(t)) failed: \(error)") }
            let config = WKSnapshotConfiguration()
            config.rect = NSRect(x: 0, y: 0, width: width, height: height)
            config.snapshotWidth = NSNumber(value: pixels)
            self.view.takeSnapshot(with: config) { image, error in
                guard let image = image, let tiff = image.tiffRepresentation,
                      let rep = NSBitmapImageRep(data: tiff),
                      let png = rep.representation(using: .png, properties: [:]) else {
                    fail("the snapshot of frame \(self.index) failed: \(String(describing: error))")
                }
                self.index += 1
                let name = String(format: "%05d.png", self.index)
                do { try png.write(to: out.appendingPathComponent(name)) } catch { fail("cannot write \(name): \(error)") }
                self.next()
            }
        }
    }
}

let app = NSApplication.shared
app.setActivationPolicy(.prohibited)
app.appearance = NSAppearance(named: .aqua)
try? FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
let renderer = Renderer()
renderer.view.loadFileURL(page, allowingReadAccessTo: root)
DispatchQueue.main.asyncAfter(deadline: .now() + 1800) { fail("timed out after 30 minutes", 2) }
app.run()
