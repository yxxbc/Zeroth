// 外部图片须经明确点击才请求；限制下载与解码体积。
import ImageIO
import SwiftUI

struct MarkdownImage: View {
    let source: String
    let alt: String
    let ink: Ink

    @State private var requested = false
    @State private var image: UIImage?
    @State private var failed = false

    var body: some View {
        Group {
            if let image {
                Image(uiImage: image).resizable().scaledToFit()
                    .frame(maxHeight: 320)
                    .clipShape(RoundedRectangle(cornerRadius: 10))
                    .accessibilityLabel(alt.isEmpty ? "Image" : alt)
            } else if let url = URL(string: source), url.scheme == "https", url.host != nil {
                Button {
                    requested = true
                } label: {
                    Label(failed ? "Image unavailable" : alt.isEmpty ? "Load image" : "Load image: \(alt)", systemImage: "photo")
                        .font(.subheadline)
                        .foregroundStyle(ink.accent)
                        .frame(minHeight: 44)
                }
                .buttonStyle(QuietPress())
                .disabled(requested)
                .task(id: requested) {
                    guard requested else { return }
                    image = await Self.load(url)
                    if !Task.isCancelled { failed = image == nil }
                }
            } else {
                Text(alt.isEmpty ? "Image" : alt).italic().foregroundStyle(ink.secondary)
            }
        }
    }

    private nonisolated static func load(_ url: URL) async -> UIImage? {
        let limit = 6 * 1_024 * 1_024
        let request = URLRequest(url: url, timeoutInterval: 10)
        guard let (stream, response) = try? await URLSession.shared.bytes(for: request),
              let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode),
              response.url?.scheme == "https", response.expectedContentLength <= Int64(limit),
              response.mimeType?.hasPrefix("image/") == true else { return nil }
        var data = Data()
        do {
            for try await byte in stream {
                if data.count >= limit || Task.isCancelled { return nil }
                data.append(byte)
            }
        } catch { return nil }
        guard let source = CGImageSourceCreateWithData(data as CFData, [kCGImageSourceShouldCache: false] as CFDictionary),
              let preview = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                  kCGImageSourceCreateThumbnailFromImageAlways: true,
                  kCGImageSourceCreateThumbnailWithTransform: true,
                  kCGImageSourceThumbnailMaxPixelSize: 850
              ] as CFDictionary) else { return nil }
        return UIImage(cgImage: preview)
    }
}
