// 仅访问固定的 Go 目录；凭据与普通界面偏好分开保存。
import Foundation
import Observation
import Security

enum GoSetupError: LocalizedError {
    case keychain, unusableKey, missingKey, unavailable, refusedKey, emptyCatalog, invalidModel
    case unsupportedAttachment(String), attachmentTooLarge(String), unreadableAttachment(String)

    var errorDescription: String? {
        switch self {
        case .keychain: "The device Keychain could not be accessed."
        case .unusableKey: "Enter a valid OpenCode Go API key without spaces."
        case .missingKey: "Add your OpenCode Go API key in Settings."
        case .unavailable: "Could not load the OpenCode Go model catalog."
        case .refusedKey: "OpenCode Go did not accept this key for the model catalog."
        case .emptyCatalog: "No chat models were returned for this key."
        case .invalidModel: "Choose an available OpenCode Go model in Settings."
        case .unsupportedAttachment(let name): "Selected model does not support this attachment: \(name)."
        case .attachmentTooLarge(let name): "This attachment is too large to send: \(name)."
        case .unreadableAttachment(let name): "This attachment could not be read: \(name)."
        }
    }
}

enum GoKeychain {
    private static var query: [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: "com.zeroth.ios.opencode-go",
            kSecAttrAccount as String: "inference",
            kSecAttrSynchronizable as String: false
        ]
    }

    static func read() throws -> String? {
        var lookup = query
        lookup[kSecReturnData as String] = true
        lookup[kSecMatchLimit as String] = kSecMatchLimitOne
        var item: CFTypeRef?
        let status = SecItemCopyMatching(lookup as CFDictionary, &item)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess, let bytes = item as? Data,
              let key = String(data: bytes, encoding: .utf8), !key.isEmpty else {
            throw GoSetupError.keychain
        }
        return key
    }

    static func save(_ candidate: String) throws {
        let value = candidate.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !value.isEmpty, value.utf8.count <= 1024,
              value.utf8.allSatisfy({ 33...126 ~= $0 }) else { throw GoSetupError.unusableKey }
        let data = Data(value.utf8)
        let status = SecItemUpdate(query as CFDictionary, [kSecValueData as String: data] as CFDictionary)
        if status == errSecItemNotFound {
            var item = query
            item[kSecValueData as String] = data
            item[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
            guard SecItemAdd(item as CFDictionary, nil) == errSecSuccess else { throw GoSetupError.keychain }
        } else if status != errSecSuccess {
            throw GoSetupError.keychain
        }
    }

    static func remove() throws {
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw GoSetupError.keychain }
    }
}

struct GoCatalogModel: Decodable, Identifiable, Sendable {
    struct Limits: Decodable, Sendable {
        let context: UInt32?
        let input: UInt32?
        let output: UInt32?
    }

    struct Modalities: Decodable, Sendable {
        let input: [String]?
    }

    struct Capabilities: Decodable, Sendable {
        struct ToolSupport: Decodable, Sendable { let supported: Bool? }
        let tools: ToolSupport?
    }

    let id: String
    let name: String?
    let type: String?
    let limit: Limits?
    let modalities: Modalities?
    let capabilities: Capabilities?

    var title: String { name ?? id }
    var jpeg: Bool { supports("image/jpeg") }
    var png: Bool { supports("image/png") }

    private func supports(_ kind: String) -> Bool {
        let inputs = modalities?.input ?? []
        return inputs.contains(kind) || inputs.contains("image")
    }

    func options(key: String, session: UUID, webEnabled: Bool) -> LiveOptions {
        let output = min(4_096, max(1, limit?.output ?? 2_048))
        let window = limit?.context ?? 16_384
        // 以保守的字节上限控制请求，不把它当成真实 tokenizer。
        let room = window > output ? window - output : window / 2
        let input = min(limit?.input ?? room, room, 96 * 1024)
        return LiveOptions(apiKey: key, model: id, session: session.uuidString.lowercased(),
                           maxInputBytes: input, maxOutput: output, jpeg: jpeg, png: png,
                           web: webEnabled && capabilities?.tools?.supported == true)
    }
}

@MainActor
@Observable
final class GoConnection {
    private(set) var models: [GoCatalogModel] = []
    private(set) var hasKey = false
    private(set) var loading = false
    private var revision = UUID()
    private let disabled = ProcessInfo.processInfo.arguments.contains("--disable-live-network")

    func refreshKeyState() {
        guard !disabled else { return }
        hasKey = (try? GoKeychain.read()) != nil
    }

    func save(_ candidate: String) throws {
        guard !disabled else { return }
        try GoKeychain.save(candidate)
        hasKey = true
        invalidateCatalog()
    }

    func remove() throws {
        guard !disabled else { return }
        try GoKeychain.remove()
        hasKey = false
        invalidateCatalog()
    }

    func credentials() throws -> String {
        guard !disabled, let key = try GoKeychain.read() else { throw GoSetupError.missingKey }
        return key
    }

    func refreshModels() async throws {
        let key = try credentials()
        let current = UUID()
        revision = current
        loading = true
        defer { if revision == current { loading = false } }
        let models = try await Self.catalog(key)
        guard !Task.isCancelled, revision == current else { throw CancellationError() }
        self.models = models
    }

    private func invalidateCatalog() {
        revision = UUID()
        loading = false
        models = []
    }

    private struct Page: Decodable { let data: [GoCatalogModel] }

    private nonisolated static func catalog(_ key: String) async throws -> [GoCatalogModel] {
        let endpoint = URL(string: "https://opencode.ai/inference/go/v1/models")!
        var request = URLRequest(url: endpoint, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 20)
        request.setValue("Bearer \(key)", forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        let session = URLSession(configuration: .ephemeral, delegate: NoCatalogRedirect(), delegateQueue: nil)
        defer { session.finishTasksAndInvalidate() }
        let (bytes, response) = try await session.bytes(for: request)
        guard let http = response as? HTTPURLResponse, response.url == endpoint else {
            throw GoSetupError.unavailable
        }
        if http.statusCode == 401 || http.statusCode == 403 { throw GoSetupError.refusedKey }
        let ceiling = 2 * 1024 * 1024
        guard (200..<300).contains(http.statusCode), response.expectedContentLength <= Int64(ceiling) else {
            throw GoSetupError.unavailable
        }
        var payload = Data()
        for try await byte in bytes {
            guard payload.count < ceiling else { throw GoSetupError.unavailable }
            payload.append(byte)
        }
        let page = try JSONDecoder().decode(Page.self, from: payload)
        let models = page.data.filter { !$0.id.isEmpty && ($0.type == nil || $0.type == "chat") }
        guard !models.isEmpty else { throw GoSetupError.emptyCatalog }
        return models
    }
}

private final class NoCatalogRedirect: NSObject, URLSessionTaskDelegate, Sendable {
    func urlSession(
        _ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void
    ) {
        completionHandler(nil)
    }
}
