import SwiftUI

enum DeskMode: String, CaseIterable {
    case read = "阅读", live = "实时", edit = "源码"
}

struct TabStrip: View {
    let space: Workspace
    var body: some View {
        ScrollViewReader { proxy in
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 4) {
                    ForEach(space.tabs, id: \.self) { path in
                        HStack(spacing: 0) {
                            Button((path as NSString).lastPathComponent) { space.open(path) }
                                .lineLimit(1).frame(maxWidth: 170).padding(.leading, 10)
                            Button { space.close(path) } label: { Image(systemName: "xmark").frame(width: 40, height: 44) }
                                .accessibilityLabel("关闭 \(path)")
                        }.font(.subheadline).buttonStyle(.plain)
                        .background(space.active == path ? Color.accentColor.opacity(0.13) : Color.clear)
                        .id(path).contextMenu {
                            Button("关闭其他标签") { space.run { try await space.flush(); try await space.load(path); space.tabs = [path]; space.remember() } }
                            Button("关闭全部标签") { space.run { try await space.flush(); space.clear(); space.tabs = []; space.showDocument = false; space.remember() } }
                        }
                    }
                }
            }.onChange(of: space.active, initial: true) { proxy.scrollTo(space.active, anchor: .center) }
        }
    }
}

struct NoteDesk: View {
    @Bindable var space: Workspace
    let present: (VaultSheet) -> Void
    @State private var stats: NoteStats?
    @State private var outputs: [PluginResult] = []
    @State private var issue: String?
    @State private var outline = false
    @State private var exporting = false
    @State private var writing: WritingContext?
    @State private var discard = false
    @State private var focus = false
    @AppStorage("reader.paper") private var paper = Paper.automatic
    private var text: Binding<String> {
        let file = space.file
        return Binding(get: { space.source }, set: { if space.file == file { space.edit($0) } })
    }
    private var analysisID: String { "\(space.revision):\(space.dirty):\(space.extensionRevision):\(space.trusted.hashValue):\(space.active)" }
    var body: some View {
        VStack(spacing: 0) {
            if !focus && space.tabs.count > 1 { TabStrip(space: space); Divider() }
            if let failure = space.failure { recovery(failure) }
            content.id(space.file).frame(maxWidth: .infinity, maxHeight: .infinity)
            if !focus {
                Divider()
                HStack(spacing: 12) {
                    Button { outline = true } label: { Image(systemName: "list.bullet.indent").frame(width: 42, height: 44) }.accessibilityLabel("目录和统计")
                    Picker("模式", selection: Binding(get: { space.mode }, set: { mode in
                        space.editor?.finish(); space.mode = mode
                    })) {
                        ForEach(DeskMode.allCases, id: \.self) { Text($0.rawValue).tag($0) }
                    }.pickerStyle(.segmented)
                    Button {
                        space.editor?.finish()
                        writing = WritingContext(vaultID: space.vault.id, file: space.file,
                                                 source: space.source, selection: space.mode == .read ? nil : space.selection)
                    } label: { Image(systemName: "sparkles").frame(width: 42, height: 44) }.accessibilityLabel("AI 写作")
                }.padding(.horizontal, 8).background(.bar)
                if !outputs.isEmpty {
                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack { ForEach(outputs, id: \.pluginId) { result in
                            if let node = result.statusBar { NodeView(node: node) }
                        } }.padding(.horizontal)
                    }.font(.caption).frame(maxHeight: 44)
                }
            } else { Button("退出专注", systemImage: "arrow.down.right.and.arrow.up.left") { focus = false }.font(.caption).padding(8) }
        }
        .background(space.theme.map { Color(rgba: $0.background) } ?? paper.background)
        .navigationTitle(space.file.deletingPathExtension().lastPathComponent).navigationBarTitleDisplayMode(.inline)
        .toolbar(focus ? .hidden : .visible, for: .navigationBar)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button { space.run { try await space.flush() } } label: {
                    Image(systemName: space.failure != nil ? "exclamationmark.triangle" : space.dirty ? "square.and.arrow.down" : "checkmark.circle")
                }.accessibilityLabel(space.dirty ? "立即保存" : "已保存").keyboardShortcut("s")
            }
            ToolbarItem(placement: .topBarTrailing) { menu }
        }
        .sheet(isPresented: $outline) { details }
        .sheet(item: $writing) { context in WritingAssistant(space: space, context: context) }
        .fileExporter(isPresented: $exporting, document: MarkdownDocument(source: space.source), contentType: MarkdownDocument.type, defaultFilename: space.file.lastPathComponent) { result in
            if case let .failure(error) = result { space.error = error.localizedDescription }
        }
        .task(id: analysisID) { await analyze() }
        .onChange(of: space.active) { outputs = []; stats = nil; issue = nil }
        .onChange(of: space.extensionRevision) { outputs = [] }
        .onChange(of: space.trusted) { outputs = [] }
    }
    @ViewBuilder private var content: some View {
        switch space.mode {
        case .edit:
            VaultEditor(text: text, file: space.file, root: space.root, jumpLine: $space.jump, preview: { space.mode = .read })
                .environment(space)
        case .read:
            VaultReader(source: text, file: space.file, root: space.root, jumpLine: $space.jump, openNote: openLink)
        case .live:
            LivePage(source: text, file: space.file, root: space.root, jumpLine: $space.jump, openNote: openLink)
        }
    }
    private func openLink(_ url: URL) {
        do { space.open(try space.io.paths.relative(url)) } catch { space.error = error.localizedDescription }
    }
    private var menu: some View {
        Menu {
            Button("命令面板", systemImage: "command") { present(.palette) }.keyboardShortcut("p")
            Button("专注模式", systemImage: "viewfinder") { focus = true }
            Button("目录、统计与插件", systemImage: "list.bullet") { outline = true }
            Button(space.pinned.contains(space.active) ? "取消置顶" : "置顶", systemImage: "pin") { space.pin(space.active) }
            Button("阅读设置", systemImage: "textformat.size") { present(.reading) }
            Button("主题与插件", systemImage: "paintpalette") { present(.extensionsList) }
            Button("同步与设备", systemImage: "arrow.triangle.2.circlepath") { present(.sync) }
            Divider()
            Button(space.key == nil ? "导出 Markdown" : "导出明文 Markdown", systemImage: "square.and.arrow.up") { exporting = true }
            ShareLink(item: space.source) { Label("分享明文", systemImage: "paperplane") }
            Button("关闭标签", systemImage: "xmark") { space.close(space.active) }.keyboardShortcut("w")
        } label: { Label("更多", systemImage: "ellipsis.circle") }
    }
    private func recovery(_ message: String) -> some View {
        VStack {
            Text(message).foregroundStyle(.red).font(.caption)
            HStack {
                Button("重试") { space.run { try await space.flush() } }
                Button("另存副本") { space.create(text: space.source, rescue: true) }
                Button("重新载入", role: .destructive) { discard = true }
            }.buttonStyle(.bordered)
        }.padding(6).confirmationDialog("放弃未保存的更改？", isPresented: $discard, titleVisibility: .visible) {
            Button("读取磁盘版本", role: .destructive) { space.run { try await space.load(space.active) } }
        }
    }
    private var details: some View {
        NavigationStack {
            List {
                Text(space.active).font(.caption).textSelection(.enabled)
                if let stats {
                    Text("\(stats.words) 字词 · \(stats.blocks) 块 · 约 \((stats.words + 299) / 300) 分钟")
                    Section("目录") {
                        ForEach(stats.headings.indices, id: \.self) { index in
                            let h = stats.headings[index]
                            Button(h.text) { space.jump = h.line + 1; outline = false }.padding(.leading, CGFloat(max(0, h.level - 1)) * 10)
                        }
                    }
                }
                if let issue { Text(issue).foregroundStyle(.red) }
                ForEach(outputs, id: \.pluginId) { result in
                    if let node = result.panel { Section(result.pluginName) { NodeView(node: node) } }
                }
            }.navigationTitle("文档信息").navigationBarTitleDisplayMode(.inline).toolbar { Button("完成") { outline = false } }
        }.presentationDetents([.medium, .large])
    }
    private func analyze() async {
        do {
            try await Task.sleep(for: .milliseconds(260))
            let snapshot = space.source, hashes = space.trusted, path = space.active, root = space.root, dirty = space.dirty
            let info = try await Task.detached { try MobileAPI.stats(snapshot) }.value
            try Task.checkCancellation(); stats = info
            let results = try await Task.detached { try MobileAPI.plugins(root, hashes: hashes, file: path, source: snapshot, stats: info, dirty: dirty) }.value
            try Task.checkCancellation(); outputs = results; issue = nil
        } catch { if !Task.isCancelled { issue = error.localizedDescription; outputs = [] } }
    }
}

struct CommandPalette: View {
    let space: Workspace
    let present: (VaultSheet) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var query = ""
    private func matches(_ name: String) -> Bool { query.isEmpty || name.localizedStandardContains(query) }
    private func action(_ name: String, _ icon: String, _ work: @escaping () -> Void) -> some View {
        Group { if matches(name) { Button(name, systemImage: icon) { dismiss(); work() } } }
    }
    var body: some View {
        NavigationStack {
            List {
                Section("命令") {
                    action("新建笔记", "square.and.pencil") { space.mode = .edit; space.create() }
                    action("刷新文件库", "arrow.clockwise") { space.run { try await space.refresh(); try await space.extensionsList() } }
                    if !space.active.isEmpty {
                        ForEach(DeskMode.allCases, id: \.self) { mode in
                            action(mode.rawValue, "doc.text") { space.mode = mode; space.showDocument = true }
                        }
                        action("关闭当前标签", "xmark") { space.close(space.active) }
                    }
                    action("同步与设备", "arrow.triangle.2.circlepath") { present(.sync) }
                    action("主题与插件", "paintpalette") { present(.extensionsList) }
                    action("阅读设置", "textformat") { present(.reading) }
                    action("本地保护", "lock") { present(.protection) }
                    action("回收站", "trash") { present(.trash) }
                }
                Section("快速打开") {
                    ForEach(space.notes.filter { matches($0.title) || matches($0.rel) }) { note in
                        Button(note.rel) { dismiss(); space.open(note.rel) }
                    }
                }
            }.searchable(text: $query, prompt: "命令或笔记").navigationTitle("命令面板").navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("取消") { dismiss() } }
        }
    }
}
