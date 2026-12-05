// 提供外观、模型以及显式启用 Go 实时对话的设置。
import SwiftUI

struct PrototypeSettings: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.dismiss) private var dismiss
    @Binding var provider: PrototypeProvider
    @Binding var modelID: String
    @Binding var appearance: PrototypeAppearance
    @Binding var liveEnabled: Bool
    @Binding var webEnabled: Bool
    let go: GoConnection
    @State private var keyDraft = ""
    @State private var connectionError: String?
    @State private var path: [PrototypeSettingsRoute]

    init(route: PrototypeSettingsRoute, provider: Binding<PrototypeProvider>,
         modelID: Binding<String>, appearance: Binding<PrototypeAppearance>,
         liveEnabled: Binding<Bool>, webEnabled: Binding<Bool>, go: GoConnection) {
        _provider = provider
        _modelID = modelID
        _appearance = appearance
        _liveEnabled = liveEnabled
        _webEnabled = webEnabled
        self.go = go
        _path = State(initialValue: route == .overview ? [] : route == .models ? [.models] : [.models, .goConnection])
    }

    private var ink: Ink { Ink(dark: (appearance.scheme ?? colorScheme) == .dark) }
    private var modelName: String? {
        if provider == .openCodeGo, let model = go.models.first(where: { $0.id == modelID }) { return model.title }
        return provider.sampleModels.first { $0.id == modelID }?.title
    }

    var body: some View {
        NavigationStack(path: $path) {
            overview
                .navigationDestination(for: PrototypeSettingsRoute.self) { route in
                    switch route {
                    case .overview: overview
                    case .models: models
                    case .goConnection: goSettings
                    }
                }
        }
        .tint(ink.accent)
        .preferredColorScheme(appearance.scheme)
    }

    private var overview: some View {
        page("Settings", subtitle: "Make Zeroth yours.") {
            section("Models") {
                Button { path.append(.models) } label: {
                    row(symbol: provider.symbol, title: provider.title,
                        subtitle: modelName ?? "Provider and model", accessory: "chevron.right")
                }
                .buttonStyle(QuietPress())
                .accessibilityIdentifier("providerSettings")
            }

            section("Appearance") {
                HStack(spacing: 3) {
                    ForEach(PrototypeAppearance.allCases) { option in
                        Button {
                            appearance = option
                        } label: {
                            Text(option.title)
                                .font(.subheadline.weight(appearance == option ? .semibold : .medium))
                                .frame(maxWidth: .infinity, minHeight: 44)
                                .foregroundStyle(appearance == option ? ink.accent : ink.secondary)
                                .background(appearance == option ? ink.surface : .clear,
                                            in: RoundedRectangle(cornerRadius: 8))
                        }
                        .buttonStyle(QuietPress())
                        .accessibilityAddTraits(appearance == option ? .isSelected : [])
                        .accessibilityIdentifier("appearance-\(option.rawValue)")
                    }
                }
                .padding(4)
                .background(ink.wash, in: RoundedRectangle(cornerRadius: 12))
            }

            VStack(alignment: .leading, spacing: 7) {
                Text("About this prototype").font(.system(.title3, design: .serif, weight: .semibold))
                Text("Settings stay on this device. You can try simulated replies or enable live replies from OpenCode Go.")
                    .font(.subheadline)
                    .foregroundStyle(ink.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .padding(.top, 5)
        }
    }

    private var models: some View {
        page("Models", subtitle: "Choose a provider for your conversations.") {
            section("Providers") {
                ForEach(PrototypeProvider.allCases) { candidate in
                    Button {
                        guard provider != candidate else { return }
                        provider = candidate
                        modelID = candidate.sampleModels.first?.id ?? ""
                    } label: {
                        row(symbol: candidate.symbol, title: candidate.title, subtitle: candidate.caption,
                            accessory: provider == candidate ? "checkmark" : nil)
                    }
                    .buttonStyle(QuietPress())
                    .accessibilityValue(provider == candidate ? "Selected" : "Not selected")
                    .accessibilityIdentifier("provider-\(candidate.rawValue)")
                    if candidate != PrototypeProvider.allCases.last { Divider().padding(.leading, 45) }
                }
            }

            if provider == .openCodeGo {
                section("Connection") {
                    Button { path.append(.goConnection) } label: {
                        row(symbol: "key.horizontal", title: "OpenCode Go setup",
                            subtitle: go.hasKey ? "Key stored on this device" : "Add an API key",
                            accessory: "chevron.right")
                    }
                    .buttonStyle(QuietPress())
                    .accessibilityIdentifier("goConnectionSettings")
                }
            }

            section("Model") {
                if provider == .openCodeGo && !go.models.isEmpty {
                    ForEach(go.models) { model in
                        Button { modelID = model.id } label: {
                            row(symbol: "cube", title: model.title, subtitle: nil,
                                accessory: modelID == model.id ? "checkmark" : nil)
                        }
                        .buttonStyle(QuietPress())
                        .accessibilityAddTraits(modelID == model.id ? .isSelected : [])
                    }
                } else {
                    Text(provider == .openCodeGo ? "Load the live model catalog in OpenCode Go setup." : "This provider is not connected in this build.")
                        .font(.subheadline)
                        .foregroundStyle(ink.secondary)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(14)
                }
            }
        }
    }

    private var goSettings: some View {
        page("OpenCode Go", subtitle: "Reply through an existing OpenCode Go subscription.") {
            section("API key") {
                VStack(alignment: .leading, spacing: 10) {
                    SecureField(go.hasKey ? "Replace API key" : "OpenCode Go API key", text: $keyDraft)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .privacySensitive()
                        .accessibilityIdentifier("goKeyEntry")
                        .padding(.horizontal, 11)
                        .frame(minHeight: 44)
                        .background(ink.wash, in: RoundedRectangle(cornerRadius: 9))
                    HStack {
                        Button("Save key") { saveKey() }
                            .fontWeight(.semibold)
                            .disabled(keyDraft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                            .accessibilityIdentifier("goSaveKey")
                        Spacer()
                        if go.hasKey {
                            Button("Remove key", role: .destructive) {
                                do {
                                    try go.remove()
                                    liveEnabled = false
                                    connectionError = nil
                                } catch { connectionError = goFailureMessage(error) }
                            }
                        }
                    }
                    .font(.subheadline)
                    .frame(minHeight: 36)
                }
                .padding(13)
            }

            section("Live replies") {
                VStack(alignment: .leading, spacing: 10) {
                    Toggle("Enable live replies", isOn: $liveEnabled)
                        .disabled(!go.hasKey)
                        .accessibilityIdentifier("goEnableLive")
                    Divider()
                    Toggle("Web access", isOn: $webEnabled)
                        .accessibilityIdentifier("goEnableWeb")
                    Divider()
                    Button {
                        Task { await refreshModels() }
                    } label: {
                        HStack {
                            Text("Load Go models")
                            Spacer()
                            if go.loading { ProgressView().controlSize(.small) }
                            else if !go.models.isEmpty {
                                Text("\(go.models.count) available").foregroundStyle(ink.secondary)
                            }
                        }
                        .font(.subheadline)
                        .frame(minHeight: 40)
                    }
                    .disabled(!go.hasKey || go.loading)
                    .accessibilityIdentifier("goRefreshModels")
                }
                .padding(.horizontal, 13)
                .padding(.vertical, 9)
            }
            if let connectionError {
                Text(connectionError)
                    .font(.footnote)
                    .foregroundStyle(ink.text)
                    .accessibilityIdentifier("goSetupError")
            }
            Text("The key stays in the device Keychain. Live messages share relevant conversation history and selected attachments with OpenCode Go. With web access on, compatible models can send public search queries or read public pages.")
                .font(.footnote)
                .foregroundStyle(ink.secondary)
        }
        .onDisappear { keyDraft = "" }
    }

    private func saveKey() {
        do {
            try go.save(keyDraft)
            keyDraft = ""
            connectionError = nil
        } catch { connectionError = goFailureMessage(error) }
    }

    private func refreshModels() async {
        do {
            connectionError = nil
            try await go.refreshModels()
            if !go.models.contains(where: { $0.id == modelID }), let first = go.models.first {
                modelID = first.id
            }
        } catch is CancellationError {
            return
        } catch { connectionError = goFailureMessage(error) }
    }

    private func page<Content: View>(_ title: String, subtitle: String, @ViewBuilder content: () -> Content) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 25) {
                VStack(alignment: .leading, spacing: 7) {
                    Text(title)
                        .font(.system(.largeTitle, design: .serif, weight: .semibold))
                        .accessibilityAddTraits(.isHeader)
                    Text(subtitle)
                        .font(.subheadline)
                        .foregroundStyle(ink.secondary)
                }
                content()
            }
            .padding(.horizontal, 24)
            .padding(.top, 11)
            .padding(.bottom, 30)
            .frame(maxWidth: 520)
            .frame(maxWidth: .infinity)
        }
        .foregroundStyle(ink.text)
        .background(ink.paper.ignoresSafeArea())
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button("Done") { dismiss() }
                    .fontWeight(.semibold)
                    .accessibilityIdentifier("settingsDone")
            }
        }
    }

    private func section<Content: View>(_ title: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(title)
                .font(.system(.title3, design: .serif, weight: .semibold))
                .accessibilityAddTraits(.isHeader)
            VStack(spacing: 0, content: content)
                .background(ink.surface, in: RoundedRectangle(cornerRadius: 13))
                .overlay { RoundedRectangle(cornerRadius: 13).strokeBorder(ink.rule).allowsHitTesting(false) }
        }
    }

    private func row(symbol: String, title: String, subtitle: String?, accessory: String?) -> some View {
        HStack(spacing: 11) {
            Image(systemName: symbol)
                .font(.subheadline.weight(.medium))
                .foregroundStyle(ink.accent)
                .frame(width: 22)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 4) {
                Text(title).font(.subheadline.weight(.semibold))
                if let subtitle {
                    Text(subtitle)
                        .font(.caption)
                        .foregroundStyle(ink.secondary)
                }
            }
            Spacer(minLength: 10)
            if let accessory {
                Image(systemName: accessory)
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(accessory == "checkmark" ? ink.accent : ink.secondary)
                    .accessibilityHidden(true)
            }
        }
        .padding(.horizontal, 13)
        .padding(.vertical, 9)
        .frame(minHeight: 48)
        .contentShape(Rectangle())
    }
}
