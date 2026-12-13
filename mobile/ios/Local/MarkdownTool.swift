import Foundation

enum MarkdownTool: CaseIterable {
    case heading, bold, italic, task, bullet, quote, code, link
    case strike, highlight, heading1, heading3, numbered

    var label: (title: String, icon: String) {
        switch self {
        case .heading: return ("二级标题", "textformat.size")
        case .bold: return ("加粗", "bold")
        case .italic: return ("斜体", "italic")
        case .task: return ("待办", "checklist")
        case .bullet: return ("无序列表", "list.bullet")
        case .quote: return ("引用", "text.quote")
        case .code: return ("行内代码", "chevron.left.forwardslash.chevron.right")
        case .link: return ("链接", "link")
        case .strike: return ("删除线", "strikethrough")
        case .highlight: return ("高亮", "highlighter")
        case .heading1: return ("一级标题", "1.square")
        case .heading3: return ("三级标题", "3.square")
        case .numbered: return ("有序列表", "list.number")
        }
    }

    struct Change {
        let range: NSRange
        let text: String
        let selection: NSRange
    }

    // UITextView selections and NSString line boundaries both use UTF-16 offsets.
    func change(in source: String, selection: NSRange) -> Change? {
        guard Range(selection, in: source) != nil else { return nil }
        let string = source as NSString
        let start = selection.location
        let end = NSMaxRange(selection)
        let selected = string.substring(with: selection)
        let prefix: String
        switch self {
        case .bold, .italic, .code, .strike, .highlight:
            let marker: String
            switch self {
            case .bold: marker = "**"
            case .italic: marker = "_"
            case .strike: marker = "~~"
            case .highlight: marker = "=="
            default: marker = "`"
            }
            let width = marker.utf16.count
            if start >= width, end + width <= string.length,
               string.substring(with: NSRange(location: start - width, length: width)) == marker,
               string.substring(with: NSRange(location: end, length: width)) == marker {
                return Change(range: NSRange(location: start - width, length: selection.length + width * 2),
                              text: selected, selection: NSRange(location: start - width, length: selection.length))
            }
            return Change(range: selection, text: marker + selected + marker,
                          selection: NSRange(location: start + width, length: selection.length))
        case .link:
            let title = selected.isEmpty ? "链接" : selected
            return Change(range: selection, text: "[\(title)](https://)",
                          selection: NSRange(location: start + title.utf16.count + 3, length: 8))
        case .heading: prefix = "## "
        case .heading1: prefix = "# "
        case .heading3: prefix = "### "
        case .numbered: prefix = "1. "
        case .task: prefix = "- [ ] "
        case .bullet: prefix = "- "
        case .quote: prefix = "> "
        }

        let range = string.lineRange(for: selection)
        let block = string.substring(with: range)
        var lines = [String]()
        var lineStart = block.startIndex
        for i in block.indices where block[i].isNewline {
            lines.append(String(block[lineStart...i]))
            lineStart = block.index(after: i)
        }
        if lineStart != block.endIndex || block.isEmpty { lines.append(String(block[lineStart...])) }
        let prefixes = lines.indices.map { self == .numbered ? "\($0 + 1). " : prefix }
        let remove = zip(lines, prefixes).allSatisfy { $0.hasPrefix($1) }
        var delta = 0
        var first = start
        var replacement = ""
        for (index, line) in lines.enumerated() {
            let marker = prefixes[index]
            replacement += remove ? String(line.dropFirst(marker.count)) : marker + line
            delta += remove ? -marker.utf16.count : marker.utf16.count
            if index == 0 { first = max(range.location, start + delta) }
        }
        return Change(range: range, text: replacement,
                      selection: NSRange(location: first, length: max(0, end + delta - first)))
    }
}

enum SpanTool: Hashable {
    case color(String), size(Int), family(String)

    static let colors = ["#e11d48", "#ea580c", "#16a34a", "#2563eb", "#9333ea", "#64748b"]
    static func groups(families: [String]) -> [(title: String, tools: [SpanTool])] {
        [("文字颜色", colors.map(Self.color)), ("字号", [.size(20), .size(13)]), ("字体", families.map(Self.family))]
    }

    var title: String {
        switch self {
        case .color(let hex):
            guard let index = Self.colors.firstIndex(of: hex) else { return hex }
            return ["红色", "橙色", "绿色", "蓝色", "紫色", "灰色"][index]
        case .size(let px): return px == 20 ? "大号（20px）" : "小号（13px）"
        case .family(let name): return name
        }
    }

    static func validFamily(_ name: String) -> Bool {
        !name.isEmpty && name.utf8.count <= 256 && name == name.trimmingCharacters(in: .whitespacesAndNewlines)
            && name.rangeOfCharacter(from: CharacterSet(charactersIn: "\"'\\<>;&{}:").union(.controlCharacters).union(.newlines)) == nil
    }

    func change(in source: String, selection: NSRange) -> MarkdownTool.Change? {
        guard let range = Range(selection, in: source) else { return nil }
        let key: String
        let value: String
        switch self {
        case .color(let hex):
            guard Self.colors.contains(hex) else { return nil }
            key = "color"; value = hex
        case .size(let px):
            guard [13, 20].contains(px) else { return nil }
            key = "font-size"; value = "\(px)px"
        case .family(let name):
            guard Self.validFamily(name) else { return nil }
            key = "font-family"; value = "'\(name)'"
        }
        // Keep repeated edits to the same selection flat for the desktop paragraph parser.
        let end = "</span>"
        var target = selection
        var declarations: [String] = []
        let before = source[..<range.lowerBound].suffix(512)
        let start = "<span style=\""
        if source[range.upperBound...].hasPrefix(end), before.hasSuffix("\">"),
           let tag = before.range(of: start, options: .backwards) {
            let css = before[tag.upperBound...].dropLast(2)
            if !css.contains(where: { "\"<>".contains($0) }) {
                declarations = css.split(separator: ";").map(String.init).filter {
                    $0.components(separatedBy: ":")[0].trimmingCharacters(in: .whitespaces).lowercased() != key
                }
                target = NSRange(tag.lowerBound..<source.index(range.upperBound, offsetBy: end.count), in: source)
            }
        }
        declarations.append("\(key):\(value)")
        let prefix = start + declarations.joined(separator: ";") + "\">"
        let text = selection.length == 0 ? "文本" : String(source[range])
        return MarkdownTool.Change(range: target, text: prefix + text + end,
                                   selection: NSRange(location: target.location + prefix.utf16.count, length: text.utf16.count))
    }
}
