import Foundation

// Parse only Plumo's inline formatting, never load HTML or execute CSS.
struct ReaderSpan {
    var foreground: UInt32?
    var background: UInt32?
    var family: String?
    var size: Double?

    private static let tags = try! NSRegularExpression(
        pattern: #"(?i)`+[^`]*`+|(?<!\\)(?:<span\s+style\s*=\s*(?:"([^"<>]{1,1024})"|'([^'<>]{1,1024})')\s*>|</span\s*>)"#)
    static let boundary: Character = "\u{E000}"

    // Leave boundaries in the Markdown stream so emphasis and links can cross style changes.
    static func parse(_ text: String) -> (markdown: String, styles: [Self])? {
        guard text.utf8.count < 131_072, text.localizedCaseInsensitiveContains("<span"), !text.contains(boundary) else { return nil }
        var stack = [Self]()
        var styles = [Self()]
        var start = text.startIndex
        var markdown = ""
        for token in tags.matches(in: text, range: NSRange(text.startIndex..., in: text)) {
            guard let range = Range(token.range, in: text), text[range].first != "`" else { continue }
            guard stack.count < 64, styles.count < 4096 else { return nil }
            if let css = Range(token.range(at: 1), in: text) ?? Range(token.range(at: 2), in: text) {
                var style = stack.last ?? Self()
                style.apply(text[css])
                stack.append(style)
            } else if stack.popLast() == nil { return nil }
            markdown += text[start..<range.lowerBound]
            markdown.append(boundary)
            styles.append(stack.last ?? Self())
            start = range.upperBound
        }
        guard stack.isEmpty, styles.count > 1 else { return nil }
        markdown += text[start...]
        return (markdown, styles)
    }

    private mutating func apply(_ css: Substring) {
        for declaration in css.split(separator: ";") {
            let pair = declaration.split(separator: ":", maxSplits: 1)
            guard pair.count == 2 else { continue }
            let value = pair[1].trimmingCharacters(in: .whitespacesAndNewlines)
            switch pair[0].trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
            case "color": foreground = Self.rgba(value) ?? foreground
            case "background", "background-color": background = Self.rgba(value) ?? background
            case "font-family":
                let name = value.trimmingCharacters(in: CharacterSet(charactersIn: "'\"")).trimmingCharacters(in: .whitespaces)
                if SpanTool.validFamily(name) { family = name }
            case "font-size":
                let number = value.hasSuffix("px") ? String(value.dropLast(2)) : value
                if let px = Double(number.trimmingCharacters(in: .whitespaces)), px.isFinite { size = min(48, max(10, px)) }
            default: break
            }
        }
    }

    private static func rgba(_ value: String) -> UInt32? {
        var digits = value.hasPrefix("#") ? String(value.dropFirst()) : value
        guard digits.allSatisfy(\.isHexDigit) else { return nil }
        if digits.count == 3 || digits.count == 4 { digits = digits.map { "\($0)\($0)" }.joined() }
        if digits.count == 6 { digits += "ff" }
        return digits.count == 8 ? UInt32(digits, radix: 16) : nil
    }
}
