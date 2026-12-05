// 定义原型的明暗色板、品牌标记和公共控件。
import SwiftUI

struct Ink {
    let dark: Bool

    var paper: Color { pair(0xF7F6F2, 0x171D20) }
    var surface: Color { pair(0xFCFBF8, 0x20282C) }
    var wash: Color { pair(0xEBEFEA, 0x253335) }
    var text: Color { pair(0x202829, 0xE7EDE8) }
    var secondary: Color { pair(0x546364, 0xACBBB9) }
    var rule: Color { pair(0xE1E3DD, 0x384549) }
    var accent: Color { pair(0x005C62, 0x9BDBDA) }
    var buttonText: Color { pair(0xFFFFFF, 0x172629) }
    var added: Color { pair(0xE0EDE5, 0x233D32) }
    var removed: Color { pair(0xF3E5E1, 0x402C2D) }

    private func pair(_ light: UInt32, _ dark: UInt32) -> Color {
        let hex = self.dark ? dark : light
        return Color(
            red: Double(hex >> 16) / 255,
            green: Double((hex >> 8) & 255) / 255,
            blue: Double(hex & 255) / 255
        )
    }
}

struct OrbitMark: View {
    let ink: Ink
    var size: CGFloat = 32

    var body: some View {
        ZStack(alignment: .topTrailing) {
            Circle().strokeBorder(ink.rule, lineWidth: 1)
            Ellipse()
                .strokeBorder(ink.accent, lineWidth: size * 0.036)
                .frame(width: size * 0.72, height: size * 0.39)
                .rotationEffect(.degrees(-34))
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            Circle()
                .fill(ink.accent)
                .frame(width: size * 0.121)
                .offset(x: -size * 0.24, y: size * 0.20)
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}

struct QuietPress: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.opacity(configuration.isPressed ? 0.62 : 1)
    }
}

struct SolidAction: View {
    let title: String
    let ink: Ink

    var body: some View {
        Text(title)
            .font(.subheadline.weight(.semibold))
            .frame(maxWidth: .infinity, minHeight: 48)
            .foregroundStyle(ink.buttonText)
            .background(ink.accent, in: RoundedRectangle(cornerRadius: 15))
    }
}
