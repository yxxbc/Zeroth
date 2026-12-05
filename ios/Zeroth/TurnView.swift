// 绘制回合内的用户消息、可展开工具轨迹与提案状态。
import SwiftUI

struct TurnView: View {
    @Binding var turn: DemoTurn
    let ink: Ink
    let review: () -> Void

    private var hasRead: Bool { !turn.live && turn.phase != .reading && !(turn.phase == .stopped && turn.response.isEmpty) }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Spacer(minLength: 30)
                if !turn.prompt.isEmpty {
                    Text(turn.prompt)
                        .font(.body)
                        .padding(.horizontal, 15)
                        .padding(.vertical, 12)
                        .background(ink.wash, in: RoundedRectangle(cornerRadius: 18))
                        .textSelection(.enabled)
                }
            }
            .padding(.bottom, turn.attachments.isEmpty ? 22 : 8)

            AttachmentStrip(attachments: turn.attachments, ink: ink)
                .padding(.bottom, turn.attachments.isEmpty ? 0 : 14)

            if hasRead { toolTrace }

            if turn.phase == .reading || (turn.phase == .streaming && (turn.response.isEmpty || turn.webAction != nil)) {
                HStack(spacing: 9) {
                    ProgressView().controlSize(.small)
                    Text(turn.webAction ?? (turn.phase == .reading && !turn.live ? "Reading files…" : "Writing reply…"))
                        .font(.subheadline)
                        .foregroundStyle(ink.secondary)
                }
                .padding(.top, 12)
                .accessibilityIdentifier("streamStatus")
            }

            if !turn.response.isEmpty {
                MarkdownReply(source: turn.response, stable: turn.phase != .streaming, ink: ink)
                    .accessibilityIdentifier("assistantReply")
                    .padding(.top, 16)
            }

            if turn.webCalls > 0 {
                Label(turn.webCalls == 1 ? "1 web lookup" : "\(turn.webCalls) web lookups", systemImage: "globe")
                    .font(.caption)
                    .foregroundStyle(ink.secondary)
                    .padding(.top, 12)
            }

            if turn.compacted {
                Label("Earlier context summarized", systemImage: "text.alignleft")
                    .font(.caption)
                    .foregroundStyle(ink.secondary)
                    .padding(.top, 12)
            }

            if turn.phase == .failed, let failure = turn.failure {
                Label(failure, systemImage: "exclamationmark.circle")
                    .font(.subheadline)
                    .foregroundStyle(ink.secondary)
                    .padding(.top, 12)
            }

            if turn.phase == .review {
                proposal.padding(.top, 25)
            } else if turn.phase == .applied || turn.phase == .declined || turn.phase == .stopped {
                Label(status, systemImage: turn.phase == .applied ? "checkmark.circle" : "minus.circle")
                    .font(.subheadline.weight(.medium))
                    .foregroundStyle(turn.phase == .applied ? ink.accent : ink.secondary)
                    .padding(.top, 19)
                    .accessibilityIdentifier("turnStatus")
            }
        }
    }

    private var toolTrace: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button {
                turn.showsTools.toggle()
            } label: {
                HStack(spacing: 9) {
                    Image(systemName: "arrow.turn.down.right")
                        .foregroundStyle(ink.accent)
                    Text("Read 2 files")
                    Image(systemName: turn.showsTools ? "chevron.up" : "chevron.down")
                        .font(.caption2.weight(.semibold))
                    Spacer(minLength: 0)
                }
                .font(.subheadline)
                .foregroundStyle(ink.secondary)
                .frame(minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(QuietPress())
            .accessibilityIdentifier("toggleTools")
            .accessibilityValue(turn.showsTools ? "Expanded" : "Collapsed")

            if turn.showsTools {
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(DemoTurn.files, id: \.self) { file in
                        Text(file)
                            .font(.system(.caption, design: .monospaced))
                            .foregroundStyle(ink.secondary)
                    }
                }
                .padding(.leading, 12)
                .padding(.vertical, 4)
                .overlay(alignment: .leading) { Rectangle().fill(ink.rule).frame(width: 1) }
            }
        }
    }

    private var proposal: some View {
        Button(action: review) {
            VStack(alignment: .leading, spacing: 0) {
                HStack(alignment: .center, spacing: 10) {
                    Image(systemName: "doc.text")
                        .font(.body)
                        .foregroundStyle(ink.accent)
                        .frame(width: 35, height: 36)
                        .background(ink.wash, in: RoundedRectangle(cornerRadius: 9))
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Proposed edit").font(.subheadline.weight(.semibold))
                        Text("textarea.rs")
                            .font(.system(.caption, design: .monospaced))
                            .foregroundStyle(ink.secondary)
                    }
                    Spacer(minLength: 0)
                    Text("+2 / −1")
                        .font(.caption.monospacedDigit().weight(.medium))
                        .foregroundStyle(ink.secondary)
                        .accessibilityLabel("2 additions, 1 deletion")
                }
                .padding(14)
                Rectangle().fill(ink.rule).frame(height: 1)
                HStack {
                    Text("Review changes").font(.subheadline.weight(.semibold))
                    Spacer()
                    Image(systemName: "chevron.right").font(.caption.weight(.semibold))
                }
                .foregroundStyle(ink.accent)
                .padding(.horizontal, 15)
                .frame(minHeight: 45)
            }
            .background(ink.surface, in: RoundedRectangle(cornerRadius: 17))
            .overlay { RoundedRectangle(cornerRadius: 17).strokeBorder(ink.rule) }
            .contentShape(RoundedRectangle(cornerRadius: 17))
        }
        .buttonStyle(QuietPress())
        .accessibilityLabel("Review changes")
        .accessibilityHint("One proposed edit to textarea.rs")
        .accessibilityIdentifier("reviewChanges")
    }

    private var status: String {
        switch turn.phase {
        case .applied: "Changes applied"
        case .declined: "Changes declined"
        default: "Reply stopped"
        }
    }
}
