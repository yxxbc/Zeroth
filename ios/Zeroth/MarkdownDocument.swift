// 缓存解析结果并用原生控件呈现 Markdown，不在会话里嵌套网页。
import Foundation
import OSLog
import SwiftUI

struct MarkdownNode: Decodable, Sendable {
    let kind: String
    let text: String?
    let number: UInt64?
    let align: [String]?
    let children: [Self]?

    var items: [Self] { children ?? [] }
    var value: String { text ?? "" }
    var plain: String { text ?? items.map(\.plain).joined() }

    func descendants(_ kind: String) -> [Self] {
        (self.kind == kind ? [self] : []) + items.flatMap { $0.descendants(kind) }
    }

    var blockContent: Bool {
        ["paragraph", "heading", "quote", "code", "mermaid", "list", "table", "rule", "htmlBlock"].contains(kind)
    }
}

actor MarkdownStore {
    static let shared = MarkdownStore()
    private let signpost = OSSignposter(subsystem: "com.zeroth.ios.prototype", category: "Markdown")
    private let cache = NSCache<NSString, Box>()

    init() {
        cache.countLimit = 48
        cache.totalCostLimit = 4 * 1_024 * 1_024
    }

    func document(for source: String, stable: Bool) -> [MarkdownNode]? {
        guard !Task.isCancelled, source.utf8.count <= 256 * 1_024 else { return nil }
        let key = source as NSString
        if stable, let hit = cache.object(forKey: key) { return hit.nodes }
        let measurement = signpost.beginInterval("Markdown parse and decode")
        defer { signpost.endInterval("Markdown parse and decode", measurement) }
        let data = Data(parseMarkdown(source: source).utf8)
        guard let result = try? JSONDecoder().decode([MarkdownNode].self, from: data) else { return nil }
        if stable {
            cache.setObject(Box(result), forKey: key, cost: 4 * data.count + source.utf8.count)
        }
        return result
    }

    private final class Box: NSObject {
        let nodes: [MarkdownNode]
        init(_ nodes: [MarkdownNode]) { self.nodes = nodes }
    }
}

struct MarkdownReply: View {
    let source: String
    let stable: Bool
    let ink: Ink

    @State private var nodes: [MarkdownNode]?
    @State private var selectedNote: String?
    @ScaledMetric(relativeTo: .title3) private var fontSize: CGFloat = 20

    private var notes: [MarkdownNode] { nodes?.filter { $0.kind == "footnote" } ?? [] }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let nodes {
                blocks(nodes.filter { $0.kind != "footnote" })
                if !notes.isEmpty {
                    VStack(alignment: .leading, spacing: 8) {
                        Divider()
                        ForEach(notes.indices, id: \.self) { index in
                            HStack(alignment: .top, spacing: 8) {
                                Text("\(index + 1).").foregroundStyle(ink.secondary).padding(.top, 3)
                                blocks(notes[index].items)
                            }
                        }
                    }
                    .padding(.top, 5)
                }
            } else {
                Text(source).font(.system(.title3, design: .serif)).lineSpacing(6)
            }
        }
        .environment(\.openURL, OpenURLAction { url in
            if url.scheme == "zeroth-note",
               let label = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems?.first?.value {
                selectedNote = label
                return .handled
            }
            return .systemAction
        })
        .sheet(isPresented: Binding(
            get: { selectedNote != nil }, set: { if !$0 { selectedNote = nil } }
        )) {
            ScrollView {
                if let note = notes.first(where: { $0.value.lowercased() == selectedNote?.lowercased() }) {
                    VStack(alignment: .leading, spacing: 20) {
                        Text("Footnote").font(.system(.largeTitle, design: .serif))
                        blocks(note.items)
                    }
                    .padding(24)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            .presentationDetents([.medium, .large])
            .presentationDragIndicator(.visible)
            .presentationBackground(ink.surface)
        }
        .task(id: RenderRevision(text: source, stable: stable)) {
            let result = await MarkdownStore.shared.document(for: source, stable: stable)
            guard !Task.isCancelled else { return }
            nodes = result
        }
    }

    private func blocks(_ content: [MarkdownNode]) -> some View {
        LazyVStack(alignment: .leading, spacing: 12) {
            ForEach(content.indices, id: \.self) { index in
                block(content[index])
            }
        }
    }

    private func block(_ node: MarkdownNode) -> AnyView {
        switch node.kind {
        case "heading":
            let style: Font.TextStyle = node.number == 1 ? .title : node.number == 2 ? .title2 : .title3
            return AnyView(richLine(node.items, font: .system(style, design: .serif, weight: .semibold))
                .accessibilityAddTraits(.isHeader))
        case "paragraph", "tableCell":
            return AnyView(paragraph(node.items))
        case "quote":
            return AnyView(VStack(alignment: .leading, spacing: 8) {
                if !node.value.isEmpty {
                    Text(node.value).font(.subheadline.weight(.semibold)).foregroundStyle(ink.accent)
                }
                blocks(node.items)
            }
            .padding(.leading, 13)
            .overlay(alignment: .leading) { Rectangle().fill(ink.rule).frame(width: 2) })
        case "list":
            return AnyView(VStack(alignment: .leading, spacing: 8) {
                ForEach(node.items.indices, id: \.self) { index in
                    let item = node.items[index]
                    let task = item.descendants("task").first
                    HStack(alignment: .firstTextBaseline, spacing: 9) {
                        if let task {
                            Image(systemName: task.number == 1 ? "checkmark.square" : "square")
                                .accessibilityLabel(task.number == 1 ? "Completed" : "Not completed")
                        } else {
                            Text(node.number.map { "\($0 + UInt64(index))." } ?? "•")
                                .accessibilityHidden(node.number == nil)
                        }
                        VStack(alignment: .leading, spacing: 5) {
                            itemBody(item.items)
                        }
                    }
                }
            })
        case "code", "htmlBlock":
            return AnyView(code(node.kind == "code" ? node.items.map(\.plain).joined() : node.plain, language: node.value))
        case "mermaid":
            return AnyView(Group {
                if stable {
                    RichBlock(source: node.items.map(\.plain).joined(), kind: .diagram, ink: ink)
                } else {
                    code(node.items.map(\.plain).joined(), language: "mermaid")
                }
            })
        case "displayMath":
            return AnyView(RichBlock(source: node.value, kind: .display, ink: ink))
        case "table":
            return AnyView(table(node))
        case "rule":
            return AnyView(Divider().padding(.vertical, 3))
        case "group", "item":
            return AnyView(itemBody(node.items))
        default:
            return AnyView(richLine([node]))
        }
    }

    private func itemBody(_ items: [MarkdownNode]) -> some View {
        let content = items.filter { $0.kind != "task" }
        return Group {
            if content.contains(where: \.blockContent) {
                blocks(inlineGroups(content))
            } else {
                paragraph(content)
            }
        }
    }

    private func inlineGroups(_ items: [MarkdownNode]) -> [MarkdownNode] {
        var blocks: [MarkdownNode] = []
        var line: [MarkdownNode] = []
        for item in items {
            if item.blockContent {
                if !line.isEmpty {
                    blocks.append(.init(kind: "paragraph", text: nil, number: nil, align: nil, children: line))
                    line = []
                }
                blocks.append(item)
            } else {
                line.append(item)
            }
        }
        if !line.isEmpty {
            blocks.append(.init(kind: "paragraph", text: nil, number: nil, align: nil, children: line))
        }
        return blocks
    }

    private func paragraph(_ items: [MarkdownNode]) -> some View {
        let groups = paragraphGroups(items)
        return VStack(alignment: .leading, spacing: 9) {
            ForEach(groups.indices, id: \.self) { index in
                let group = groups[index]
                if group.count == 1, let node = group.first, node.kind == "displayMath" {
                    RichBlock(source: node.value, kind: .display, ink: ink)
                } else if group.count == 1, let node = group.first, node.kind == "image" {
                    MarkdownImage(source: node.value, alt: node.items.map(\.plain).joined(), ink: ink)
                } else {
                    richLine(group)
                }
            }
        }
    }

    private func paragraphGroups(_ items: [MarkdownNode]) -> [[MarkdownNode]] {
        var output: [[MarkdownNode]] = []
        var line: [MarkdownNode] = []
        for node in items {
            if node.kind == "displayMath" || node.kind == "image" {
                if !line.isEmpty { output.append(line); line = [] }
                output.append([node])
            } else {
                line.append(node)
            }
        }
        if !line.isEmpty { output.append(line) }
        return output
    }

    private func richLine(_ items: [MarkdownNode], font: Font = .system(.title3, design: .serif)) -> some View {
        NativeLine(items: items, ink: ink, font: font, fontSize: fontSize, notes: notes.map(\.value))
    }

    private func code(_ source: String, language: String) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(language.isEmpty ? "Code" : language).foregroundStyle(ink.secondary)
                Spacer()
                Button {
                    UIPasteboard.general.string = source
                } label: {
                    Image(systemName: "document.on.document").frame(width: 44, height: 44)
                }
                .accessibilityLabel("Copy code")
            }
            .font(.caption.weight(.medium))
            .padding(.leading, 12)
            .padding(.trailing, 4)
            Divider()
            ScrollView(.horizontal) {
                Text(verbatim: source.hasSuffix("\n") ? String(source.dropLast()) : source)
                    .font(.system(.subheadline, design: .monospaced))
                    .fixedSize(horizontal: true, vertical: false)
                    .textSelection(.enabled)
                    .padding(12)
            }
        }
        .background(ink.surface, in: RoundedRectangle(cornerRadius: 12))
        .overlay { RoundedRectangle(cornerRadius: 12).strokeBorder(ink.rule).allowsHitTesting(false) }
    }

    private func table(_ node: MarkdownNode) -> some View {
        let rows = node.items
        let columns = rows.map { $0.items.count }.max() ?? 0
        return ScrollView(.horizontal) {
            Grid(alignment: .leading, horizontalSpacing: 0, verticalSpacing: 0) {
                ForEach(rows.indices, id: \.self) { row in
                    GridRow {
                        ForEach(0..<columns, id: \.self) { col in
                            let cells = rows[row].items
                            let alignment = node.align?.indices.contains(col) == true ? node.align?[col] : nil
                            richLine(col < cells.count ? cells[col].items : [],
                                     font: .system(.subheadline, weight: row == 0 ? .semibold : .regular))
                            .padding(10)
                            .frame(minWidth: 104, maxWidth: 220, alignment: alignment == "right" ? .trailing : alignment == "center" ? .center : .leading)
                            .background(row == 0 ? ink.wash : ink.surface)
                        }
                    }
                    Divider().gridCellUnsizedAxes(.horizontal)
                }
            }
            .clipShape(RoundedRectangle(cornerRadius: 10))
            .overlay { RoundedRectangle(cornerRadius: 10).strokeBorder(ink.rule).allowsHitTesting(false) }
        }
        .accessibilityLabel("Table")
    }

    private struct RenderRevision: Equatable {
        let text: String
        let stable: Bool
    }
}

private struct NativeLine: View {
    let items: [MarkdownNode]
    let ink: Ink
    let font: Font
    let fontSize: CGFloat
    let notes: [String]

    @State private var formulas: [String: RichImage] = [:]

    var body: some View {
        inline(items)
            .font(font)
            .lineSpacing(6)
            .fixedSize(horizontal: false, vertical: true)
            .textSelection(.enabled)
            .task(id: FormulaRevision(sources: formulasInLine, size: fontSize, dark: ink.dark)) {
                guard !formulasInLine.isEmpty else { return }
                if !formulas.isEmpty { formulas = [:] }
                for source in formulasInLine.prefix(16) where !Task.isCancelled {
                    let request = RichRequest(source: source, kind: .inline, dark: ink.dark, width: 680, size: fontSize)
                    if let image = await RichWorker.shared.image(for: request), !Task.isCancelled {
                        formulas[source] = image
                    }
                }
            }
    }

    private var formulasInLine: [String] {
        var seen = Set<String>()
        return items.flatMap { $0.descendants("inlineMath") }.map(\.value).filter { seen.insert($0).inserted }
    }

    private func inline(_ nodes: [MarkdownNode]) -> Text {
        nodes.reduce(Text("")) { result, node in Text("\(result)\(span(node))") }
    }

    private func span(_ node: MarkdownNode) -> Text {
        switch node.kind {
        case "strong": inline(node.items).bold()
        case "emphasis": inline(node.items).italic()
        case "strike": inline(node.items).strikethrough()
        case "inlineCode", "html": Text(verbatim: node.value).font(.system(.body, design: .monospaced))
        case "inlineMath":
            formulas[node.value].map { Text(Image(uiImage: $0.image)).baselineOffset(-6) }
                ?? Text(verbatim: node.value).italic()
        case "link":
            linked(node.items.map(\.plain).joined(), url: URL(string: node.value).flatMap {
                ["http", "https", "mailto"].contains($0.scheme?.lowercased() ?? "") ? $0 : nil
            })
        case "footnoteRef":
            footnote(node.value).font(.caption).baselineOffset(4)
        case "image": Text(verbatim: node.items.map(\.plain).joined())
        case "task": Text("")
        default: node.items.isEmpty ? Text(verbatim: node.value) : inline(node.items)
        }
    }

    private func footnote(_ label: String) -> Text {
        var url = URLComponents()
        url.scheme = "zeroth-note"
        url.host = "reference"
        url.queryItems = [URLQueryItem(name: "id", value: label)]
        let number = notes.firstIndex { $0.lowercased() == label.lowercased() }.map { String($0 + 1) } ?? label
        return linked("[\(number)]", url: url.url)
    }

    private func linked(_ title: String, url: URL?) -> Text {
        var value = AttributedString(title)
        value.link = url
        return Text(value).foregroundColor(ink.accent)
    }

    private struct FormulaRevision: Equatable {
        let sources: [String]
        let size: CGFloat
        let dark: Bool
    }
}
