import SwiftUI
import UIKit
import CoreText
import CryptoKit

// Keep the process-wide Core Text registrations separate from the current vault's choices.
struct VaultFontCatalog {
    let imported: [String: String] // family -> PostScript name
    let installed: [String: String]
    let count: Int
    var choices: [String] {
        imported.keys.sorted() + Self.preferred.filter { installed[$0] != nil && imported[$0] == nil }
    }
    func resolve(_ family: String) -> String? { imported[family] ?? installed[family] }

    private static let preferred = [
        "LXGW WenKai", "霞鹜文楷", "Microsoft YaHei UI", "Microsoft YaHei", "KaiTi", "楷体", "SimSun", "宋体",
        "FangSong", "仿宋", "SimHei", "黑体", "PingFang SC", "Songti SC", "Kaiti SC", "Georgia", "Times New Roman",
        "Consolas", "JetBrains Mono"
    ]
    // Capture before importing any font so that switching vaults won't expose another vault's fonts.
    @MainActor static let system: VaultFontCatalog = {
        var names: [String: String] = [:]
        for family in UIFont.familyNames where SpanTool.validFamily(family) {
            let faces = UIFont.fontNames(forFamilyName: family)
            names[family] = faces.first { $0 == family || $0.hasSuffix("-Regular") || $0.hasSuffix("-Roman") } ?? faces.first
        }
        return VaultFontCatalog(imported: [:], installed: names, count: 0)
    }()
}

@MainActor @Observable final class VaultFonts {
    static let shared = VaultFonts()
    private let files = VaultFontFiles()
    private var root: URL?
    private var catalog = VaultFontCatalog.system
    private var revision = 0

    func catalog(for url: URL) -> VaultFontCatalog { root == url ? catalog : .system }

    func load(_ url: URL, refresh: Bool = false) async {
        guard refresh || root != url else { return }
        revision &+= 1
        let ticket = revision
        let result = await files.scan(url, installed: VaultFontCatalog.system.installed)
        guard ticket == revision else { return }
        root = url
        catalog = result
    }

    func add(_ source: URL, to url: URL) async throws -> String {
        let name = try await files.save(source, root: url)
        await load(url, refresh: true)
        return name
    }
}

private actor VaultFontFiles {
    private enum Problem: String, LocalizedError {
        case invalid = "仅支持有效的 .ttf 或 .otf 字体文件（不超过 64 MB）。"
        case path = "字体目录不安全或不可写。"
        case name = "无法读取可用于排版的字体名称。"
        case duplicate = "同名文件已经存在，请先重命名。"
        case conflict = "无法注册该字体，可能与已安装的字体重名。"
        var errorDescription: String? { rawValue }
    }
    private struct Face {
        let font: CGFont
        let name: String
        let family: String
        let digest: SHA256.Digest
    }
    private var registered: [String: SHA256.Digest] = [:]

    func scan(_ root: URL, installed: [String: String]) -> VaultFontCatalog {
        let scoped = root.startAccessingSecurityScopedResource()
        defer { if scoped { root.stopAccessingSecurityScopedResource() } }
        var imported: [String: String] = [:]
        var count = 0
        if let folder = try? directory(root, create: false),
           let urls = try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil) {
            for url in urls.sorted(by: { $0.lastPathComponent < $1.lastPathComponent }) {
                guard let data = try? read(url), let face = try? inspect(data), (try? register(face)) != nil else { continue }
                count += 1
                if imported[face.family] == nil || face.name.hasSuffix("-Regular") { imported[face.family] = face.name }
            }
        }
        return VaultFontCatalog(imported: imported, installed: installed, count: count)
    }

    func save(_ source: URL, root: URL) throws -> String {
        let scoped = source.startAccessingSecurityScopedResource()
        let vaultScope = root.startAccessingSecurityScopedResource()
        defer {
            if scoped { source.stopAccessingSecurityScopedResource() }
            if vaultScope { root.stopAccessingSecurityScopedResource() }
        }
        let data = try read(source)
        let face = try inspect(data)
        let folder = try directory(root, create: true)
        let file = folder.appendingPathComponent(source.lastPathComponent)
        guard file.deletingLastPathComponent().standardizedFileURL.path == folder.path else { throw Problem.path }
        if FileManager.default.fileExists(atPath: file.path) {
            guard try read(file) == data else { throw Problem.duplicate }
            try register(face)
        } else {
            try data.write(to: file, options: .withoutOverwriting)
            do { try register(face) } catch {
                try? FileManager.default.removeItem(at: file)
                throw error
            }
        }
        return face.family
    }

    private func directory(_ root: URL, create: Bool) throws -> URL {
        guard root.isFileURL else { throw Problem.path }
        var folder = root.standardizedFileURL.resolvingSymlinksInPath()
        for name in [".plumo", "fonts"] {
            folder.appendPathComponent(name, isDirectory: true)
            if create, !FileManager.default.fileExists(atPath: folder.path) {
                try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false)
            }
            let info = try folder.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey])
            guard info.isDirectory == true, info.isSymbolicLink == false,
                  folder.resolvingSymlinksInPath().path == folder.path else { throw Problem.path }
        }
        return folder
    }

    private func read(_ url: URL) throws -> Data {
        guard let data = try FontContainer.read(url) else { throw Problem.invalid }
        return data
    }

    private func inspect(_ data: Data) throws -> Face {
        guard let provider = CGDataProvider(data: data as CFData), let font = CGFont(provider),
              font.numberOfGlyphs > 0, let postScript = font.postScriptName else { throw Problem.invalid }
        let family = CTFontCopyFamilyName(CTFontCreateWithGraphicsFont(font, 17, nil, nil)) as String
        guard SpanTool.validFamily(family), SpanTool.validFamily(postScript as String) else { throw Problem.name }
        return Face(font: font, name: postScript as String, family: family, digest: SHA256.hash(data: data))
    }

    private func register(_ face: Face) throws {
        if let existing = registered[face.name] {
            guard existing == face.digest else { throw Problem.conflict }
            return
        }
        guard CTFontManagerRegisterGraphicsFont(face.font, nil) else { throw Problem.conflict }
        registered[face.name] = face.digest
    }
}
