import Foundation

struct ReaderBlock: Identifiable {
    enum Content {
        case markdown(String)
        case metadata(String)
        case code(String, String)
        case math(String)
        case callout(String, String, String)
        case task(ReaderTask)
        case media(ReaderAttachment)
    }

    let id: Int // First source line, one-based
    let content: Content
}

struct ReaderTask {
    let completed: Bool
    let indent: Int
    let label: String
    let marker: Int

    // Only replace the marker byte; preserve mixed line endings and the original indentation.
    func toggle(in source: inout String) {
        var bytes = Array(source.utf8)
        guard marker > 0, marker + 1 < bytes.count,
              bytes[marker - 1] == 91, bytes[marker + 1] == 93,
              completed ? [88, 120].contains(bytes[marker]) : bytes[marker] == 32 else { return }
        bytes[marker] = completed ? 32 : 120
        source = String(decoding: bytes, as: UTF8.self)
    }
}

struct ReaderAttachment: Hashable {
    enum Kind { case photo, audio, video }
    let kind: Kind
    let path: String
    let caption: String

    init(path: String, caption: String, tag: String = "") {
        self.path = path
        self.caption = caption
        let ext = URL(string: path)?.pathExtension.lowercased() ?? ""
        if tag == "audio" || ["mp3", "aac", "m4a", "aiff", "wav", "flac", "ogg"].contains(ext) {
            kind = .audio
        } else if tag == "video" || ["mp4", "m4v", "mov", "webm", "ogv"].contains(ext) {
            kind = .video
        } else {
            kind = .photo
        }
    }
}

struct ReaderLocation {
    let file: URL
    let root: URL

    func local(_ link: URL, note: Bool) -> URL? {
        guard link.scheme == nil, link.host == nil, link.baseURL == nil,
              let path = URLComponents(url: link, resolvingAgainstBaseURL: false)?.path,
              !path.isEmpty, !path.hasPrefix("/"), !path.contains(":"), !path.contains("\\"),
              path.rangeOfCharacter(from: .controlCharacters) == nil else { return nil }
        let target = file.deletingLastPathComponent().appendingPathComponent(path)
            .standardizedFileURL.resolvingSymlinksInPath()
        let base = root.standardizedFileURL.resolvingSymlinksInPath().pathComponents
        let parts = target.pathComponents
        guard parts.starts(with: base), parts.count > base.count,
              !parts.dropFirst(base.count).contains(where: { $0.hasPrefix(".") }),
              !note || ["md", "markdown"].contains(target.pathExtension.lowercased()),
              (try? target.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true
        else { return nil }
        return target
    }
}

struct ReaderDocument {
    let blocks: [ReaderBlock]
    let anchors: [String: Int]

    func destination(_ line: Int) -> Int? {
        blocks.last(where: { $0.id <= line })?.id ?? blocks.first?.id
    }

    init(_ source: String) {
        let lines = source.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline)
        var result: [ReaderBlock] = []
        var headings: [String: Int] = [:]
        var pending: [String] = []
        var first = 0
        var i = 0
        func flush() {
            guard !pending.isEmpty else { return }
            result.append(ReaderBlock(id: first + 1, content: .markdown(pending.joined(separator: "\n"))))
            pending.removeAll(keepingCapacity: true)
        }
        func append(_ content: ReaderBlock.Content) {
            flush()
            result.append(ReaderBlock(id: i + 1, content: content))
        }
        if lines.first?.trimmingCharacters(in: .whitespaces) == "---",
           let end = lines.indices.dropFirst().first(where: { ["---", "..."].contains(lines[$0].trimmingCharacters(in: .whitespaces)) }) {
            append(.metadata(lines[1..<end].joined(separator: "\n")))
            i = end + 1
        }
        while i < lines.count {
            let line = String(lines[i])
            let text = line.trimmingCharacters(in: .whitespaces)
            if text.isEmpty {
                flush()
            } else if let fence = Self.fence.match(line) {
                let delimiter = fence[1]
                let language = fence[2].split(whereSeparator: \.isWhitespace).first?.lowercased() ?? ""
                var end = i + 1
                while end < lines.count {
                    let candidate = lines[end].trimmingCharacters(in: .whitespaces)
                    if candidate.hasPrefix(delimiter), candidate.allSatisfy({ $0 == delimiter.first }) { break }
                    end += 1
                }
                let code = lines[(i + 1)..<end].joined(separator: "\n")
                append(["math", "latex", "tex"].contains(language) ? .math(code) : .code(language, code))
                i = end
            } else if text.hasPrefix("$$"), text.count > 3, text.hasSuffix("$$") {
                append(.math(String(text.dropFirst(2).dropLast(2))))
            } else if text == "$$", let end = lines[(i + 1)...].firstIndex(where: { $0.trimmingCharacters(in: .whitespaces) == "$$" }) {
                append(.math(lines[(i + 1)..<end].joined(separator: "\n")))
                i = end
            } else if let box = Self.callout.match(line) {
                var body: [String] = []
                var end = i + 1
                while end < lines.count {
                    let quote = lines[end].drop(while: { $0 == " " })
                    guard quote.first == ">" else { break }
                    let rest = quote.dropFirst()
                    body.append(String(rest.first == " " ? rest.dropFirst() : rest))
                    end += 1
                }
                append(.callout(box[1].lowercased(), box[2], body.joined(separator: "\n")))
                i = end - 1
            } else if let item = Self.task.match(line) {
                let start = source.utf8.distance(from: source.utf8.startIndex, to: lines[i].startIndex)
                append(.task(ReaderTask(completed: item[3] != " ", indent: item[1].count,
                                        label: item[4], marker: start + item[1].utf8.count + item[2].utf8.count)))
            } else if let media = Self.attachment(line) {
                append(.media(media))
            } else if let heading = Self.heading.match(line) {
                let key = heading[1].lowercased().trimmingCharacters(in: .whitespaces)
                let slug = key.filter { $0.isLetter || $0.isNumber || "- _".contains($0) }.replacingOccurrences(of: " ", with: "-")
                if headings[key] == nil { headings[key] = i + 1 }
                if headings[slug] == nil { headings[slug] = i + 1 }
                append(.markdown(line))
            } else {
                if pending.isEmpty { first = i }
                pending.append(line)
            }
            i += 1
        }
        flush()
        blocks = result
        anchors = headings
    }

    private static let fence = ReaderPattern(#"^ {0,3}(`{3,}|~{3,})(.*)$"#)
    private static let heading = ReaderPattern(#"^ {0,3}#{1,6}\s+(.+)$"#)
    private static let callout = ReaderPattern(#"(?i)^ {0,3}>\s*\[!(note|tip|important|warning|caution)\][+-]?\s*(.*)$"#)
    private static let task = ReaderPattern(#"^([ \t]*)((?:[-+*]|[0-9]{1,9}[.)])[ \t]+\[)([ xX])\](?:[ \t]+(.*)|$)"#)
    private static let embed = ReaderPattern(#"^ {0,3}(!?)\[([^\]]*)\]\(\s*(?:<([^>]+)>|([^\s]+?))(?:\s+\"[^\"]*\")?\s*\)\s*$"#)
    private static let html = ReaderPattern(#"(?i)^ {0,3}<(img|video|audio)\b[^>]*?(?:>\s*<source\b[^>]*?)?\s+src\s*=\s*[\"']([^\"']+)[\"'][^>]*>.*$"#)
    private static let wiki = ReaderPattern(#"^ {0,3}!\[\[([^|\]]+)(?:\|([^\]]*))?\]\]\s*$"#)

    static func attachment(_ line: String) -> ReaderAttachment? {
        if let m = embed.match(line) {
            let item = ReaderAttachment(path: m[3].isEmpty ? m[4] : m[3], caption: m[2])
            return m[1] == "!" || item.kind != .photo ? item : nil
        }
        if let m = html.match(line) { return ReaderAttachment(path: m[2], caption: "", tag: m[1].lowercased()) }
        if let m = wiki.match(line) { return ReaderAttachment(path: m[1], caption: m[2]) }
        return nil
    }
}

struct ReaderPattern {
    let regex: NSRegularExpression
    init(_ pattern: String) { regex = try! NSRegularExpression(pattern: pattern) }

    func match(_ source: String) -> [String]? {
        guard let result = regex.firstMatch(in: source, range: NSRange(source.startIndex..., in: source)) else { return nil }
        return (0..<result.numberOfRanges).map {
            guard let range = Range(result.range(at: $0), in: source) else { return "" }
            return String(source[range])
        }
    }
}
