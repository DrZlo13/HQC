import AppKit
import UniformTypeIdentifiers
import WebKit

// Wraps one persistent WKWebView bound to a single server. Every server's tab is made and
// loaded at launch and kept alive, on screen or not: switching tabs keeps the page state and
// login, and each page reports its server's notifications.
final class WebTab: NSObject, WKNavigationDelegate, WKUIDelegate, WKScriptMessageHandler,
                    WKScriptMessageHandlerWithReply {

    let server: Server
    let webView: WKWebView

    // Holds the page scripts (notifications, the window's bar) and their message handlers.
    private let contentController = WKUserContentController()

    // What the window's bar shows for this page: its colour, the project bar's (nil until the
    // page reports one), and the breadcrumbs of the open session or project.
    private(set) var barColor: NSColor?
    private(set) var barCrumbs: [String] = []

    // The sessions of this server with something unread (the page's count for the Dock badge),
    // and the call fired (on the main thread) when it changes.
    private(set) var unreadSessions = 0
    var onBadgeChanged: (() -> Void)?

    // Fired (on the main thread) when the bar's colour, its breadcrumbs or whether the page can
    // go back or forward changes.
    var onChromeChanged: (() -> Void)?

    // KVO tokens for `webView.canGoBack` and `canGoForward`.
    private var historyObservations: [NSKeyValueObservation] = []

    // Guards against reloading the server URL on every tab switch.
    private var hasLoaded = false

    // An action (a menu item's, the global shortcut's) asked for while the page was still
    // loading; its script then runs once the load finishes.
    private var pendingAction: MenuAction?

    // A page address, as the parts of its `#/` route, that a notification click (a session)
    // asked for while the page was still loading; it is opened once the load finishes, in the
    // new document.
    private var pendingRoute: [String]?

    // Fired (on the main thread) whenever the document title changes.
    var onTitleChanged: (() -> Void)?

    // KVO token for `webView.title`.
    private var titleObservation: NSKeyValueObservation?

    // The current document title, or nil when the page has no (non-empty) title.
    var pageTitle: String? {
        let t = webView.title
        return (t?.isEmpty == false) ? t : nil
    }

    init(server: Server) {
        self.server = server

        let configuration = WKWebViewConfiguration()
        // Use the default persistent data store so cookies/logins survive restarts.
        configuration.websiteDataStore = .default()
        // A page off screen keeps running (the default suspends it): its socket brings the
        // notifications.
        configuration.preferences.inactiveSchedulingPolicy = .none
        // The notification script, before the page's own scripts open their socket, and the
        // script reporting the bar's colour.
        for source in [NotificationScript.source, ChromeScript.source] {
            contentController.addUserScript(WKUserScript(source: source,
                                                         injectionTime: .atDocumentStart,
                                                         forMainFrameOnly: true,
                                                         in: .page))
        }
        configuration.userContentController = contentController

        self.webView = WKWebView(frame: .zero, configuration: configuration)

        super.init()

        // Through a weak proxy: the controller retains its handlers, and this tab owns the
        // controller.
        for name in [NotificationScript.handlerName, ChromeScript.handlerName] {
            contentController.add(WeakMessageHandler(self), contentWorld: .page, name: name)
        }
        // With a reply, so the page can say why a click opened nothing.
        contentController.addScriptMessageHandler(WeakReplyMessageHandler(self), contentWorld: .page,
                                                  name: Self.openHandlerName)
        contentController.addScriptMessageHandler(WeakReplyMessageHandler(self), contentWorld: .page,
                                                  name: Self.sshKeysHandlerName)

        webView.autoresizingMask = [.width, .height]
        webView.allowsBackForwardNavigationGestures = true
        webView.navigationDelegate = self
        webView.uiDelegate = self

        // KVO on `title` fires on the main thread.
        titleObservation = webView.observe(\.title, options: [.new]) { [weak self] _, _ in
            self?.onTitleChanged?()
        }
        historyObservations = [
            webView.observe(\.canGoBack, options: [.new]) { [weak self] _, _ in self?.onChromeChanged?() },
            webView.observe(\.canGoForward, options: [.new]) { [weak self] _, _ in self?.onChromeChanged?() },
        ]
    }

    // MARK: - Loading / navigation

    func loadIfNeeded() {
        guard !hasLoaded else { return }
        hasLoaded = true
        webView.load(URLRequest(url: server.url))
    }

    func reload() {
        // A failed first load (no network at launch) leaves the web view without a URL, and
        // reload() then does nothing: load the server address again instead.
        if hasLoaded, webView.url != nil {
            webView.reload()
        } else {
            hasLoaded = true
            webView.load(URLRequest(url: server.url))
        }
    }

    func goBack() {
        if webView.canGoBack { webView.goBack() }
    }

    func goForward() {
        if webView.canGoForward { webView.goForward() }
    }

    // Applies the page zoom factor to this tab's web content.
    func setPageZoom(_ factor: CGFloat) {
        webView.pageZoom = factor
    }

    // Runs an action's script in the page; while the page is still loading, once
    // after the load finishes.
    func perform(_ action: MenuAction) {
        if webView.isLoading {
            pendingAction = action
        } else {
            run(action)
        }
    }

    private func run(_ action: MenuAction) {
        guard let script = action.script else { return }
        webView.callAsyncJavaScript(script, arguments: [:], in: nil, in: .page,
                                    completionHandler: nil)
    }

    // Opens a session in the page, as a click on its row does; while the page is still
    // loading, once after the load finishes.
    func openSession(_ id: String) {
        open(route: ["s", id])
    }

    private func open(route: [String]) {
        if webView.isLoading {
            pendingRoute = route
        } else {
            setHash(route)
        }
    }

    // Sets the page's address to `#/` and the route's parts, each encoded, joined by `/`.
    private func setHash(_ route: [String]) {
        webView.callAsyncJavaScript("location.hash = '#/' + route.map((part) => encodeURIComponent(part)).join('/');",
                                    arguments: ["route": route], in: nil, in: .page, completionHandler: nil)
    }

    // Answers a permission request with one of its options, by the client's own call
    // (client/src/api.ts approve()); `done` gets whether the hub took it.
    func answer(session: String, request: String, option: String, done: @escaping (Bool) -> Void) {
        // The call carries the page's sign-in: only on the server's own page.
        guard let url = webView.url,
              server.isOwnOrigin(scheme: url.scheme, host: url.host, port: url.port) else { return done(false) }
        let script = """
            const res = await fetch('/api/sessions/' + encodeURIComponent(session) + '/requests/' + encodeURIComponent(request), {
              method: 'POST',
              credentials: 'include',
              headers: { 'content-type': 'application/json' },
              body: JSON.stringify({ option_id: option }),
            });
            return res.ok;
            """
        webView.callAsyncJavaScript(script, arguments: ["session": session, "request": request, "option": option],
                                    in: nil, in: .page) { result in
            if case .success(let ok) = result, ok as? Bool == true {
                done(true)
            } else {
                done(false)
            }
        }
    }

    // Stop any in-flight load and detach delegates before this tab is discarded.
    func tearDown() {
        for name in [NotificationScript.handlerName, ChromeScript.handlerName] {
            contentController.removeScriptMessageHandler(forName: name, contentWorld: .page)
        }
        contentController.removeScriptMessageHandler(forName: Self.openHandlerName, contentWorld: .page)
        contentController.removeScriptMessageHandler(forName: Self.sshKeysHandlerName, contentWorld: .page)
        onChromeChanged = nil
        historyObservations.forEach { $0.invalidate() }
        historyObservations = []
        onTitleChanged = nil
        titleObservation?.invalidate()
        titleObservation = nil
        webView.stopLoading()
        webView.navigationDelegate = nil
        webView.uiDelegate = nil
        webView.removeFromSuperview()
    }

    // MARK: - WKScriptMessageHandler

    // A path in an agent's message (client/src/ui/Markdown.tsx) opens with the default app of its
    // type, if it is a file opening only shows; anything else is shown in Finder. The reply tells
    // the page what happened.
    static let openHandlerName = "hqcOpen"

    // Text, archives and folders. An app may declare a format of its own inside one of these (a
    // media-key app its JavaScript strategies as source code, a VPN client its profile as plain
    // text, a plugin as gzip, Mail its mailboxes as folders) and import or install such a file
    // when it opens it, so a file of these opens with the app of the whole family, never with
    // the app of its own type.
    private static let families: [UTType] = [.plainText, .json, .commaSeparatedText, .html, .zip,
                                             .gzip, .bz2, .folder]
        + ["public.tar-archive", "org.7-zip.7-zip-archive", "com.rarlab.rar-archive",
           "org.tukaani.xz-archive"].compactMap { UTType($0) }

    // What opening only shows. The path comes from an agent's text, and many other files run
    // something when opened: a program or a script, a Terminal settings file its command, an
    // alias the app it points to, a location file its link, a package its installer, a profile
    // its installation, a Java Web Start file its program. These are named types, not wider
    // families: `public.text` and `public.archive` hold many of those (anything XML is text, a
    // `.pkg` or a disk image is an archive). Images, audio and video, PDF and 3D models open with
    // the app of their own type (a video in its player, STL in a slicer), as players declare
    // their own media types: an app put on this Mac and registered with Launch Services gets the
    // files of a type it declares inside these, which takes running a command first.
    private static let viewable: [UTType] = families
        + [.image, .audiovisualContent, .pdf, .threeDContent]

    // Inside those, a script is plain text and a `.jar` is a zip.
    private static let blocked: [UTType] = [.script, .executable]

    private static func opensSafely(_ type: UTType) -> Bool {
        viewable.contains { type.conforms(to: $0) } && !blocked.contains { type.conforms(to: $0) }
    }

    // The apps that install, mount, launch or run what they open live in CoreServices (Installer,
    // DiskImageMounter, ProfileHelper, JavaLauncher and others), as Terminal does elsewhere; a file
    // they would open is shown in Finder whatever its type. Finder (a folder) and Archive Utility
    // (an archive) are there too and only show or unpack.
    private static func runsWhatItOpens(_ app: URL) -> Bool {
        let path = app.standardizedFileURL.path
        if path.hasSuffix("/Utilities/Terminal.app") { return true }
        guard path.hasPrefix("/System/Library/CoreServices/") else { return false }
        return path != "/System/Library/CoreServices/Finder.app"
            && path != "/System/Library/CoreServices/Applications/Archive Utility.app"
    }

    // `.ts` and `.mts` name both a video (an MPEG-2 transport stream) and TypeScript, and macOS
    // takes them for video. A transport stream has its sync byte 0x47 at the start of every packet:
    // bytes 0 and 188 in the 188-byte packets of `.ts`, 4 and 196 in the 192-byte ones of
    // `.mts`/`.m2ts`. A file without both is code (one byte matches a text starting with `G`).
    private static func isCodeNamedAsVideo(_ url: URL, type: UTType) -> Bool {
        guard let stream = UTType("public.mpeg-2-transport-stream"), type.conforms(to: stream),
              let file = try? FileHandle(forReadingFrom: url) else { return false }
        defer { try? file.close() }
        let head = [UInt8]((try? file.read(upToCount: 197)) ?? Data())
        let ts = head.count > 188 && head[0] == 0x47 && head[188] == 0x47
        let m2ts = head.count > 196 && head[4] == 0x47 && head[196] == 0x47
        return !(ts || m2ts)
    }

    func userContentController(_ userContentController: WKUserContentController,
                               didReceive message: WKScriptMessage,
                               replyHandler: @escaping (Any?, String?) -> Void) {
        guard isServerPage(message.frameInfo) else {
            replyHandler(nil, "not the server's page")
            return
        }
        if message.name == Self.sshKeysHandlerName {
            replySshKeys(message.body, replyHandler)
            return
        }
        guard let path = message.body as? String, path.hasPrefix("/"),
              !path.unicodeScalars.contains(where: { CharacterSet.controlCharacters.contains($0) }) else {
            replyHandler(nil, "not an absolute path")
            return
        }
        DispatchQueue.main.async {
            let url = URL(fileURLWithPath: path).resolvingSymlinksInPath()
            guard FileManager.default.fileExists(atPath: url.path) else {
                replyHandler("missing", nil)
                return
            }
            let reveal = {
                NSWorkspace.shared.activateFileViewerSelecting([url])
                replyHandler("revealed", nil)
            }
            let type = (try? url.resourceValues(forKeys: [.contentTypeKey]))?.contentType
            guard let type, Self.opensSafely(type) else { return reveal() }
            // The app is the one of the type, not of the file: a file can name its own app (Open
            // With for this document in Finder, an extended attribute an archive restores). Code
            // named as video opens in the app for plain text: video players claim TypeScript too
            // (on one Mac it was LosslessCut).
            let family = Self.isCodeNamedAsVideo(url, type: type)
                ? .plainText : Self.families.first { type.conforms(to: $0) }
            guard let app = NSWorkspace.shared.urlForApplication(toOpen: family ?? type),
                  !Self.runsWhatItOpens(app) else { return reveal() }
            NSWorkspace.shared.open([url], withApplicationAt: app,
                                    configuration: NSWorkspace.OpenConfiguration()) { _, error in
                DispatchQueue.main.async { replyHandler(error == nil ? "opened" : "failed", nil) }
            }
        }
    }

    // The private keys in ~/.ssh, for the composer's "SSH key" tab (client/src/ui/secrets.tsx):
    // `{op: "list"}` answers `[{name, comment?}]`, `{op: "read", name}` the text of one key of
    // that list once the user clicks Give in the app's own alert, no text when they cancel. The
    // page only names the key: a script of the page cannot take one by itself. Nothing else of
    // the folder is reachable.
    static let sshKeysHandlerName = "hqcSshKeys"

    // A file of this size or less can be a key; a larger one is something else kept in ~/.ssh.
    private static let sshKeyMaxBytes = 16 * 1024

    private static var sshDirectory: URL {
        FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".ssh", isDirectory: true)
    }

    // The text of a regular file of at most `sshKeyMaxBytes` directly in ~/.ssh; nil for a link,
    // a larger file or one that is not UTF-8.
    private static func sshFileText(_ name: String) -> String? {
        let url = sshDirectory.appendingPathComponent(name)
        guard let attrs = try? FileManager.default.attributesOfItem(atPath: url.path),
              attrs[.type] as? FileAttributeType == .typeRegular,
              (attrs[.size] as? Int ?? .max) <= sshKeyMaxBytes,
              let data = try? Data(contentsOf: url) else { return nil }
        return String(data: data, encoding: .utf8)
    }

    // The keys of ~/.ssh by name: a file whose first line is a `-----BEGIN ... PRIVATE KEY-----`
    // header, with the comment of its `.pub` (the third field) when it has one.
    private static func sshKeys() -> [(name: String, text: String, comment: String?)] {
        let names = (try? FileManager.default.contentsOfDirectory(atPath: sshDirectory.path)) ?? []
        return names.sorted().compactMap { name in
            guard let text = sshFileText(name) else { return nil }
            let first = text.split(separator: "\n", maxSplits: 1, omittingEmptySubsequences: false).first
                .map { $0.trimmingCharacters(in: .whitespaces) } ?? ""
            guard first.hasPrefix("-----BEGIN"), first.contains("PRIVATE KEY") else { return nil }
            let fields = sshFileText(name + ".pub")?.split(whereSeparator: { $0 == " " || $0 == "\t" || $0 == "\n" })
            let comment = fields.flatMap { $0.count >= 3 ? String($0[2]) : nil }
            return (name, text, comment)
        }
    }

    private func replySshKeys(_ body: Any, _ replyHandler: @escaping (Any?, String?) -> Void) {
        guard let m = body as? [String: Any], let op = m["op"] as? String else {
            replyHandler(nil, "not a request")
            return
        }
        DispatchQueue.global(qos: .userInitiated).async {
            let keys = Self.sshKeys()
            switch op {
            case "list":
                let list = keys.map { k -> [String: String] in
                    var item = ["name": k.name]
                    if let c = k.comment { item["comment"] = c }
                    return item
                }
                DispatchQueue.main.async { replyHandler(list, nil) }
            case "read":
                guard let name = m["name"] as? String, let key = keys.first(where: { $0.name == name }) else {
                    DispatchQueue.main.async { replyHandler(nil, "not a key of ~/.ssh") }
                    return
                }
                DispatchQueue.main.async { [weak self] in
                    guard let self else { return replyHandler(nil, "the tab is closed") }
                    let alert = NSAlert()
                    alert.messageText = "Give the ssh key “\(name)” to \(self.server.url.host ?? self.server.name)?"
                    alert.informativeText = "The hub gets the private key for the session's agent."
                    // Give is no default button: the page can raise the alert just as the user
                    // presses Return in the composer, and that Return would give the key.
                    alert.addButton(withTitle: "Give").keyEquivalent = ""
                    alert.addButton(withTitle: "Cancel")
                    self.present(alert, in: self.webView) { response in
                        replyHandler(response == .alertFirstButtonReturn ? key.text : nil, nil)
                    }
                }
            default:
                DispatchQueue.main.async { replyHandler(nil, "unknown op") }
            }
        }
    }

    // What the page scripts report. To `hqcChrome`: the bar's colour, its breadcrumbs, or the
    // count for the Dock badge. To `hqcNotify`, handed to the Notifier with this tab's server: an
    // event to post, or `{open: [tag]}`, the tags of every open request, on each `requests` frame.
    func userContentController(_ userContentController: WKUserContentController,
                               didReceive message: WKScriptMessage) {
        // Only the server's own page: the handlers are there in every frame, and an agent's HTML
        // attachment is a frame of the feed (client/src/ui/attachments.tsx), which could draw a
        // card of its own whose Allow answers a real request.
        guard isServerPage(message.frameInfo) else { return }
        guard let m = message.body as? [String: Any] else { return }
        if message.name == ChromeScript.handlerName {
            if let css = m["background"] as? String, let color = Self.color(css: css) {
                barColor = color
            }
            if let crumbs = m["crumbs"] as? [String] {
                barCrumbs = crumbs
            }
            if let badge = m["badge"] as? Int {
                unreadSessions = badge
                onBadgeChanged?()
            }
            onChromeChanged?()
            return
        }
        if let open = m["open"] as? [String] {
            Notifier.shared.keepOpen(server: server, tags: Set(open))
            return
        }
        guard let session = m["session_id"] as? String,
              let tag = m["tag"] as? String else { return }
        Notifier.shared.notify(server: server, event: PageEvent(
            sessionID: session,
            tag: tag,
            type: m["type"] as? String ?? "",
            title: m["title"] as? String ?? "",
            subtitle: m["subtitle"] as? String ?? "",
            body: m["body"] as? String ?? "",
            tool: m["tool"] as? String,
            more: m["more"] as? Int ?? 0,
            color: (m["color"] as? String).flatMap(Self.color(hex:)),
            glyph: m["glyph"] as? String ?? "",
            viewing: m["viewing"] as? Bool ?? false,
            requestID: m["request_id"] as? String,
            allowOption: m["allow_option"] as? String,
            denyOption: m["deny_option"] as? String))
    }

    // True for the main frame of the server's own page, not for a frame inside it.
    // A security origin's port is 0 for the scheme's default.
    private func isServerPage(_ frame: WKFrameInfo) -> Bool {
        let origin = frame.securityOrigin
        return frame.isMainFrame
            && server.isOwnOrigin(scheme: origin.protocol, host: origin.host,
                                  port: origin.port == 0 ? nil : origin.port)
    }

    // A computed CSS colour, `rgb(r, g, b)` or `rgba(r, g, b, a)`; nil for anything else and
    // for a transparent one (a page without its styles yet).
    private static func color(css: String) -> NSColor? {
        guard let open = css.firstIndex(of: "("), let close = css.lastIndex(of: ")"), open < close else { return nil }
        let parts = css[css.index(after: open)..<close]
            .split(separator: ",")
            .compactMap { Double($0.trimmingCharacters(in: .whitespaces)) }
        guard parts.count == 3 || parts.count == 4 else { return nil }
        let alpha = parts.count == 4 ? parts[3] : 1
        guard alpha > 0 else { return nil }
        return NSColor(srgbRed: parts[0] / 255, green: parts[1] / 255, blue: parts[2] / 255, alpha: alpha)
    }

    // A `#RRGGBB` colour; nil for anything else.
    private static func color(hex: String) -> NSColor? {
        guard hex.count == 7, hex.hasPrefix("#"), let v = UInt32(hex.dropFirst(), radix: 16) else { return nil }
        return NSColor(srgbRed: CGFloat((v >> 16) & 0xFF) / 255, green: CGFloat((v >> 8) & 0xFF) / 255,
                       blue: CGFloat(v & 0xFF) / 255, alpha: 1)
    }

    // MARK: - WKUIDelegate

    func webView(_ webView: WKWebView,
                 createWebViewWith configuration: WKWebViewConfiguration,
                 for navigationAction: WKNavigationAction,
                 windowFeatures: WKWindowFeatures) -> WKWebView? {
        // target=_blank / window.open: the app never opens a second window. A real web
        // address goes to the default browser; an empty or about:blank one is ignored, so the
        // client's window.open('about:blank') gets null and retries with the real address.
        if let url = navigationAction.request.url,
           let scheme = url.scheme?.lowercased(),
           scheme == "http" || scheme == "https" {
            NSWorkspace.shared.open(url)
        }
        return nil
    }

    // WKWebView shows no file chooser for <input type="file"> unless this is
    // implemented. Bridge it to a native NSOpenPanel, honoring the page's
    // directory/multiple-selection hints.
    func webView(_ webView: WKWebView,
                 runOpenPanelWith parameters: WKOpenPanelParameters,
                 initiatedByFrame frame: WKFrameInfo,
                 completionHandler: @escaping ([URL]?) -> Void) {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = parameters.allowsDirectories
        panel.allowsMultipleSelection = parameters.allowsMultipleSelection
        panel.resolvesAliases = true

        let finish: (NSApplication.ModalResponse) -> Void = { response in
            completionHandler(response == .OK ? panel.urls : nil)
        }
        // Present as a sheet on the web view's window when possible.
        if let window = webView.window {
            panel.beginSheetModal(for: window, completionHandler: finish)
        } else {
            panel.begin(completionHandler: finish)
        }
    }

    // The microphone of voice input (SPEC 0.318): only for the server's own page, and not the
    // camera. macOS asks the user once more, for the app (NSMicrophoneUsageDescription).
    func webView(_ webView: WKWebView,
                 requestMediaCapturePermissionFor origin: WKSecurityOrigin,
                 initiatedByFrame frame: WKFrameInfo,
                 type: WKMediaCaptureType,
                 decisionHandler: @escaping (WKPermissionDecision) -> Void) {
        decisionHandler(type == .microphone && isServerPage(frame) ? .grant : .deny)
    }

    // alert(), confirm() and prompt(): without these WKWebView silently answers
    // undefined / false / null. The client uses prompt() to rename and confirm() to delete.

    func webView(_ webView: WKWebView,
                 runJavaScriptAlertPanelWithMessage message: String,
                 initiatedByFrame frame: WKFrameInfo,
                 completionHandler: @escaping () -> Void) {
        let alert = NSAlert()
        alert.messageText = message
        alert.addButton(withTitle: "OK")
        present(alert, in: webView) { _ in completionHandler() }
    }

    func webView(_ webView: WKWebView,
                 runJavaScriptConfirmPanelWithMessage message: String,
                 initiatedByFrame frame: WKFrameInfo,
                 completionHandler: @escaping (Bool) -> Void) {
        let alert = NSAlert()
        alert.messageText = message
        alert.addButton(withTitle: "OK")
        alert.addButton(withTitle: "Cancel")
        present(alert, in: webView) { response in
            completionHandler(response == .alertFirstButtonReturn)
        }
    }

    func webView(_ webView: WKWebView,
                 runJavaScriptTextInputPanelWithPrompt prompt: String,
                 defaultText: String?,
                 initiatedByFrame frame: WKFrameInfo,
                 completionHandler: @escaping (String?) -> Void) {
        let alert = NSAlert()
        alert.messageText = prompt
        alert.addButton(withTitle: "OK")
        alert.addButton(withTitle: "Cancel")

        let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 320, height: 24))
        field.stringValue = defaultText ?? ""
        alert.accessoryView = field
        alert.window.initialFirstResponder = field

        present(alert, in: webView) { response in
            completionHandler(response == .alertFirstButtonReturn ? field.stringValue : nil)
        }
    }

    // Shows an alert as a sheet on the web view's window when available.
    private func present(_ alert: NSAlert, in webView: WKWebView,
                         completion: @escaping (NSApplication.ModalResponse) -> Void) {
        if let window = webView.window {
            alert.beginSheetModal(for: window, completionHandler: completion)
        } else {
            completion(alert.runModal())
        }
    }

    // MARK: - WKNavigationDelegate

    func webView(_ webView: WKWebView,
                 decidePolicyFor navigationAction: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        // VS Code's links (the header's Open in VS Code, a ⌘-clicked path in a message,
        // client/src/ui/vscode.ts): WKWebView cannot load them and fails without a word, so the
        // system opens them, as a browser does. Only from the server's own page, as the script
        // messages: an agent's HTML attachment is a frame of the feed.
        if let url = navigationAction.request.url, url.scheme?.lowercased() == "vscode" {
            // `sourceFrame` is declared non-optional, yet WebKit may give none: `isMainFrame`
            // sent to nil is false, so such a navigation is no server page's.
            if isServerPage(navigationAction.sourceFrame) {
                NSWorkspace.shared.open(url)
            }
            decisionHandler(.cancel)
            return
        }
        // Only intercept explicit link clicks to a different host; let redirects and
        // form submits through so sign-in flows on other hosts keep working.
        if navigationAction.navigationType == .linkActivated,
           let url = navigationAction.request.url,
           let scheme = url.scheme?.lowercased(),
           scheme == "http" || scheme == "https",
           server.isExternalURL(url) {
            NSWorkspace.shared.open(url)
            decisionHandler(.cancel)
            return
        }
        decisionHandler(.allow)
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        if let route = pendingRoute {
            pendingRoute = nil
            setHash(route)
        }
        if let action = pendingAction {
            pendingAction = nil
            run(action)
        }
    }

    // A load that failed drops what waited for it, so a later reload does not run it.
    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        pendingAction = nil
        pendingRoute = nil
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!,
                 withError error: Error) {
        pendingAction = nil
        pendingRoute = nil
    }

    // The page's web process crashed or was killed: load it again.
    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        webView.reload()
    }
}

// Forwards script messages to a handler it does not retain.
private final class WeakMessageHandler: NSObject, WKScriptMessageHandler {
    private weak var target: WKScriptMessageHandler?

    init(_ target: WKScriptMessageHandler) {
        self.target = target
    }

    func userContentController(_ userContentController: WKUserContentController,
                               didReceive message: WKScriptMessage) {
        target?.userContentController(userContentController, didReceive: message)
    }
}

// The same for a handler with a reply.
private final class WeakReplyMessageHandler: NSObject, WKScriptMessageHandlerWithReply {
    private weak var target: WKScriptMessageHandlerWithReply?

    init(_ target: WKScriptMessageHandlerWithReply) {
        self.target = target
    }

    func userContentController(_ userContentController: WKUserContentController,
                               didReceive message: WKScriptMessage,
                               replyHandler: @escaping (Any?, String?) -> Void) {
        guard let target else {
            replyHandler(nil, "closed")
            return
        }
        target.userContentController(userContentController, didReceive: message, replyHandler: replyHandler)
    }
}
