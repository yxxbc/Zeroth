// 定义原型供应商与外观偏好，不读取密钥或发起模型请求。
import SwiftUI

enum PrototypeProvider: String, CaseIterable, Identifiable {
    case openCodeGo
    case openAI
    case anthropic
    case compatible

    var id: String { rawValue }

    var title: String {
        switch self {
        case .openCodeGo: "OpenCode Go"
        case .openAI: "OpenAI"
        case .anthropic: "Anthropic"
        case .compatible: "OpenAI-compatible"
        }
    }

    var caption: String {
        switch self {
        case .openCodeGo: "Subscription provider"
        case .openAI: "OpenAI API"
        case .anthropic: "Anthropic API"
        case .compatible: "Custom API endpoint"
        }
    }

    var symbol: String {
        switch self {
        case .openCodeGo: "chevron.left.forwardslash.chevron.right"
        case .openAI: "circle.hexagongrid"
        case .anthropic: "asterisk"
        case .compatible: "point.3.connected.trianglepath.dotted"
        }
    }

    struct Model: Identifiable {
        let id: String
        let title: String
    }

    var sampleModels: [Model] {
        switch self {
        case .openCodeGo:
            [Model(id: "glm-5.3", title: "GLM-5.3"),
             Model(id: "kimi-k3", title: "Kimi K3"),
             Model(id: "deepseek-v4-pro", title: "DeepSeek V4 Pro")]
        default: []
        }
    }
}

enum PrototypeAppearance: String, CaseIterable, Identifiable {
    case system, light, dark

    var id: String { rawValue }
    var title: String { rawValue.capitalized }
    var scheme: ColorScheme? {
        switch self {
        case .system: nil
        case .light: .light
        case .dark: .dark
        }
    }
}

enum PrototypeSettingsRoute: String, Identifiable {
    case overview, models, goConnection
    var id: String { rawValue }
}
