// 组合单列会话、输入栏与变更审阅，并保持用户的阅读位置。
import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

struct ConversationView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @FocusState private var composing: Bool
    @AppStorage("prototype.provider") private var provider = PrototypeProvider.openCodeGo
    @AppStorage("prototype.model") private var modelID = "glm-5.3"
    @AppStorage("prototype.appearance") private var appearance = PrototypeAppearance.system
    @AppStorage("live.go.enabled") private var liveEnabled = false
    @AppStorage("live.go.web") private var webEnabled = true
    @State private var go = GoConnection()
    @State private var liveCancellation: LiveCancellation?
    @State private var activeRunID: UUID?
    @State private var checkpoint: LiveCheckpoint?
    @State private var selectedSkill: LiveSkill?
    @State private var liveSetupError: String?
    @State private var activeThreadID = UUID()
    @State private var history: [PrototypeThread] = []
    @State private var drawerOpen = false
    @State private var settingsRoute: PrototypeSettingsRoute?
    @State private var turns: [DemoTurn] = Self.seedTurns()
    @State private var draft = ""
    @State private var attachments: [DraftAttachment] = []
    @State private var photos: [PhotosPickerItem] = []
    @State private var pickingPhotos = false
    @State private var pickingFiles = false
    @State private var importError: String?
    @State private var attachmentImport: Task<Void, Never>?
    @State private var importID: UUID?
    @State private var run: Task<Void, Never>?
    @State private var reviewing: DemoTurn?
    @State private var position = ScrollPosition(edge: .bottom)
    @State private var nearBottom = true
    @State private var followsReply = true
    @State private var fingerScrolling = false

    private var ink: Ink { Ink(dark: (appearance.scheme ?? colorScheme) == .dark) }
    private var activeThread: PrototypeThread {
        PrototypeThread(id: activeThreadID, turns: turns, draft: draft, attachments: attachments,
                        checkpoint: checkpoint, skill: selectedSkill)
    }
    private var hasActiveContent: Bool {
        !turns.isEmpty || !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !attachments.isEmpty
    }
    private var conversations: [ConversationSummary] {
        (hasActiveContent ? [activeThread.summary] : []) + history.map(\.summary)
    }
    private var isRunning: Bool { run != nil }
    private var wantsLive: Bool {
        liveEnabled && !ProcessInfo.processInfo.arguments.contains("--disable-live-network")
    }
    private var ready: Bool { !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !attachments.isEmpty }

    var body: some View {
        VStack(spacing: 0) {
            header
            Rectangle().fill(ink.rule).frame(height: 1)
            transcript
        }
        .background(ink.paper.ignoresSafeArea())
        .foregroundStyle(ink.text)
        .tint(ink.accent)
        .safeAreaInset(edge: .bottom, spacing: 0) { composer }
        .accessibilityHidden(drawerOpen)
        .overlay(alignment: .leading) {
            if drawerOpen { drawerLayer }
        }
        .preferredColorScheme(appearance.scheme)
        .sheet(item: $settingsRoute) { route in
            PrototypeSettings(route: route, provider: $provider, modelID: $modelID, appearance: $appearance,
                              liveEnabled: $liveEnabled, webEnabled: $webEnabled, go: go)
        }
        .task { go.refreshKeyState() }
        .onChange(of: liveEnabled) { _, enabled in
            if !enabled, liveCancellation != nil { stop() }
        }
        .onChange(of: webEnabled) { _, enabled in
            if !enabled, liveCancellation != nil { stop() }
        }
        .alert("OpenCode Go", isPresented: Binding(
            get: { liveSetupError != nil }, set: { if !$0 { liveSetupError = nil } }
        )) {
            Button("OK", role: .cancel) {}
        } message: { Text(liveSetupError ?? "") }
        .photosPicker(isPresented: $pickingPhotos, selection: $photos,
                      maxSelectionCount: max(1, DraftAttachment.limit - attachments.count),
                      matching: .images, preferredItemEncoding: .current)
        .onChange(of: photos) { _, selection in
            if !selection.isEmpty {
                photos = []
                importPhotos(selection)
            }
        }
        .fileImporter(isPresented: $pickingFiles, allowedContentTypes: [.item],
                      allowsMultipleSelection: true, onCompletion: importFiles)
        .alert("Could not add attachment", isPresented: Binding(
            get: { importError != nil }, set: { if !$0 { importError = nil } }
        )) { Button("OK", role: .cancel) {} } message: { Text(importError ?? "") }
        .sheet(item: $reviewing) { turn in
            ReviewSheet(ink: ink) { decision in
                if let index = turns.firstIndex(where: { $0.id == turn.id }) {
                    turns[index].phase = decision
                }
                reviewing = nil
            } close: {
                reviewing = nil
            }
            .presentationDetents([.fraction(0.68), .large])
            .presentationDragIndicator(.visible)
            .presentationBackground(ink.surface)
        }
    }

    private var header: some View {
        HStack(spacing: 10) {
            Button { setDrawer(true) } label: {
                Image(systemName: "sidebar.left")
                    .font(.system(size: 20, weight: .regular))
                    .foregroundStyle(ink.secondary)
                    .frame(width: 44, height: 44)
                    .contentShape(Rectangle())
            }
            .buttonStyle(QuietPress())
            .accessibilityLabel("Open conversations")
            .accessibilityIdentifier("openDrawer")

            VStack(alignment: .leading, spacing: 2) {
                Text("Zeroth")
                    .font(.system(.title2, design: .serif, weight: .semibold))
                    .accessibilityAddTraits(.isHeader)
                Button { presentSettings(.models) } label: {
                    HStack(spacing: 4) {
                        Text(provider.title).lineLimit(1)
                        Image(systemName: "chevron.down").font(.caption2.weight(.semibold))
                    }
                    .font(.caption)
                    .foregroundStyle(ink.secondary)
                }
                .buttonStyle(QuietPress())
                .accessibilityLabel("Models, \(provider.title)")
                .accessibilityIdentifier("headerModel")
            }

            Spacer(minLength: 8)
            if hasActiveContent {
                Button(action: startConversation) {
                    Image(systemName: "square.and.pencil")
                        .font(.system(size: 18, weight: .medium))
                        .foregroundStyle(ink.secondary)
                        .frame(width: 44, height: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(QuietPress())
                .accessibilityLabel("New conversation")
            }
        }
        .padding(.horizontal, 12)
        .frame(minHeight: 62)
    }

    private var drawerLayer: some View {
        GeometryReader { geometry in
            ZStack(alignment: .leading) {
                Button { setDrawer(false) } label: {
                    Color.black.opacity(ink.dark ? 0.59 : 0.22)
                        .ignoresSafeArea(.container)
                }
                .buttonStyle(.plain)
                .accessibilityHidden(true)
                .transition(.opacity)
                ConversationDrawer(ink: ink, conversations: conversations, selectedID: activeThreadID,
                                   provider: provider, create: startConversation, select: selectConversation,
                                   close: { setDrawer(false) }, settings: { presentSettings(.overview) })
                    .frame(width: min(332, max(240, geometry.size.width - 58)))
                    .transition(.move(edge: .leading))
            }
        }
    }

    private var transcript: some View {
        ScrollView {
            Group {
                if turns.isEmpty {
                    introduction
                } else {
                    LazyVStack(spacing: 36) {
                        ForEach($turns) { $turn in
                            TurnView(turn: $turn, ink: ink) { reviewing = turn }
                        }
                    }
                    .padding(.top, 25)
                    .padding(.bottom, 30)
                }
            }
            .frame(maxWidth: 520)
            .padding(.horizontal, 24)
            .frame(maxWidth: .infinity)
        }
        .defaultScrollAnchor(.top, for: .alignment)
        .scrollPosition($position)
        .scrollDismissesKeyboard(.interactively)
        .onScrollPhaseChange { _, phase in
            fingerScrolling = phase == .tracking || phase == .interacting || phase == .decelerating
            if phase == .idle && nearBottom { followsReply = true }
        }
        .onScrollGeometryChange(for: Bool.self) { geometry in
            geometry.contentSize.height - geometry.visibleRect.maxY < 44
        } action: { _, isNear in
            nearBottom = isNear
            if fingerScrolling { followsReply = isNear }
        }
        .overlay(alignment: .bottomTrailing) {
            if !nearBottom && !followsReply {
                Button {
                    followsReply = true
                    if reduceMotion { position.scrollTo(edge: .bottom) }
                    else { withAnimation(.snappy) { position.scrollTo(edge: .bottom) } }
                } label: {
                    Image(systemName: "arrow.down")
                        .font(.body.weight(.semibold))
                        .frame(width: 44, height: 44)
                        .background(ink.surface, in: Circle())
                        .overlay { Circle().strokeBorder(ink.rule) }
                }
                .buttonStyle(QuietPress())
                .accessibilityLabel("Scroll to latest")
                .padding(16)
            }
        }
    }

    private var introduction: some View {
        VStack(alignment: .leading, spacing: 0) {
            OrbitMark(ink: ink, size: 58)
                .padding(.bottom, 23)
            Text("What are you\nworking on?")
                .accessibilityIdentifier("conversationEmpty")
                .font(.system(.largeTitle, design: .serif))
                .lineSpacing(2)
                .accessibilityAddTraits(.isHeader)
            Text("Ask about code, trace a bug, or review a change before it touches a file.")
                .font(.body)
                .foregroundStyle(ink.secondary)
                .lineSpacing(4)
                .padding(.top, 13)
            Button {
                draft = DemoTurn.samplePrompt
                composing = true
            } label: {
                HStack(spacing: 12) {
                    Image(systemName: "arrow.turn.down.right")
                        .foregroundStyle(ink.accent)
                        .accessibilityHidden(true)
                    Text(DemoTurn.samplePrompt)
                    Spacer(minLength: 0)
                }
                .font(.subheadline.weight(.medium))
                .frame(minHeight: 48)
                .padding(.horizontal, 13)
                .background(ink.surface, in: RoundedRectangle(cornerRadius: 12))
                .overlay { RoundedRectangle(cornerRadius: 12).strokeBorder(ink.rule) }
            }
            .buttonStyle(QuietPress())
            .padding(.top, 31)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.top, 69)
        .padding(.bottom, 29)
    }

    private var composer: some View {
        VStack(alignment: .leading, spacing: 8) {
            AttachmentStrip(attachments: attachments, ink: ink, remove: removeDraft)
            HStack(alignment: .bottom, spacing: 8) {
                Menu {
                    Button("Photo Library", systemImage: "photo.on.rectangle") { pickingPhotos = true }
                    Button("Browse Files", systemImage: "folder") { pickingFiles = true }
                } label: {
                    Image(systemName: "plus")
                        .font(.system(size: 17, weight: .medium))
                        .foregroundStyle(ink.accent)
                        .frame(width: 44, height: 44)
                        .background(ink.wash, in: Circle())
                }
                .accessibilityLabel("Add attachment")
                .accessibilityIdentifier("addAttachment")
                .disabled(attachmentImport != nil || attachments.count >= DraftAttachment.limit)
                TextField(
                    "Message Zeroth",
                    text: $draft,
                    prompt: Text("Message Zeroth").foregroundStyle(ink.secondary),
                    axis: .vertical
                )
                    .lineLimit(1...5)
                    .font(.body)
                    .focused($composing)
                    .frame(minHeight: 44)
                    .accessibilityIdentifier("composer")
                Button(action: isRunning ? stop : send) {
                    Image(systemName: isRunning ? "stop.fill" : "arrow.up")
                        .font(.system(size: 16, weight: .semibold))
                        .frame(width: 44, height: 44)
                        .foregroundStyle(isRunning || ready ? ink.buttonText : ink.secondary)
                        .background(isRunning || ready ? ink.accent : ink.wash, in: Circle())
                }
                .buttonStyle(QuietPress())
                .disabled(!isRunning && (!ready || attachmentImport != nil))
                .accessibilityLabel(isRunning ? "Stop reply" : "Send message")
                .accessibilityIdentifier(isRunning ? "stopReply" : "sendPrompt")
            }
            .padding(6)
            .background(ink.surface, in: RoundedRectangle(cornerRadius: 23))
            .overlay {
                RoundedRectangle(cornerRadius: 23).strokeBorder(composing ? ink.accent : ink.rule)
                    .allowsHitTesting(false)
            }
            if !composing || selectedSkill != nil { composerStatus }
        }
        .frame(maxWidth: 520)
        .padding(.horizontal, 16)
        .padding(.top, 8)
        .padding(.bottom, 4)
        .frame(maxWidth: .infinity)
        .background(ink.paper)
    }

    private var composerStatus: some View {
        HStack(spacing: 8) {
            if let selectedSkill {
                Button { self.selectedSkill = nil } label: {
                    Label(selectedSkill == .zerothProject ? "zeroth-project" : "frontend-design", systemImage: "xmark.circle")
                        .foregroundStyle(ink.accent)
                        .lineLimit(1)
                }
                .buttonStyle(QuietPress())
                .accessibilityLabel("Remove skill")
                .accessibilityIdentifier("removeSkill")
            } else {
                Menu {
                    Button("zeroth-project") { selectedSkill = .zerothProject }
                    Button("frontend-design") { selectedSkill = .frontendDesign }
                } label: {
                    Label("Skills", systemImage: "sparkle")
                }
                .accessibilityLabel("Choose skill")
                .accessibilityIdentifier("chooseSkill")
            }
            Spacer(minLength: 8)
            Label(wantsLive ? provider.title : "Simulated replies", systemImage: wantsLive ? "network" : "iphone")
                .lineLimit(1)
        }
        .font(.caption)
        .foregroundStyle(ink.secondary)
        .padding(.horizontal, 9)
    }

    private func send() {
        let prompt = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard ready, !isRunning, attachmentImport == nil else { return }
        if wantsLive {
            sendLive(prompt: prompt)
            return
        }
        let turn = DemoTurn(prompt: prompt, attachments: attachments)
        draft = ""
        attachments = []
        selectedSkill = nil
        composing = false
        followsReply = true
        turns.append(turn)
        moveToLatest()

        run = Task { @MainActor in
            do {
                try await Task.sleep(for: .milliseconds(360))
                guard let index = turns.firstIndex(where: { $0.id == turn.id }) else { return }
                turns[index].phase = .streaming
                let words = DemoTurn.responseText.split(separator: " ")
                for start in stride(from: 0, to: words.count, by: 2) {
                    try await Task.sleep(for: .milliseconds(96))
                    turns[index].response = words.prefix(start + 2).joined(separator: " ")
                    moveToLatest()
                }
                turns[index].phase = .review
                run = nil
                moveToLatest()
            } catch {
                // 取消和清空由触发操作收尾，旧任务不得覆盖新的回合。
            }
        }
    }

    private func sendLive(prompt: String) {
        guard provider == .openCodeGo else {
            liveSetupError = "Live replies are available for OpenCode Go only."
            return
        }
        guard go.hasKey, !go.models.isEmpty else {
            presentSettings(.goConnection)
            return
        }
        guard let model = go.models.first(where: { $0.id == modelID }) else {
            presentSettings(.models)
            return
        }
        let apiKey: String
        do { apiKey = try go.credentials() }
        catch {
            liveSetupError = goFailureMessage(error)
            return
        }

        // 只发送完成的真实回合；摘要边界计数采用同一序列。
        let history = turns.filter { $0.live && $0.phase == .complete }.map {
            GoRecordedTurn(prompt: $0.prompt, attachments: $0.attachments, answer: $0.response)
        }
        let previousCheckpoint = checkpoint
        let options = model.options(key: apiKey, session: activeThreadID, webEnabled: webEnabled)
        let skill = selectedSkill
        let turn = DemoTurn(prompt: prompt, attachments: attachments, phase: .streaming, live: true)
        let id = turn.id
        let cancellation = LiveCancellation()
        liveCancellation = cancellation
        activeRunID = id
        turns.append(turn)
        draft = ""
        attachments = []
        selectedSkill = nil
        composing = false
        followsReply = true
        moveToLatest()

        run = Task { @MainActor in
            do {
                let updates = GoLiveStream.updates(options: options, history: history,
                    checkpoint: previousCheckpoint, prompt: turn.prompt,
                    attachments: turn.attachments, skill: skill, cancellation: cancellation)
                for try await update in updates {
                    guard activeRunID == id, !Task.isCancelled,
                          let index = turns.firstIndex(where: { $0.id == id }) else { return }
                    switch update {
                    case .text(let text):
                        turns[index].response = text
                        turns[index].webAction = nil
                    case .webAction(let action):
                        turns[index].webAction = action
                    case .complete(let result):
                        turns[index].response = result.text
                        turns[index].webAction = nil
                        turns[index].webCalls = result.webCalls
                        turns[index].phase = .complete
                        if let next = result.checkpoint {
                            checkpoint = next
                            turns[index].compacted = true
                        }
                    }
                    moveToLatest()
                }
            } catch {
                guard activeRunID == id, !Task.isCancelled,
                      let index = turns.firstIndex(where: { $0.id == id }) else { return }
                turns[index].phase = .failed
                turns[index].webAction = nil
                turns[index].failure = goFailureMessage(error)
                if draft.isEmpty, attachments.isEmpty, attachmentImport == nil {
                    draft = turn.prompt
                    attachments = turn.attachments
                    selectedSkill = skill
                }
                moveToLatest()
            }
            if activeRunID == id {
                activeRunID = nil
                liveCancellation = nil
                run = nil
            }
        }
    }

    private func moveToLatest() {
        if followsReply && !fingerScrolling { position.scrollTo(edge: .bottom) }
    }

    private func stop() {
        guard let run else { return }
        liveCancellation?.cancel()
        liveCancellation = nil
        activeRunID = nil
        run.cancel()
        self.run = nil
        if let last = turns.indices.last {
            turns[last].phase = .stopped
            turns[last].webAction = nil
        }
    }

    private func setDrawer(_ open: Bool) {
        if open { composing = false }
        if reduceMotion {
            drawerOpen = open
        } else {
            withAnimation(.easeOut(duration: 0.22)) { drawerOpen = open }
        }
    }

    private func presentSettings(_ route: PrototypeSettingsRoute) {
        composing = false
        setDrawer(false)
        settingsRoute = route
    }

    private func archiveConversation() {
        stop()
        attachmentImport?.cancel()
        attachmentImport = nil
        importID = nil
        if hasActiveContent { history.insert(activeThread, at: 0) }
        composing = false
        reviewing = nil
        followsReply = true
        nearBottom = true
        position = ScrollPosition(edge: .bottom)
    }

    private func startConversation() {
        setDrawer(false)
        guard hasActiveContent else { return }
        archiveConversation()
        activeThreadID = UUID()
        turns = []
        draft = ""
        attachments = []
        checkpoint = nil
        selectedSkill = nil
    }

    private func selectConversation(_ id: UUID) {
        setDrawer(false)
        guard id != activeThreadID,
              let index = history.firstIndex(where: { $0.id == id }) else { return }
        let thread = history.remove(at: index)
        archiveConversation()
        activeThreadID = thread.id
        turns = thread.turns
        draft = thread.draft
        attachments = thread.attachments
        checkpoint = thread.checkpoint
        selectedSkill = thread.skill
    }

    private func removeDraft(_ attachment: DraftAttachment) {
        attachments.removeAll { $0.id == attachment.id }
        attachment.remove()
    }

    private func importFiles(_ result: Result<[URL], Error>) {
        switch result {
        case .failure(let error):
            importError = error.localizedDescription
        case .success(let urls):
            receiveAttachments(Array(urls.prefix(DraftAttachment.limit - attachments.count))) { url in
                try await Task.detached(priority: .utility) { try DraftAttachment.copy(url) }.value
            }
        }
    }

    private func importPhotos(_ items: [PhotosPickerItem]) {
        receiveAttachments(Array(items.prefix(DraftAttachment.limit - attachments.count))) { item in
            guard let picked = try await item.loadTransferable(type: PickedPhoto.self) else {
                throw DraftAttachment.ImportError.unavailable
            }
            return picked.attachment
        }
    }

    private func receiveAttachments<Item>(
        _ items: [Item], load: @escaping (Item) async throws -> DraftAttachment
    ) {
        guard !items.isEmpty, attachmentImport == nil else { return }
        let id = UUID()
        importID = id
        attachmentImport = Task { @MainActor in
            for item in items where !Task.isCancelled {
                do {
                    let attachment = try await load(item)
                    if Task.isCancelled { attachment.remove() }
                    else { attachments.append(attachment) }
                } catch {
                    if !Task.isCancelled { importError = error.localizedDescription }
                }
            }
            if importID == id {
                attachmentImport = nil
                importID = nil
            }
        }
    }

    private static func seedTurns() -> [DemoTurn] {
        let arguments = ProcessInfo.processInfo.arguments
        if arguments.contains("--preview-markdown") { return [.markdownPreview()] }
        if arguments.contains("--preview-long") { return DemoTurn.longPreview() }
        if arguments.contains("--preview-review") || arguments.contains("--preview-navigation") {
            return [.preview(.review)]
        }
        return []
    }
}
