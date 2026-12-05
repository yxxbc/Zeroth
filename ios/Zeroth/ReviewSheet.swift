// 提供独立的变更预览，只有明确确认才更新模拟状态。
import SwiftUI

struct ReviewSheet: View {
    let ink: Ink
    let decide: (DemoTurn.Phase) -> Void
    let close: () -> Void

    private let lines = [
        Line(number: "127", marker: " ", code: "let start = self.cursor();"),
        Line(number: "128", marker: "−", code: "self.set_cursor(start);"),
        Line(number: "128", marker: "+", code: "let end = self.insert(text);"),
        Line(number: "129", marker: "+", code: "self.set_cursor(end);"),
    ]

    var body: some View {
        VStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    HStack(alignment: .top) {
                        VStack(alignment: .leading, spacing: 7) {
                            Text("Review changes")
                                .font(.system(.largeTitle, design: .serif))
                                .accessibilityAddTraits(.isHeader)
                            Text("One file · Not applied")
                                .font(.subheadline)
                                .foregroundStyle(ink.secondary)
                        }
                        Spacer(minLength: 6)
                        Button(action: close) {
                            Image(systemName: "xmark")
                                .font(.subheadline.weight(.semibold))
                                .foregroundStyle(ink.secondary)
                                .frame(width: 44, height: 44)
                                .background(ink.wash, in: Circle())
                        }
                        .buttonStyle(QuietPress())
                        .accessibilityLabel("Close review")
                        .accessibilityIdentifier("closeReview")
                    }
                    Text("Keep the caret at the end of the inserted text.")
                        .font(.body)
                        .lineSpacing(4)
                        .padding(.top, 27)
                    patch.padding(.top, 24)
                }
                .padding(.horizontal, 24)
                .padding(.top, 28)
                .padding(.bottom, 28)
                .frame(maxWidth: 520)
                .frame(maxWidth: .infinity)
            }
            VStack(spacing: 3) {
                Button { decide(.applied) } label: {
                    SolidAction(title: "Apply changes", ink: ink)
                }
                .buttonStyle(QuietPress())
                .accessibilityIdentifier("applyChanges")

                Button { decide(.declined) } label: {
                    Text("Decline changes")
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(ink.secondary)
                        .frame(maxWidth: .infinity, minHeight: 44)
                }
                .buttonStyle(QuietPress())
                .accessibilityIdentifier("declineChanges")
            }
            .frame(maxWidth: 520)
            .padding(.horizontal, 24)
            .padding(.top, 12)
            .padding(.bottom, 4)
            .frame(maxWidth: .infinity)
            .background(ink.surface)
        }
        .foregroundStyle(ink.text)
        .background(ink.surface.ignoresSafeArea())
    }

    private var patch: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Label("textarea.rs", systemImage: "doc.text")
                Spacer()
                Text("Rust").foregroundStyle(ink.secondary)
            }
            .font(.caption.weight(.semibold))
            .padding(13)
            Rectangle().fill(ink.rule).frame(height: 1)
            ForEach(lines.indices, id: \.self) { index in
                let line = lines[index]
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(line.number)
                        .foregroundStyle(ink.secondary)
                        .accessibilityHidden(true)
                    Text(line.marker)
                        .foregroundStyle(ink.secondary)
                        .accessibilityHidden(true)
                    Text(line.code)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 0)
                }
                .font(.system(.caption, design: .monospaced))
                .padding(.horizontal, 11)
                .padding(.vertical, 8)
                .background(line.marker == "+" ? ink.added : line.marker == "−" ? ink.removed : ink.surface)
                .accessibilityLabel(line.spoken)
            }
        }
        .clipShape(RoundedRectangle(cornerRadius: 14))
        .overlay { RoundedRectangle(cornerRadius: 14).strokeBorder(ink.rule) }
    }

    private struct Line {
        let number: String
        let marker: String
        let code: String

        var spoken: String {
            let action = marker == "+" ? "Added" : marker == "−" ? "Removed" : "Context"
            return "\(action), line \(number): \(code)"
        }
    }
}
