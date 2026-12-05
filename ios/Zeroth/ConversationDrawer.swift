// 用一个左侧抽屉承载会话检索、新建及设置入口。
import SwiftUI

struct ConversationSummary: Identifiable {
    let id: UUID
    let title: String
    let detail: String
}

struct PrototypeThread {
    let id: UUID
    var turns: [DemoTurn]
    var draft: String
    var attachments: [DraftAttachment]
    var checkpoint: LiveCheckpoint?
    var skill: LiveSkill?

    var summary: ConversationSummary {
        let first = turns.first.map { $0.prompt.isEmpty ? $0.attachments.first?.name ?? "" : $0.prompt } ?? draft
        let title = first.trimmingCharacters(in: .whitespacesAndNewlines)
        let detail = switch turns.count {
        case 0: "Draft"
        case 1: "1 turn"
        default: "\(turns.count) turns"
        }
        return ConversationSummary(id: id, title: title.isEmpty ? "Untitled conversation" : title, detail: detail)
    }
}

struct ConversationDrawer: View {
    let ink: Ink
    let conversations: [ConversationSummary]
    let selectedID: UUID
    let provider: PrototypeProvider
    let create: () -> Void
    let select: (UUID) -> Void
    let close: () -> Void
    let settings: () -> Void

    @State private var search = ""

    private var results: [ConversationSummary] {
        let query = search.trimmingCharacters(in: .whitespacesAndNewlines)
        return query.isEmpty ? conversations : conversations.filter { $0.title.localizedStandardContains(query) }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 9) {
                OrbitMark(ink: ink, size: 31)
                Text("Zeroth")
                    .font(.system(.title2, design: .serif, weight: .semibold))
                    .accessibilityAddTraits(.isHeader)
                Spacer(minLength: 8)
                Button(action: close) {
                    Image(systemName: "xmark")
                        .font(.subheadline.weight(.medium))
                        .foregroundStyle(ink.secondary)
                        .frame(width: 44, height: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(QuietPress())
                .accessibilityLabel("Close conversations")
            }
            .padding(.bottom, 20)

            Button(action: create) {
                HStack(spacing: 10) {
                    Image(systemName: "square.and.pencil")
                    Text("New conversation").fontWeight(.semibold)
                    Spacer(minLength: 0)
                }
                .font(.subheadline)
                .foregroundStyle(ink.buttonText)
                .padding(.horizontal, 14)
                .frame(minHeight: 48)
                .background(ink.accent, in: RoundedRectangle(cornerRadius: 13))
            }
            .buttonStyle(QuietPress())
            .accessibilityIdentifier("drawerNewConversation")

            if !conversations.isEmpty {
                HStack(spacing: 9) {
                    Image(systemName: "magnifyingglass")
                        .foregroundStyle(ink.secondary)
                        .accessibilityHidden(true)
                    TextField("Search conversations", text: $search)
                        .font(.subheadline)
                        .submitLabel(.search)
                        .accessibilityIdentifier("conversationSearch")
                }
                .padding(.horizontal, 12)
                .frame(minHeight: 44)
                .background(ink.wash, in: RoundedRectangle(cornerRadius: 10))
                .padding(.top, 12)
            }

            Text("Conversations")
                .font(.system(.title3, design: .serif, weight: .semibold))
                .accessibilityAddTraits(.isHeader)
                .padding(.top, 25)
                .padding(.bottom, 10)

            ScrollView {
                LazyVStack(alignment: .leading, spacing: 4) {
                    if results.isEmpty {
                        Text(conversations.isEmpty ? "Your conversations will appear here." : "No matching conversations.")
                            .font(.subheadline)
                            .foregroundStyle(ink.secondary)
                            .padding(.vertical, 7)
                    }
                    ForEach(results) { conversation in
                        let selected = conversation.id == selectedID
                        Button { select(conversation.id) } label: {
                            HStack(alignment: .top, spacing: 10) {
                                Image(systemName: "text.bubble")
                                    .font(.subheadline)
                                    .foregroundStyle(selected ? ink.accent : ink.secondary)
                                    .padding(.top, 2)
                                VStack(alignment: .leading, spacing: 4) {
                                    Text(conversation.title)
                                        .font(.subheadline.weight(selected ? .semibold : .medium))
                                        .lineLimit(2)
                                    Text(conversation.detail)
                                        .font(.caption)
                                        .foregroundStyle(ink.secondary)
                                }
                                Spacer(minLength: 0)
                            }
                            .padding(.horizontal, 11)
                            .padding(.vertical, 10)
                            .frame(minHeight: 48)
                            .background(selected ? ink.wash : .clear, in: RoundedRectangle(cornerRadius: 10))
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(QuietPress())
                        .accessibilityAddTraits(selected ? .isSelected : [])
                        .accessibilityIdentifier("conversation-\(conversation.id.uuidString)")
                    }
                }
                .padding(.bottom, 10)
            }
            .scrollDismissesKeyboard(.interactively)

            Rectangle().fill(ink.rule).frame(height: 1)
            Button(action: settings) {
                HStack(spacing: 11) {
                    Image(systemName: "gearshape")
                        .font(.body)
                        .foregroundStyle(ink.accent)
                        .frame(width: 23)
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Settings").font(.subheadline.weight(.semibold))
                        Text(provider.title).font(.caption).foregroundStyle(ink.secondary)
                    }
                    Spacer()
                    Image(systemName: "chevron.right")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(ink.secondary)
                }
                .padding(.horizontal, 3)
                .padding(.vertical, 12)
                .frame(minHeight: 52)
                .contentShape(Rectangle())
            }
            .buttonStyle(QuietPress())
            .accessibilityIdentifier("drawerSettings")
        }
        .padding(.horizontal, 20)
        .padding(.top, 7)
        .padding(.bottom, 5)
        .frame(maxHeight: .infinity)
        .background {
            ink.paper.ignoresSafeArea(.container, edges: [.top, .bottom, .leading])
        }
        .overlay(alignment: .trailing) {
            Rectangle().fill(ink.rule).frame(width: 1)
                .ignoresSafeArea(.container, edges: [.top, .bottom])
                .allowsHitTesting(false)
        }
        .foregroundStyle(ink.text)
        .accessibilityAddTraits(.isModal)
    }
}
