import Foundation

enum LibraryRules {
    enum Problem: LocalizedError {
        case invalidName, duplicate, unsupported, tooLarge, encoding

        var errorDescription: String? {
            switch self {
            case .invalidName: return "文件夹名称应为 1 至 60 个字符，不能包含斜杠或换行。"
            case .duplicate: return "该文件夹名称已被使用。"
            case .unsupported: return "请选择 .md、.markdown 或 .txt 文件。"
            case .tooLarge: return "单篇笔记不能超过 5 MB。"
            case .encoding: return "无法识别文本，请使用 UTF-8 或带字节序标记的 UTF-16。"
            }
        }
    }

    static func folderName(_ raw: String, excluding names: [String]) throws -> String {
        let name = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard (1...60).contains(name.count), name != ".", name != "..",
              name.rangeOfCharacter(from: .controlCharacters.union(.newlines).union(CharacterSet(charactersIn: "/\\"))) == nil
        else { throw Problem.invalidName }
        let reserved = ["全部笔记", "未归档"]
        guard !(names + reserved).contains(where: { $0.caseInsensitiveCompare(name) == .orderedSame })
        else { throw Problem.duplicate }
        return name
    }

    static func filename(_ title: String) -> String {
        let invalid = CharacterSet(charactersIn: "/\\:*?\"<>|").union(.controlCharacters).union(.newlines)
        var name = title.components(separatedBy: invalid).joined(separator: "-")
        let trim = CharacterSet.whitespacesAndNewlines.union(CharacterSet(charactersIn: "."))
        name = name.trimmingCharacters(in: trim)
        if name.lowercased().hasSuffix(".md") { name.removeLast(3) }
        var stem = ""
        for character in name {
            guard stem.utf8.count + character.utf8.count <= 200 else { break }
            stem.append(character)
        }
        stem = stem.trimmingCharacters(in: trim)
        return (stem.isEmpty ? "未命名笔记" : stem) + ".md"
    }

    static let maximumBytes = 5 * 1024 * 1024

    static func decode(_ data: Data) throws -> String {
        guard data.count <= maximumBytes else { throw Problem.tooLarge }
        let text: String?
        if data.starts(with: [0xff, 0xfe]) || data.starts(with: [0xfe, 0xff]) {
            guard data.count.isMultiple(of: 2) else { throw Problem.encoding }
            text = String(data: data, encoding: .utf16)
        } else {
            let skip = data.starts(with: [0xef, 0xbb, 0xbf]) ? 3 : 0
            text = String(data: data.dropFirst(skip), encoding: .utf8)
        }
        guard let text, !text.utf8.contains(0) else { throw Problem.encoding }
        return text
    }

    static func read(_ url: URL) throws -> String {
        guard ["md", "markdown", "txt"].contains(url.pathExtension.lowercased()) else { throw Problem.unsupported }
        let file = try FileHandle(forReadingFrom: url)
        defer { try? file.close() }
        var bytes = Data()
        while let chunk = try file.read(upToCount: 65536), !chunk.isEmpty {
            guard bytes.count + chunk.count <= maximumBytes else { throw Problem.tooLarge }
            bytes.append(chunk)
        }
        return try decode(bytes)
    }
}
