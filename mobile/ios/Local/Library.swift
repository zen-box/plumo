import SwiftUI
import UniformTypeIdentifiers

enum VaultSheet: String, Identifiable {
    case sync, reading, extensionsList, protection, trash, ai, palette, legacy
    var id: String { rawValue }
}

struct Library: View {
    @Bindable var space: Workspace
    @State private var folder: String?
    @State private var query = ""
    @State private var hits: [PlumoSearchHit] = []
    @State private var searching = false
    @State private var picking = false
    @State private var importing = false
    @State private var naming = false
    @State private var name = ""
    @State private var target = ""
    @State private var isFolder = false
    @State private var removing = false
    @State private var sheet: VaultSheet?
    @State private var nextSheet: VaultSheet?
    @State private var syncPresented = false
    @AppStorage("library.sort") private var alphabetical = false
    @Environment(\.scenePhase) private var phase

    private var filtered: [PlumoNote] {
        space.notes.filter { note in
            guard let folder else { return true }
            return (note.rel as NSString).deletingLastPathComponent == folder
        }.sorted { a,b in
            if space.pinned.contains(a.rel) != space.pinned.contains(b.rel) { return space.pinned.contains(a.rel) }
            if alphabetical || a.modifiedMs == b.modifiedMs { return a.title.localizedStandardCompare(b.title) == .orderedAscending }
            return a.modifiedMs > b.modifiedMs
        }
    }

    var body: some View {
        NavigationStack {
            Group {
                if space.locked { UnlockVault(space: space) }
                else { browser }
            }
            .navigationTitle(space.vault.name)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) { vaultMenu }
                if !space.locked {
                    ToolbarItem(placement: .topBarTrailing) { settings }
                    ToolbarItemGroup(placement: .bottomBar) {
                        folderMenu
                        Spacer()
                        Text("\(filtered.count) 篇").font(.caption).foregroundStyle(.secondary)
                        Spacer()
                        Button { newNote() } label: { Label("新建笔记", systemImage: "square.and.pencil") }.keyboardShortcut("n")
                    }
                }
            }
            .navigationDestination(isPresented: $space.showDocument) {
                if !space.locked && !space.active.isEmpty {
                    NoteDesk(space: space, present: present)
                }
            }
        }
        .disabled(space.busy)
        .overlay { if space.busy { ProgressView().padding().background(.regularMaterial, in: Circle()) } }
        .sheet(item: $sheet, onDismiss: afterSheet) { item in
            switch item {
            case .sync: SyncSettings(root: space.root, vaultID: space.vault.id, localKeyB64: space.key)
            case .reading: ReadingSettings()
            case .extensionsList: ExtensionSettings(space: space)
            case .protection: ProtectionSettings(space: space)
            case .trash: BinView(space: space)
            case .ai: WritingAssistant(space: space, selection: nil)
            case .palette: CommandPalette(space: space) { nextSheet = $0 }
            case .legacy: LegacyImportView(space: space)
            }
        }
        .fileImporter(isPresented: $picking, allowedContentTypes: [.folder]) { result in
            do { space.choose(try result.get()) } catch { space.error = error.localizedDescription }
        }
        .fileImporter(isPresented: $importing, allowedContentTypes: MarkdownDocument.importTypes) { result in
            space.run {
                let url = try result.get()
                let text = try await MarkdownDocument.readCopy(url)
                try await space.flush()
                let path = try await space.io.create(in: folder ?? "", text: text, name: LibraryRules.filename(url.deletingPathExtension().lastPathComponent))
                try await space.refresh()
                try await space.load(path)
            }
        }
        .alert(target.isEmpty ? "新建文件夹" : "重命名", isPresented: $naming) {
            TextField("名称", text: $name)
            Button("取消", role: .cancel) {}
            Button("确定", action: commitName)
        }
        .confirmationDialog("移入回收站：\(target)？", isPresented: $removing, titleVisibility: .visible) {
            Button(isFolder ? "移入整个文件夹及其内容" : "移入回收站", role: .destructive) { remove(target) }
        }
        .alert("操作未完成", isPresented: Binding(get: { space.error != nil && sheet == nil }, set: { if !$0 { space.error = nil } })) {
            Button("好", role: .cancel) {}
        } message: { Text(space.error ?? "") }
        .onChange(of: space.vault.id) { folder = nil; query = ""; hits = [] }
        .onChange(of: space.locked) { _, locked in
            if locked { folder = nil; query = ""; hits = []; nextSheet = nil; name = ""; target = "" }
        }
        .onChange(of: space.folders) {
            if let folder, !folder.isEmpty, !space.folders.contains(folder) { self.folder = nil }
        }
        .onChange(of: space.showDocument) { _, showing in
            if !showing && !space.busy && !space.locked { space.run { try await space.flush(); try await space.refresh() } }
        }
        .onChange(of: phase) { _, state in
            if state == .active && sheet == nil && !syncPresented && !space.locked && !space.busy {
                space.run { try await space.refresh(); try await space.extensionsList() }
            }
        }
    }

    private func present(_ item: VaultSheet) {
        space.run {
            try await space.flush()
            syncPresented = item == .sync
            sheet = item
        }
    }
    private func afterSheet() {
        if let item = nextSheet {
            nextSheet = nil
            if !space.locked { present(item) }
            return
        }
        if syncPresented { syncPresented = false; space.run { try await space.refresh(); try await space.extensionsList() } }
    }
    private func newNote() {
        query = ""
        space.mode = .edit
        space.create(folder ?? "")
    }
    private var vaultMenu: some View {
        Menu {
            Button("打开文件库…", systemImage: "folder.badge.plus") { picking = true }
            ForEach([RecentVault.local] + space.recent.filter { $0.id != "local" }) { item in
                Button(item.name, systemImage: item.id == space.vault.id ? "checkmark" : "folder") {
                    space.run { try await space.select(item) }
                }
            }
        } label: { Label("切换文件库", systemImage: "externaldrive") }
    }
    private var settings: some View {
        Menu {
            Button("从旧版导入…", systemImage: "archivebox") { present(.legacy) }
            Button("命令面板", systemImage: "command") { present(.palette) }.keyboardShortcut("p")
            Button("导入副本", systemImage: "square.and.arrow.down") { importing = true }
            Button("回收站", systemImage: "trash") { present(.trash) }
            Toggle("按标题排序", isOn: $alphabetical)
            Divider()
            Button("阅读设置", systemImage: "textformat.size") { present(.reading) }
            Button("主题与插件", systemImage: "paintpalette") { present(.extensionsList) }
            Button("AI 写作设置", systemImage: "sparkles") { present(.ai) }
            Button("本地保护", systemImage: "lock.shield") { present(.protection) }
            Button("同步与设备", systemImage: "arrow.triangle.2.circlepath") { present(.sync) }
            if space.passwordLocked { Button("立即锁定", systemImage: "lock") { space.lock() } }
        } label: { Label("更多", systemImage: "ellipsis.circle") }
    }
    private var folderMenu: some View {
        Menu {
            Button("全部笔记") { folder = nil }
            Button("未归档") { folder = "" }
            ForEach(space.folders, id: \.self) { path in Button(path) { folder = path } }
            Divider()
            Button("新建文件夹", systemImage: "folder.badge.plus") { rename("", directory: true) }
            if let path = folder, !path.isEmpty { actions(path, directory: true) }
        } label: { Label(folder.map { $0.isEmpty ? "未归档" : ($0 as NSString).lastPathComponent } ?? "全部笔记", systemImage: "folder").lineLimit(1) }
    }
    private var browser: some View {
        List {
            if !space.tabs.isEmpty && query.isEmpty { TabStrip(space: space).listRowInsets(EdgeInsets()) }
            if let reason = space.failure {
                Button { space.showDocument = true } label: { Label(reason, systemImage: "exclamationmark.triangle").foregroundStyle(.red) }
            }
            if query.isEmpty {
                if let folder {
                    if !folder.isEmpty {
                        Button("上一级", systemImage: "arrow.up.left") { self.folder = (folder as NSString).deletingLastPathComponent }
                    }
                    ForEach(space.folders.filter { ($0 as NSString).deletingLastPathComponent == folder }, id: \.self) { path in
                        Button((path as NSString).lastPathComponent, systemImage: "folder") { self.folder = path }
                            .contextMenu { actions(path, directory: true) }
                    }
                }
                ForEach(filtered) { note in
                    Button { space.open(note.rel) } label: {
                        VStack(alignment: .leading, spacing: 5) {
                            HStack {
                                if space.pinned.contains(note.rel) { Image(systemName: "pin.fill").font(.caption).foregroundStyle(.tint) }
                                Text(note.title).font(.headline).lineLimit(1)
                                Spacer()
                                Text(Date(timeIntervalSince1970: Double(note.modifiedMs) / 1000), style: .date).font(.caption2).foregroundStyle(.secondary)
                            }
                            if !note.excerpt.isEmpty { Text(note.excerpt).font(.subheadline).foregroundStyle(.secondary).lineLimit(2) }
                            Text(note.rel).font(.caption).foregroundStyle(.tertiary).lineLimit(1).truncationMode(.middle)
                        }.padding(.vertical, 4).contentShape(Rectangle())
                    }.buttonStyle(.plain).contextMenu { actions(note.rel, directory: false) }
                    .swipeActions(edge: .leading) { Button("置顶切换", systemImage: "pin") { space.pin(note.rel) }.tint(.orange) }
                    .swipeActions { Button("删除", systemImage: "trash", role: .destructive) { askRemove(note.rel, false) } }
                }
                if filtered.isEmpty { ContentUnavailableView("暂无笔记", systemImage: "doc.text", description: Text("可新建笔记或导入 Markdown 文件。")) }
            } else if searching { ProgressView("正在搜索…") }
            else {
                ForEach(hits) { hit in
                    Button {
                        if let note = space.notes.first(where: { $0.path == hit.path || $0.rel == hit.path }) { space.open(note.rel, line: hit.line + 1) }
                        else { space.error = "笔记已移动，请刷新文件库。" }
                    } label: {
                        VStack(alignment: .leading) {
                            Text("\(hit.title) · 第 \(hit.line + 1) 行").font(.headline)
                            Text(hit.snippet).foregroundStyle(.secondary).lineLimit(3)
                        }
                    }.buttonStyle(.plain)
                }
                if hits.isEmpty { ContentUnavailableView.search(text: query) }
            }
        }
        .listStyle(.plain).scrollContentBackground(.hidden)
        .background(space.theme.map { Color(rgba: $0.sidebar) } ?? Color(uiColor: .systemBackground))
        .searchable(text: $query, prompt: "搜索整个文件库")
        .task(id: query) {
            hits = []; searching = !query.isEmpty
            guard searching else { return }
            do {
                try await Task.sleep(for: .milliseconds(220))
                let result = try await space.io.search(query)
                try Task.checkCancellation()
                hits = result
            } catch { if !Task.isCancelled { space.error = error.localizedDescription } }
            if !Task.isCancelled { searching = false }
        }
        .refreshable { space.run { try await space.flush(); try await space.refresh(); try await space.extensionsList() } }
    }
    @ViewBuilder private func actions(_ path: String, directory: Bool) -> some View {
        if !directory { Button(space.pinned.contains(path) ? "取消置顶" : "置顶", systemImage: "pin") { space.pin(path) } }
        Button("重命名", systemImage: "pencil") { rename(path, directory: directory) }
        Menu("移动到", systemImage: "folder") {
            ForEach([""] + space.folders.filter { $0 != path && !$0.hasPrefix(path + "/") }, id: \.self) { dest in
                Button(dest.isEmpty ? "未归档" : dest) {
                    space.run {
                        try await space.flush()
                        let next = try await space.io.move(path, to: dest)
                        space.remap(path, next)
                        if folder == path { folder = next }
                        try await space.refresh()
                    }
                }
            }
        }
        Button("移入回收站", systemImage: "trash", role: .destructive) { askRemove(path, directory) }
    }
    private func rename(_ path: String, directory: Bool) {
        target = path; isFolder = directory; name = (path as NSString).lastPathComponent; naming = true
    }
    private func commitName() {
        space.run {
            try await space.flush()
            let valid = try LibraryRules.folderName(name, excluding: [])
            if target.isEmpty {
                let path = (folder.flatMap { $0.isEmpty ? nil : $0 + "/" } ?? "") + valid
                try await space.io.mkdir(path); folder = path
            } else {
                let next = try await space.io.rename(target, name: valid, folder: isFolder)
                space.remap(target, next)
                if folder == target { folder = next }
            }
            try await space.refresh()
        }
    }
    private func askRemove(_ path: String, _ directory: Bool) { target = path; isFolder = directory; removing = true }
    private func remove(_ path: String) {
        space.run {
            try await space.flush()
            try await space.io.trash(path)
            if folder == path { folder = nil }
            try await space.refresh()
        }
    }
}

private struct BinView: View {
    let space: Workspace
    @Environment(\.dismiss) private var dismiss
    @State private var items: [String] = []
    @State private var erase: String?
    @State private var issue: String?
    @State private var working = false
    var body: some View {
        NavigationStack {
            List {
                if let issue { Text(issue).foregroundStyle(.red) }
                ForEach(items, id: \.self) { item in
                    VStack(alignment: .leading) {
                        Text(String(item.dropFirst(37)))
                        HStack {
                            Button("恢复") { perform(item, erase: false) }
                            Spacer()
                            Button("永久删除", role: .destructive) { erase = item }
                        }.buttonStyle(.borderless)
                    }
                }
                if items.isEmpty { ContentUnavailableView("回收站为空", systemImage: "trash") }
            }.navigationTitle("回收站").disabled(working)
            .toolbar { Button("完成") { dismiss() }.disabled(working) }
            .task { do { items = try await space.io.trashItems() } catch { issue = error.localizedDescription } }
            .confirmationDialog("永久删除后无法恢复", isPresented: Binding(get: { erase != nil }, set: { if !$0 { erase = nil } }), titleVisibility: .visible) {
                if let erase { Button("永久删除", role: .destructive) { perform(erase, erase: true) } }
            }
        }.interactiveDismissDisabled(working)
    }
    private func perform(_ item: String, erase: Bool) {
        working = true; issue = nil
        Task {
            defer { working = false }
            do {
                try await space.io.restore(item, erase: erase)
                items = try await space.io.trashItems()
                try await space.refresh()
            } catch { issue = error.localizedDescription }
        }
    }
}
