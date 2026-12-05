// 从系统选择器复制受限大小的附件，只为图片生成小尺寸预览。
import CoreTransferable
import Foundation
import ImageIO
import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

struct DraftAttachment: Identifiable {
    let id = UUID()
    let name: String
    let localURL: URL
    let thumbnail: UIImage?

    static let limit = 8
    static let byteLimit = 25 * 1_024 * 1_024

    nonisolated static func copy(_ source: URL) throws -> DraftAttachment {
        let scoped = source.startAccessingSecurityScopedResource()
        defer { if scoped { source.stopAccessingSecurityScopedResource() } }
        let values = try source.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey, .contentTypeKey])
        guard values.isRegularFile == true else { throw ImportError.notAFile }
        guard let size = values.fileSize, size <= byteLimit else { throw ImportError.tooLarge }

        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("ZerothAttachments", isDirectory: true)
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let destination = directory.appendingPathComponent(source.lastPathComponent)
        do {
            try FileManager.default.copyItem(at: source, to: destination)
            let copiedSize = try destination.resourceValues(forKeys: [.fileSizeKey]).fileSize
            guard let copiedSize, copiedSize <= byteLimit else { throw ImportError.tooLarge }
        } catch {
            try? FileManager.default.removeItem(at: directory)
            throw error
        }
        let image = values.contentType?.conforms(to: .image) == true ? preview(destination) : nil
        return DraftAttachment(name: source.lastPathComponent, localURL: destination, thumbnail: image)
    }

    func remove() {
        try? FileManager.default.removeItem(at: localURL.deletingLastPathComponent())
    }

    nonisolated private static func preview(_ url: URL) -> UIImage? {
        guard let source = CGImageSourceCreateWithURL(url as CFURL, [
            kCGImageSourceShouldCache: false
        ] as CFDictionary), let image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: 144
        ] as CFDictionary) else { return nil }
        return UIImage(cgImage: image)
    }

    enum ImportError: LocalizedError {
        case notAFile, tooLarge, unavailable
        var errorDescription: String? {
            switch self {
            case .notAFile: "Choose a file, not a folder."
            case .tooLarge: "Attachments must be 25 MB or smaller."
            case .unavailable: "The selected photo could not be opened."
            }
        }
    }
}

struct PickedPhoto: Transferable {
    let attachment: DraftAttachment

    static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(importedContentType: .image) { received in
            PickedPhoto(attachment: try DraftAttachment.copy(received.file))
        }
    }
}

struct AttachmentStrip: View {
    let attachments: [DraftAttachment]
    let ink: Ink
    var remove: ((DraftAttachment) -> Void)?

    var body: some View {
        if !attachments.isEmpty {
            ScrollView(.horizontal) {
                HStack(spacing: 8) {
                    ForEach(attachments) { attachment in
                        HStack(spacing: 7) {
                            if let thumbnail = attachment.thumbnail {
                                Image(uiImage: thumbnail).resizable().scaledToFill()
                                    .frame(width: 28, height: 28)
                                    .clipShape(RoundedRectangle(cornerRadius: 5))
                                    .accessibilityHidden(true)
                            } else {
                                Image(systemName: "doc")
                                    .foregroundStyle(ink.accent)
                                    .accessibilityHidden(true)
                            }
                            Text(attachment.name)
                                .font(.caption)
                                .lineLimit(1)
                                .frame(maxWidth: 125, alignment: .leading)
                            if let remove {
                                Button { remove(attachment) } label: {
                                    Image(systemName: "xmark")
                                        .font(.caption2.weight(.semibold))
                                        .frame(width: 44, height: 44)
                                        .contentShape(Rectangle())
                                }
                                .buttonStyle(QuietPress())
                                .accessibilityLabel("Remove \(attachment.name)")
                            }
                        }
                        .padding(.leading, 9)
                        .padding(.trailing, remove == nil ? 9 : 0)
                        .frame(minHeight: 44)
                        .background(ink.wash, in: RoundedRectangle(cornerRadius: 10))
                    }
                }
            }
            .scrollIndicators(.hidden)
        }
    }
}
