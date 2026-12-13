import Foundation

struct NoteStats: Decodable {
    struct Heading: Decodable { let level, line: Int; let text: String }
    let words, blocks: Int
    let headings: [Heading]
}

struct LiveDocument: Decodable {
    struct Part: Decodable { let prefix: String; var source: String; let line: Int }
    var parts: [Part]
    let tail: String
    var text: String { parts.map { $0.prefix + $0.source }.joined() + tail }

    func offset(at index: Int) -> Int {
        parts[..<index].reduce(parts[index].prefix.utf16.count) { $0 + $1.prefix.utf16.count + $1.source.utf16.count }
    }
    func addingParagraph() -> Self {
        if parts.last?.source == "" { return self }
        let source = text
        let eol = source.contains("\r\n") ? "\r\n" : "\n"
        let extra = source.isEmpty || source.hasSuffix(eol + eol) ? "" : (source.hasSuffix(eol) ? eol : eol + eol)
        let start = (source + extra).utf8.reduce(1) { $0 + ($1 == 10 ? 1 : 0) }
        return Self(parts: parts + [Part(prefix: tail + extra, source: "", line: start)], tail: "")
    }
}

struct VaultTheme: Identifiable, Decodable {
    let id, name, author, appearance: String
    let background, foreground, accent, muted, sidebar, border: [UInt8]
    let fontSize: Double
}
struct ExtensionInfo: Identifiable, Decodable {
    let id, name, version, description, hash: String
    let permissions: [String]
    let enabled, tampered: Bool
    let error: String?
}
struct PluginNode: Decodable {
    let type: String
    let text, content, label, style, tone: String?
    let action, payload: String?
    let value, gap: Double?
    let children, items: [PluginNode]?
}
struct PluginResult: Decodable {
    let pluginId, pluginName: String
    let statusBar, panel: PluginNode?
}
struct WritingPrompt: Codable, Identifiable, Hashable {
    var id = UUID().uuidString
    var name = ""
    var instruction = ""
    var append = false
    var isBuiltin = false
}

enum MobileAPI {
    private struct Response<T: Decodable>: Decodable {
        let ok: Bool
        let data: T?
        let error: String?
    }
    static func value<T: Decodable>(_ raw: UnsafeMutablePointer<CChar>?) throws -> T {
        guard let raw else { throw PlumoError.core("内核没有返回数据") }
        defer { plumo_free_string(raw) }
        let result = try JSONDecoder().decode(Response<T>.self, from: Data(String(cString: raw).utf8))
        guard result.ok, let data = result.data else { throw PlumoError.core(result.error ?? "内核响应异常") }
        return data
    }
    static func json(_ input: Any) throws -> String {
        String(decoding: try JSONSerialization.data(withJSONObject: input), as: UTF8.self)
    }
    static func request<T: Decodable>(_ op: String, _ fields: [String: Any] = [:]) throws -> T {
        var input = fields
        input["op"] = op
        return try value(plumo_ios(try json(input)))
    }
    static func verify() throws {
        struct Version: Decodable { let apiVersion: Int }
        let version: Version = try value(plumo_core_version())
        guard version.apiVersion == 2 else { throw PlumoError.core("需要 Plumo FFI v2") }
    }
    static func stats(_ source: String) throws -> NoteStats {
        try value(plumo_note_outline_and_stats(source))
    }
    static func plugins(_ root: URL, hashes: [String:String], file: String, source: String,
                        stats: NoteStats, dirty: Bool) throws -> [PluginResult] {
        guard !hashes.isEmpty else { return [] }
        let context: [String:Any] = ["path": file, "title": stats.headings.first(where: { $0.level == 1 })?.text ?? file,
            "words": stats.words, "chars": source.unicodeScalars.count, "lines": source.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline).count,
            "headings": stats.headings.count, "reading_minutes": (stats.words + 299) / 300, "is_dirty": dirty]
        return try value(plumo_plugins_eval(root.path, try json(hashes), try json(context)))
    }
}

struct VaultPath {
    let root: URL
    func url(_ relative: String) throws -> URL {
        if relative.isEmpty { return root }
        let parts = relative.split(separator: "/", omittingEmptySubsequences: false)
        guard !relative.utf8.contains(0), !relative.contains("\\"),
              parts.allSatisfy({ !$0.isEmpty && !$0.hasPrefix(".") && !["assets", "node_modules"].contains($0.lowercased()) })
        else { throw PlumoError.core("无效的笔记路径") }
        var file = root
        for part in parts {
            file.appendPathComponent(String(part))
            if (try? FileManager.default.destinationOfSymbolicLink(atPath: file.path)) != nil {
                throw PlumoError.core("笔记库不支持符号链接")
            }
        }
        return file
    }
    func relative(_ url: URL) throws -> String {
        let prefix = root.resolvingSymlinksInPath().standardizedFileURL.path + "/"
        let path = url.resolvingSymlinksInPath().standardizedFileURL.path
        guard url.isFileURL, path.hasPrefix(prefix) else { throw PlumoError.core("文件不在当前库中") }
        let relative = String(path.dropFirst(prefix.count))
        _ = try self.url(relative)
        return relative
    }
    static func remap(_ path: String, from: String, to: String) -> String {
        path == from || path.hasPrefix(from + "/") ? to + path.dropFirst(from.count) : path
    }
}

/// Serialized per workspace. All disk and core calls happen off the main actor.
actor VaultIO {
    private let core = PlumoCore.shared
    private let fm = FileManager.default
    let paths: VaultPath
    let key: String?
    init(_ root: URL, key: String? = nil) { paths = VaultPath(root: root); self.key = key }

    func scan() throws -> PlumoVaultList {
        try MobileAPI.verify()
        return try core.listVault(root: paths.root.path, localKeyB64: key)
    }
    func search(_ query: String) throws -> [PlumoSearchHit] {
        try Task.checkCancellation()
        guard !query.utf8.contains(0) else { return [] }
        return try core.search(vaultRoot: paths.root.path, query: query, localKeyB64: key)
    }
    func read(_ path: String) throws -> String {
        let url = try paths.url(path)
        let text = try core.readNote(path: url.path, localKeyB64: key)
        guard !text.utf8.contains(0) else { throw LibraryRules.Problem.encoding }
        return text
    }
    func save(_ path: String, text: String, expected: String) throws {
        guard !text.utf8.contains(0) else { throw LibraryRules.Problem.encoding }
        let url = try paths.url(path)
        try write(url, text: text, expected: expected, outputKey: key)
    }
    private func write(_ url: URL, text: String, expected: String, outputKey: String?) throws {
        let temp = url.deletingLastPathComponent().appendingPathComponent(".plumo-\(UUID().uuidString).tmp")
        defer { try? fm.removeItem(at: temp) }
        try core.writeNote(path: temp.path, text: text, localKeyB64: outputKey)
        #if os(iOS)
        var coordinationError: NSError?
        var outcome: Result<Void, Error>?
        NSFileCoordinator().coordinate(writingItemAt: url, options: .forReplacing, error: &coordinationError) { target in
            outcome = Result { try self.replace(temp, target, expected) }
        }
        if let coordinationError { throw coordinationError }
        guard let outcome else { throw PlumoError.core("文件协调失败") }
        try outcome.get()
        #else
        try replace(temp, url, expected)
        #endif
    }
    private nonisolated func replace(_ temp: URL, _ url: URL, _ expected: String) throws {
        let disk = try PlumoCore.shared.readNote(path: url.path, localKeyB64: key)
        guard disk.utf8.elementsEqual(expected.utf8) else { throw PlumoError.core("磁盘版本已更改，请另存副本或重新载入。") }
        #if os(Windows)
        try Data(contentsOf: temp).write(to: url, options: .atomic)
        #else
        _ = try FileManager.default.replaceItemAt(url, withItemAt: temp)
        #endif
    }
    func create(in folder: String, text: String = "", name: String? = nil) throws -> String {
        _ = try paths.url(folder)
        let file = try core.createNote(vaultRoot: paths.root.path, dirRel: folder.isEmpty ? nil : folder)
        var path = try paths.relative(URL(fileURLWithPath: file))
        if let name, let renamed = try? rename(path, name: name, folder: false) { path = renamed }
        if !text.isEmpty || key != nil { try save(path, text: text, expected: "") }
        return path
    }
    func mkdir(_ path: String) throws {
        try fm.createDirectory(at: paths.url(path), withIntermediateDirectories: false)
    }
    func rename(_ path: String, name: String, folder: Bool) throws -> String {
        guard !path.isEmpty, !name.isEmpty else { throw LibraryRules.Problem.invalidName }
        let old = try paths.url(path)
        let target = old.deletingLastPathComponent().appendingPathComponent(name)
        let relative = try paths.relative(target)
        guard !name.contains("/"), !name.contains("\\"), !name.utf8.contains(0), !name.hasPrefix(".") else { throw LibraryRules.Problem.invalidName }
        if folder { try fm.moveItem(at: old, to: target); return relative }
        let result: String = try MobileAPI.value(plumo_note_rename(paths.root.path, old.path, name))
        return try paths.relative(URL(fileURLWithPath: result))
    }
    func move(_ path: String, to folder: String) throws -> String {
        guard !path.isEmpty, folder != path, !folder.hasPrefix(path + "/") else { throw LibraryRules.Problem.invalidName }
        let old = try paths.url(path)
        let target = try paths.url(folder).appendingPathComponent(old.lastPathComponent)
        let relative = try paths.relative(target)
        if relative != path { try fm.moveItem(at: old, to: target) }
        return relative
    }
    private func checked(_ url: URL) throws -> URL {
        guard (try? fm.destinationOfSymbolicLink(atPath: url.path)) == nil else { throw PlumoError.core("目录中包含符号链接") }
        return url
    }
    private func bin() throws -> URL { try checked(paths.root.appendingPathComponent(".Trash")) }
    func trash(_ path: String) throws {
        guard !path.isEmpty else { throw LibraryRules.Problem.invalidName }
        let file = try paths.url(path)
        let box = try bin().appendingPathComponent(UUID().uuidString)
        try fm.createDirectory(at: box, withIntermediateDirectories: true)
        try Data(path.utf8).write(to: box.appendingPathComponent(".origin"), options: .withoutOverwriting)
        try fm.moveItem(at: file, to: box.appendingPathComponent("payload"))
    }
    func trashItems() throws -> [String] {
        let base = try bin()
        guard fm.fileExists(atPath: base.path) else { return [] }
        return try fm.contentsOfDirectory(atPath: base.path).filter { UUID(uuidString: $0) != nil }.compactMap { id in
            let box = try checked(base.appendingPathComponent(id))
            let origin = try checked(box.appendingPathComponent(".origin"))
            let payload = try checked(box.appendingPathComponent("payload"))
            guard fm.fileExists(atPath: payload.path), let path = try? String(contentsOf: origin, encoding: .utf8), !path.isEmpty else { return nil }
            _ = try paths.url(path)
            return id + "/" + path
        }
    }
    func restore(_ item: String, erase: Bool) throws {
        let pieces = item.split(separator: "/", maxSplits: 1)
        guard pieces.count == 2, try trashItems().contains(item) else { throw LibraryRules.Problem.invalidName }
        let target = try paths.url(String(pieces[1]))
        let box = try bin().appendingPathComponent(String(pieces[0]))
        let old = box.appendingPathComponent("payload")
        if erase { try fm.removeItem(at: old) }
        else {
            guard !fm.fileExists(atPath: target.path) else { throw PlumoError.core("原位置已有同名项目，请先重命名。") }
            try fm.createDirectory(at: target.deletingLastPathComponent(), withIntermediateDirectories: true)
            try fm.moveItem(at: old, to: target)
        }
        try? fm.removeItem(at: box.appendingPathComponent(".origin"))
        if (try? fm.contentsOfDirectory(atPath: box.path).isEmpty) == true { try? fm.removeItem(at: box) }
    }

    // Mixed plaintext and encrypted notes can be resumed with the same key after interruption.
    func convert(encrypt: Bool) throws {
        guard let key else { throw PlumoError.core("缺少文件库密钥") }
        var files: [URL] = []
        func collect(_ url: URL, name: String) throws {
            _ = try checked(url)
            let values = try url.resourceValues(forKeys: [.isDirectoryKey, .isRegularFileKey])
            if values.isDirectory == true {
                for child in try fm.contentsOfDirectory(at: url, includingPropertiesForKeys: nil) {
                    let component = child.lastPathComponent
                    if component.hasPrefix(".") || ["node_modules", "assets"].contains(component.lowercased()) { continue }
                    try collect(child, name: component)
                }
            } else if values.isRegularFile == true && ["md", "markdown"].contains((name as NSString).pathExtension.lowercased()) {
                files.append(url)
            }
        }
        try collect(paths.root, name: "")
        for item in try trashItems() {
            let pieces = item.split(separator: "/", maxSplits: 1)
            try collect(bin().appendingPathComponent(String(pieces[0]) + "/payload"), name: String(pieces[1]))
        }
        for file in files {
            let text = try core.readNote(path: file.path, localKeyB64: key)
            guard !text.utf8.contains(0) else { throw LibraryRules.Problem.encoding }
            try write(file, text: text, expected: text, outputKey: encrypt ? key : nil)
        }
    }
}
