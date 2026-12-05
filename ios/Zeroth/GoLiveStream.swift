// 将 Rust 阻塞流放到后台，并按可消费的频率更新原生会话。
import Foundation
import ImageIO
import UniformTypeIdentifiers

enum GoStreamUpdate {
    case text(String)
    case webAction(String)
    case complete(LiveResult)
}

struct GoRecordedTurn {
    let prompt: String
    let attachments: [DraftAttachment]
    let answer: String
}

enum GoLiveStream {
    static func updates(
        options: LiveOptions, history: [GoRecordedTurn], checkpoint: LiveCheckpoint?,
        prompt: String, attachments: [DraftAttachment], skill: LiveSkill?, cancellation: LiveCancellation
    ) -> AsyncThrowingStream<GoStreamUpdate, Error> {
        AsyncThrowingStream(bufferingPolicy: .bufferingNewest(1)) { continuation in
            let sink = GoBuffer(continuation)
            continuation.onTermination = { _ in cancellation.cancel() }
            DispatchQueue.global(qos: .userInitiated).async {
                do {
                    let next = try input(prompt, attachments, options: options)
                    let turns = try history.enumerated().map { index, turn in
                        // 摘要覆盖的附件已经不会进入请求，不为它们重新解码。
                        let kept = index < Int(checkpoint?.through ?? 0) ? [] : turn.attachments
                        return try LiveTurn(user: input(turn.prompt, kept, options: options), answer: turn.answer)
                    }
                    let result = try runLiveChat(options: options, history: turns, checkpoint: checkpoint,
                                                 input: next, skill: skill, cancellation: cancellation, sink: sink)
                    continuation.yield(.complete(result))
                    continuation.finish()
                } catch {
                    sink.flush()
                    continuation.finish(throwing: error)
                }
            }
        }
    }

    private static func input(_ text: String, _ attachments: [DraftAttachment], options: LiveOptions) throws -> LiveInput {
        LiveInput(text: text, attachments: try attachments.map { try convert($0, options: options) })
    }

    private static func convert(_ item: DraftAttachment, options: LiveOptions) throws -> LiveAttachment {
        let url = item.localURL
        let properties = try url.resourceValues(forKeys: [.contentTypeKey, .fileSizeKey])
        if properties.contentType?.conforms(to: .image) == true {
            guard options.jpeg || options.png else { throw GoSetupError.unsupportedAttachment(item.name) }
            return try GoImageCache.shared.encode(item, jpeg: options.jpeg)
        }

        let textual = properties.contentType?.conforms(to: .text) == true ||
            ["md", "txt", "json", "csv", "tsv", "toml", "yaml", "yml", "swift", "rs", "js", "ts", "py", "html", "css", "xml", "log"].contains(url.pathExtension.lowercased())
        guard textual else { throw GoSetupError.unsupportedAttachment(item.name) }
        let maxBytes = 64 * 1024
        guard let count = properties.fileSize, count <= maxBytes else { throw GoSetupError.attachmentTooLarge(item.name) }
        let reader = try FileHandle(forReadingFrom: url)
        defer { try? reader.close() }
        let data = try reader.read(upToCount: maxBytes + 1) ?? Data()
        guard data.count <= maxBytes else { throw GoSetupError.attachmentTooLarge(item.name) }
        guard let value = String(data: data, encoding: .utf8), !value.contains("\u{0}") else {
            throw GoSetupError.unreadableAttachment(item.name)
        }
        return .text(name: item.name, content: value)
    }
}

private final class GoImageCache: @unchecked Sendable {
    static let shared = GoImageCache()

    private let bytes = NSCache<NSString, NSData>()
    private init() { bytes.totalCostLimit = 12 * 1024 * 1024; bytes.countLimit = 16 }

    func encode(_ item: DraftAttachment, jpeg: Bool) throws -> LiveAttachment {
        let key = "\(item.id.uuidString):\(jpeg)" as NSString
        let data: Data
        if let cached = bytes.object(forKey: key) {
            data = cached as Data
        } else {
            guard let source = CGImageSourceCreateWithURL(item.localURL as CFURL, [kCGImageSourceShouldCache: false] as CFDictionary),
                  let image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                      kCGImageSourceCreateThumbnailFromImageAlways: true,
                      kCGImageSourceCreateThumbnailWithTransform: true,
                      kCGImageSourceThumbnailMaxPixelSize: 1_536
                  ] as CFDictionary) else { throw GoSetupError.unreadableAttachment(item.name) }
            let encoded = NSMutableData()
            let type = jpeg ? UTType.jpeg : UTType.png
            guard let output = CGImageDestinationCreateWithData(encoded as CFMutableData, type.identifier as CFString, 1, nil)
            else { throw GoSetupError.unreadableAttachment(item.name) }
            CGImageDestinationAddImage(output, image, [kCGImageDestinationLossyCompressionQuality: 0.82] as CFDictionary)
            guard CGImageDestinationFinalize(output) else { throw GoSetupError.unreadableAttachment(item.name) }
            guard encoded.length <= 4 * 1024 * 1024 else { throw GoSetupError.attachmentTooLarge(item.name) }
            bytes.setObject(encoded, forKey: key, cost: encoded.length)
            data = encoded as Data
        }
        return jpeg ? .jpeg(name: item.name, bytes: data) : .png(name: item.name, bytes: data)
    }
}

private final class GoBuffer: LiveDeltaSink, @unchecked Sendable {
    private let lock = NSLock()
    private let continuation: AsyncThrowingStream<GoStreamUpdate, Error>.Continuation
    private var text = ""
    private var last = 0.0

    init(_ continuation: AsyncThrowingStream<GoStreamUpdate, Error>.Continuation) {
        self.continuation = continuation
    }

    func onText(text delta: String) {
        lock.lock()
        defer { lock.unlock() }
        text.append(delta)
        let time = ProcessInfo.processInfo.systemUptime
        if time - last >= 0.045 {
            last = time
            continuation.yield(.text(text))
        }
    }

    func onWebAction(name: String) {
        continuation.yield(.webAction(name == "web_fetch" ? "Reading a webpage…" : "Searching the web…"))
    }

    func flush() {
        lock.lock()
        defer { lock.unlock() }
        if !text.isEmpty { continuation.yield(.text(text)) }
    }
}

func goFailureMessage(_ error: any Error) -> String {
    if let setup = error as? GoSetupError { return setup.localizedDescription }
    guard let live = error as? LiveError else { return "Could not reach OpenCode Go. Try again." }
    switch live {
    case .Cancelled: return "Reply stopped."
    case .Credential: return "OpenCode Go rejected the key or subscription."
    case .RateLimited: return "OpenCode Go rate limit reached. Try again later."
    case .Attachment: return "An attachment is too large or not supported by this model."
    case .TooLarge: return "This request is too large for the model. Shorten it or start a new conversation."
    case .Summary: return "Could not update the conversation summary. Your history was kept."
    case .Settings: return "Check the model and Go settings."
    case .Provider: return "OpenCode Go did not complete the reply. Try again."
    }
}
