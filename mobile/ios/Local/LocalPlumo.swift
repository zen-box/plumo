import SwiftUI
import CryptoKit

struct RecentVault: Identifiable, Codable {
    var id: String
    var name: String
    var bookmark: Data?
    static let local = RecentVault(id: "local", name: "Plumo")
    static var history: [Self] {
        get { (try? JSONDecoder().decode([Self].self, from: UserDefaults.standard.data(forKey: "vaults") ?? Data())) ?? [] }
        set { UserDefaults.standard.set(try? JSONEncoder().encode(newValue), forKey: "vaults") }
    }
}

@MainActor @Observable final class Workspace {
    static let home = URL.documentsDirectory.appendingPathComponent("Plumo", isDirectory: true)
    var root = home
    var vault = RecentVault.local
    var io = VaultIO(home)
    var scope: URL?
    var recent = RecentVault.history
    var notes: [PlumoNote] = []
    var folders: [String] = []
    var tabs: [String] = []
    var pinned: Set<String> = []
    var active = ""
    var source = ""
    var saved = ""
    var revision = 0
    var jump: Int?
    var failure: String?
    var busy = false
    var error: String?
    var locked = true
    var passwordLocked = false
    var showDocument = false
    var mode: DeskMode = .read
    @ObservationIgnored weak var editor: VaultInputSession?
    @ObservationIgnored var positions: [String:NSRange] = [:]
    @ObservationIgnored private var positionHashes: [String:SHA256.Digest] = [:]
    var selection: NSRange?
    var extensionRevision = 0
    func record(_ range: NSRange) {
        guard !active.isEmpty, Range(range, in: source) != nil else { return }
        positions[active] = range
        if selection != range { selection = range }
    }
    func pin(_ path: String) {
        if !pinned.insert(path).inserted { pinned.remove(path) }
        remember()
    }
    func lock() {
        guard passwordLocked else { return }
        run { try await self.select(self.vault) }
    }
    var themes: [VaultTheme] = []
    var selectedTheme = ""
    var plugins: [ExtensionInfo] = []
    var trusted: [String:String] = [:]
    var theme: VaultTheme? { themes.first { $0.id == selectedTheme } }
    var dirty: Bool { !source.utf8.elementsEqual(saved.utf8) }
    var file: URL { root.appendingPathComponent(active) }
    var key: String? { io.key }
    var settingsKey: String { "workspace." + vault.id }
    private var saving: Task<Void, Error>?
    private var autosave: Task<Void, Never>?
    private var defaults: UserDefaults { .standard }

    func remember() {
        defaults.set(tabs, forKey: settingsKey + ".tabs")
        defaults.set(active, forKey: settingsKey + ".active")
        defaults.set(Array(pinned), forKey: settingsKey + ".pinned")
        defaults.set(trusted, forKey: settingsKey + ".trusted")
        defaults.set(selectedTheme, forKey: settingsKey + ".theme")
    }
    func run(_ work: @escaping @MainActor () async throws -> Void) {
        guard !busy else { return }
        editor?.finish()
        busy = true
        Task {
            defer { busy = false }
            do { try await work() }
            catch CocoaError.userCancelled { }
            catch { self.error = error.localizedDescription }
        }
    }
    func edit(_ text: String) {
        guard !active.isEmpty, !source.utf8.elementsEqual(text.utf8) else { return }
        source = text
        selection = nil; positions[active] = nil
        if !dirty { failure = nil }
        revision &+= 1
        autosave?.cancel()
        autosave = Task {
            do { try await Task.sleep(for: .milliseconds(700)) } catch { return }
            try? await flush()
        }
    }
    func flush() async throws {
        while let pending = saving { try await pending.value }
        guard !active.isEmpty, dirty else { return }
        let task = Task<Void, Error> { @MainActor in
            defer { self.saving = nil }
            while self.dirty {
                let text = self.source
                do { try await self.io.save(self.active, text: text, expected: self.saved) }
                catch { self.failure = error.localizedDescription; throw error }
                self.saved = text
                self.failure = nil
            }
        }
        saving = task
        try await task.value
    }
    func refresh() async throws {
        let list = try await io.scan()
        notes = list.notes
        folders = list.folders
        let valid = Set(notes.map(\.rel))
        tabs.removeAll { !valid.contains($0) && ($0 != active || !dirty) }
        pinned.formIntersection(valid)
        positions = positions.filter { valid.contains($0.key) || $0.key == active }
        positionHashes = positionHashes.filter { valid.contains($0.key) }
        if !active.isEmpty && !dirty && saving == nil {
            if !valid.contains(active) { clear(); showDocument = false }
            else {
                let previous = revision
                let disk = try await io.read(active)
                if previous == revision && !dirty && !disk.utf8.elementsEqual(saved.utf8) {
                    selection = nil; positions[active] = nil; failure = nil
                    source = disk; saved = disk; revision &+= 1
                }
            }
        }
        remember()
    }
    func clear() {
        autosave?.cancel()
        if positions[active] != nil { positionHashes[active] = SHA256.hash(data: Data(source.utf8)) }
        selection = nil
        active = ""; source = ""; saved = ""; failure = nil; jump = nil
        revision &+= 1
    }
    func load(_ path: String, line: Int? = nil) async throws {
        guard notes.contains(where: { $0.rel == path }) else { throw PlumoError.core("找不到这篇笔记") }
        let before = revision
        let text = try await io.read(path)
        guard before == revision else { throw PlumoError.core("内容正在更新，请重试。") }
        clear()
        source = text; saved = text; active = path; jump = line
        if positions[path] != nil, positionHashes[path] != SHA256.hash(data: Data(text.utf8)) { positions[path] = nil }
        selection = positions[path]
        showDocument = true
        if !tabs.contains(path) { tabs.append(path) }
        remember()
    }
    func open(_ path: String, line: Int? = nil) {
        run { try await self.flush(); try await self.load(path, line: line) }
    }
    func close(_ path: String) {
        run {
            try await self.flush()
            self.tabs.removeAll { $0 == path }
            if path == self.active {
                self.clear()
                if let next = self.tabs.last { try await self.load(next) }
                else { self.showDocument = false; try await self.refresh() }
            }
            self.remember()
        }
    }
    func create(_ folder: String = "", text: String = "", name: String? = nil, rescue: Bool = false) {
        run {
            if !rescue { try await self.flush() }
            else { self.autosave?.cancel(); if let saving = self.saving { _ = try? await saving.value } }
            let path = try await self.io.create(in: folder, text: text, name: name)
            if rescue && self.source.utf8.elementsEqual(text.utf8) { self.clear() }
            else if rescue { throw PlumoError.core("已保留副本，当前草稿有新的更改。") }
            try await self.refresh()
            try await self.load(path)
        }
    }
    func remap(_ from: String, _ to: String) {
        let map: (String) -> String = { VaultPath.remap($0, from: from, to: to) }
        pinned = Set(pinned.map(map)); tabs = tabs.map(map); active = map(active)
        positions = Dictionary(positions.map { (map($0.key), $0.value) }, uniquingKeysWith: { _, new in new })
        positionHashes = Dictionary(positionHashes.map { (map($0.key), $0.value) }, uniquingKeysWith: { _, new in new })
        remember()
    }
    func extensionsList() async throws {
        let root = root.path, hashes = trusted
        let result = try await Task.detached { () throws -> ([VaultTheme],[ExtensionInfo]) in
            let themes: [VaultTheme] = try MobileAPI.value(plumo_themes_load(root))
            let plugins: [ExtensionInfo] = try MobileAPI.request("plugins", ["root":root,"hashes":hashes])
            return (themes,plugins)
        }.value
        guard self.root.path == root, trusted == hashes else { return }
        extensionRevision &+= 1
        themes = result.0; plugins = result.1
    }
    func start() {
        run { try await self.select(self.recent.first ?? .local) }
    }
    func choose(_ url: URL) {
        run {
            let access = url.startAccessingSecurityScopedResource()
            defer { if access { url.stopAccessingSecurityScopedResource() } }
            let data = try url.bookmarkData(options: .minimalBookmark, includingResourceValuesForKeys: nil, relativeTo: nil)
            let known = self.recent.first { item in
                guard let bookmark = item.bookmark else { return false }
                var stale = false
                return (try? URL(resolvingBookmarkData: bookmark, bookmarkDataIsStale: &stale))?.standardizedFileURL == url.standardizedFileURL
            }
            let isLocal = url.resolvingSymlinksInPath().path == Self.home.resolvingSymlinksInPath().path
            try await self.select(isLocal ? .local : RecentVault(id: known?.id ?? UUID().uuidString, name: url.lastPathComponent, bookmark: data))
        }
    }
    func select(_ item: RecentVault) async throws {
        try await flush()
        var selected = item
        var url = Self.home
        var access = false
        if let bookmark = item.bookmark {
            var stale = false
            url = try URL(resolvingBookmarkData: bookmark, bookmarkDataIsStale: &stale)
            access = url.startAccessingSecurityScopedResource()
            if stale { selected.bookmark = try? url.bookmarkData(options: .minimalBookmark, includingResourceValuesForKeys: nil, relativeTo: nil) }
            if selected.bookmark == nil { selected.bookmark = bookmark }
            guard FileManager.default.isReadableFile(atPath: url.path) else {
                if access { url.stopAccessingSecurityScopedResource() }
                throw PlumoError.core("无法访问笔记库，请重新选择文件夹。")
            }
        }
        scope?.stopAccessingSecurityScopedResource(); scope = access ? url : nil
        clear(); tabs = []; notes = []; folders = []; themes = []; plugins = []
        passwordLocked = false; showDocument = false; positions = [:]; pinned = []; trusted = [:]
        positionHashes = [:]; selectedTheme = ""; editor = nil
        vault = selected; root = url; io = VaultIO(url); locked = true
        recent.removeAll { $0.id == selected.id }; recent.insert(selected, at: 0)
        RecentVault.history = recent
        if let protection = try LocalProtection.fetch(item.id) {
            passwordLocked = protection.password
            guard !protection.password else { return }
            try await unlock(try await protection.key(""))
        } else { try await unlock(nil) }
    }
    func unlock(_ key: String?) async throws {
        io = VaultIO(root, key: key)
        let last = defaults.string(forKey: settingsKey + ".active") ?? ""
        tabs = defaults.stringArray(forKey: settingsKey + ".tabs") ?? []
        pinned = Set(defaults.stringArray(forKey: settingsKey + ".pinned") ?? [])
        trusted = defaults.dictionary(forKey: settingsKey + ".trusted") as? [String:String] ?? [:]
        selectedTheme = defaults.string(forKey: settingsKey + ".theme") ?? ""
        try await refresh()
        locked = false
        try await extensionsList()
        if tabs.contains(last) { try await load(last) }
    }
}

@main struct LocalPlumo: App {
    @State private var space = Workspace()
    @AppStorage("reader.paper") private var paper = Paper.automatic
    @Environment(\.scenePhase) private var phase
    var body: some Scene {
        WindowGroup {
            Library(space: space)
                .environment(space)
                .environment(\.vaultTheme, space.theme)
                .overlay { if phase != .active && space.passwordLocked { Color(uiColor: .systemBackground).ignoresSafeArea().overlay(Image(systemName: "lock.fill")) } }
                .tint(space.theme.map { Color(rgba: $0.accent) } ?? .teal)
                .preferredColorScheme(space.theme.map { $0.appearance == "dark" ? .dark : .light } ?? paper.scheme)
                .task { space.start() }
                .onChange(of: phase) { _, new in
                    if new != .active {
                        space.editor?.finish()
                        Task { try? await space.flush() }
                    }
                }
        }
    }
}
