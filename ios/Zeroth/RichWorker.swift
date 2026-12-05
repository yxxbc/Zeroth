// 仅在需要时启动共享 WebKit 渲染器，输出尺寸受限的原生图像。
import Foundation
import OSLog
import SwiftUI
import UIKit
import WebKit

enum RichKind: String {
    case inline, display, diagram
}

struct RichRequest: Hashable {
    let source: String
    let kind: RichKind
    let dark: Bool
    let width: Int
    let size: CGFloat
}

struct RichImage {
    let image: UIImage
}

@MainActor
final class RichWorker: NSObject, WKNavigationDelegate {
    static let shared = RichWorker()

    private let log = Logger(subsystem: "com.zeroth.ios.prototype", category: "RichWorker")
    private let signpost = OSSignposter(subsystem: "com.zeroth.ios.prototype", category: "RichWorker")
    private let cache = NSCache<RequestKey, CachedImage>()
    private var web: WKWebView?
    private var ready: CheckedContinuation<Bool, Never>?
    private var navigationTimer: Task<Void, Never>?
    private var loaded: Set<String> = []
    private var pending: [RichRequest: Task<RichImage?, Never>] = [:]
    private var tail: Task<Void, Never>?
    private var idleRelease: Task<Void, Never>?

    private override init() {
        super.init()
        cache.countLimit = 48
        cache.totalCostLimit = 16 * 1_024 * 1_024
    }

    func image(for request: RichRequest) async -> RichImage? {
        guard !Task.isCancelled,
              request.source.utf8.count <= (request.kind == .diagram ? 24_576 : 8_192) else { return nil }
        if let found = cache.object(forKey: RequestKey(request)) { return found.value }
        if let existing = pending[request] { return await existing.value }
        guard pending.count < 12 else { return nil }
        idleRelease?.cancel()

        let predecessor = tail
        let job = Task { @MainActor [self] in
            await predecessor?.value
            let result = await render(request)
            if let result, let raster = result.image.cgImage {
                cache.setObject(CachedImage(result), forKey: RequestKey(request),
                                cost: raster.bytesPerRow * raster.height)
            }
            return result
        }
        pending[request] = job
        tail = Task { _ = await job.value }
        let result = await job.value
        pending[request] = nil
        if pending.isEmpty {
            tail = nil
            idleRelease = Task { @MainActor [weak self] in
                try? await Task.sleep(for: .seconds(25))
                guard !Task.isCancelled, let self, pending.isEmpty else { return }
                web?.removeFromSuperview()
                web = nil
                loaded.removeAll()
            }
        }
        return result
    }

    private func renderer() async -> WKWebView? {
        if let web { return web }
        let measurement = signpost.beginInterval("Rich renderer startup")
        defer { signpost.endInterval("Rich renderer startup", measurement) }
        guard let entry = Bundle.main.url(forResource: "renderer", withExtension: "html", subdirectory: "RichRuntime")
        else { return nil }

        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        let engine = WKWebView(frame: CGRect(x: 0, y: 0, width: 700, height: 760), configuration: config)
        engine.navigationDelegate = self
        engine.isOpaque = false
        engine.backgroundColor = .clear
        engine.scrollView.backgroundColor = .clear
        engine.isUserInteractionEnabled = false
        engine.accessibilityElementsHidden = true
        let success = await withCheckedContinuation { continuation in
            ready = continuation
            navigationTimer = Task { @MainActor [weak self] in
                try? await Task.sleep(for: .seconds(12))
                if !Task.isCancelled { self?.finishLoad(false) }
            }
            engine.loadFileURL(entry, allowingReadAccessTo: entry.deletingLastPathComponent())
        }
        guard success else {
            log.error("Local rich renderer failed to load")
            engine.removeFromSuperview()
            return nil
        }
        web = engine
        return engine
    }

    private func render(_ request: RichRequest) async -> RichImage? {
        let measurement = signpost.beginInterval("Rich block render")
        defer { signpost.endInterval("Rich block render", measurement) }
        var available = await renderer()
        if available == nil && !Task.isCancelled { available = await renderer() }
        guard let web = available else { return nil }
        let engine = request.kind == .diagram ? "diagram" : "math"
        let width = min(680, max(120, request.width))
        do {
            if !loaded.contains(engine) {
                guard let script = Bundle.main.url(forResource: engine, withExtension: "js", subdirectory: "RichRuntime")
                else { return nil }
                let js = try await Task.detached(priority: .utility) {
                    try String(contentsOf: script, encoding: .utf8)
                }.value
                _ = try await web.evaluateJavaScript(js)
                if engine == "math",
                   let css = Bundle.main.url(forResource: "katex.min", withExtension: "css", subdirectory: "RichRuntime") {
                    let stylesheet = try await Task.detached(priority: .utility) {
                        try String(contentsOf: css, encoding: .utf8)
                    }.value
                    _ = try await web.callAsyncJavaScript(
                        "const sheet = document.createElement('style'); sheet.textContent = stylesheet; document.head.append(sheet);",
                        arguments: ["stylesheet": stylesheet], in: nil, contentWorld: .page
                    )
                }
                loaded.insert(engine)
            }
            let result = try await web.callAsyncJavaScript(
                """
                const box = document.getElementById('result');
                box.replaceChildren();
                box.style.cssText = '';
                document.body.style.background = background;
                if (graph) {
                  await globalThis.zerothDiagram(input, dark, maxWidth);
                } else {
                  globalThis.zerothMath(input, displayMode, size, ink);
                }
                await Promise.race([document.fonts.ready, new Promise(resolve => setTimeout(resolve, 320))]);
                const bounds = box.getBoundingClientRect();
                const pad = graph ? 2 : Math.max(7, bounds.width * 0.14);
                return {
                  width: Math.ceil(Math.max(bounds.width, box.scrollWidth) + pad),
                  height: Math.ceil(Math.max(bounds.height, box.scrollHeight) + 3)
                };
                """,
                arguments: [
                    "input": request.source, "graph": request.kind == .diagram,
                    "displayMode": request.kind == .display, "maxWidth": width,
                    "dark": request.dark, "size": min(request.size, 52),
                    "ink": request.dark ? "#E7EDE8" : "#202829",
                    "background": request.dark ? "#171D20" : "#F7F6F2"
                ],
                in: nil, contentWorld: .page
            )
            guard let bounds = result as? [String: NSNumber],
                  let actualWidth = bounds["width"]?.doubleValue,
                  let height = bounds["height"]?.doubleValue,
                  actualWidth > 0, height > 0, actualWidth <= 1400, height <= 1000,
                  actualWidth * height <= 520_000 else {
                log.error("Rich block exceeded its snapshot bounds")
                return nil
            }
            web.frame.size = CGSize(width: max(700, actualWidth), height: max(760, height))
            let rect = CGRect(x: 0, y: 0, width: actualWidth, height: height)
            let pdf = WKPDFConfiguration()
            pdf.rect = rect
            let data = try await web.pdf(configuration: pdf)
            if let image = Self.raster(data, size: rect.size), Self.containsInk(image) {
                return RichImage(image: image)
            }
            let config = WKSnapshotConfiguration()
            config.rect = rect
            config.snapshotWidth = NSNumber(value: actualWidth)
            config.afterScreenUpdates = true
            let image = try await web.takeSnapshot(configuration: config)
            return Self.containsInk(image) ? RichImage(image: image) : nil
        } catch {
            let failure = error as NSError
            log.error("Rich render failed: \(failure.domain, privacy: .public) / \(failure.code, privacy: .public)")
            return nil
        }
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) { finishLoad(true) }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        finishLoad(false)
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        finishLoad(false)
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        finishLoad(false)
        webView.removeFromSuperview()
        web = nil
        loaded.removeAll()
    }

    func webView(
        _ webView: WKWebView, decidePolicyFor navigationAction: WKNavigationAction,
        decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
    ) {
        let candidate = navigationAction.request.url
        let allow = candidate?.isFileURL == true && candidate?.lastPathComponent == "renderer.html"
        decisionHandler(allow ? .allow : .cancel)
    }

    private func finishLoad(_ success: Bool) {
        navigationTimer?.cancel()
        navigationTimer = nil
        ready?.resume(returning: success)
        ready = nil
    }

    private static func raster(_ data: Data, size: CGSize) -> UIImage? {
        guard let provider = CGDataProvider(data: data as CFData),
              let document = CGPDFDocument(provider), let page = document.page(at: 1) else { return nil }
        let format = UIGraphicsImageRendererFormat()
        format.scale = 2
        return UIGraphicsImageRenderer(size: size, format: format).image { target in
            target.cgContext.translateBy(x: 0, y: size.height)
            target.cgContext.scaleBy(x: 1, y: -1)
            let bounds = CGRect(origin: .zero, size: size)
            target.cgContext.concatenate(page.getDrawingTransform(.mediaBox, rect: bounds,
                                                                   rotate: 0, preserveAspectRatio: true))
            target.cgContext.drawPDFPage(page)
        }
    }

    private static func containsInk(_ image: UIImage) -> Bool {
        guard let source = image.cgImage else { return false }
        let width = 32
        let height = 24
        guard let pixels = CGContext(
            data: nil, width: width, height: height, bitsPerComponent: 8,
            bytesPerRow: width * 4, space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ) else { return false }
        pixels.interpolationQuality = .medium
        pixels.draw(source, in: CGRect(x: 0, y: 0, width: width, height: height))
        guard let sample = pixels.makeImage()?.dataProvider?.data else { return false }
        let rgba = sample as Data
        guard rgba.count >= width * height * 4 else { return false }
        let first = Int(rgba[0]) + Int(rgba[1]) + Int(rgba[2])
        return (1..<(width * height)).contains { pixel in
            let index = pixel * 4
            return abs(Int(rgba[index]) + Int(rgba[index + 1]) + Int(rgba[index + 2]) - first) > 16
        }
    }

    private final class RequestKey: NSObject {
        let request: RichRequest
        override var hash: Int { request.hashValue }
        init(_ request: RichRequest) { self.request = request }
        override func isEqual(_ object: Any?) -> Bool { (object as? RequestKey)?.request == request }
    }

    private final class CachedImage: NSObject {
        let value: RichImage
        init(_ value: RichImage) { self.value = value }
    }
}

struct RichBlock: View {
    let source: String
    let kind: RichKind
    let ink: Ink

    @ScaledMetric(relativeTo: .body) private var size: CGFloat = 17
    @State private var image: RichImage?
    @State private var failed = false

    var body: some View {
        let request = RichRequest(source: source, kind: kind, dark: ink.dark, width: 620, size: size)
        Group {
            if let image {
                if kind == .diagram {
                    Image(uiImage: image.image).resizable().scaledToFit().frame(maxWidth: image.image.size.width)
                        .accessibilityIdentifier("renderedDiagram")
                        .accessibilityLabel("Mermaid diagram. \(source)")
                } else {
                    ScrollView(.horizontal) {
                        Image(uiImage: image.image)
                            .accessibilityIdentifier("renderedFormula")
                            .accessibilityLabel("Formula: \(source)")
                    }
                }
            } else if failed {
                VStack(alignment: .leading, spacing: 5) {
                    Text(kind == .diagram ? "Diagram source" : "Formula source")
                        .font(.caption.weight(.semibold)).foregroundStyle(ink.secondary)
                    ScrollView(.horizontal) {
                        Text(verbatim: source).font(.system(.footnote, design: .monospaced)).textSelection(.enabled)
                    }
                }
            } else {
                ProgressView().controlSize(.small)
                    .accessibilityLabel(kind == .diagram ? "Rendering diagram" : "Rendering formula")
            }
        }
        .padding(.vertical, 5)
        .task(id: request) {
            image = nil
            failed = false
            let rendered = await RichWorker.shared.image(for: request)
            guard !Task.isCancelled else { return }
            image = rendered
            failed = rendered == nil
        }
    }
}
