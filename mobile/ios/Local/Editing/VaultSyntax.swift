import UIKit

@MainActor
enum VaultSyntax {
    private struct Rule {
        let regex: NSRegularExpression
        let color: UIColor
        init(_ pattern: String, _ color: UIColor) {
            regex = try! NSRegularExpression(pattern: pattern, options: .anchorsMatchLines)
            self.color = color
        }
    }

    private static let rules = [
        Rule(#"^[ \t]{0,3}#{1,6}(?:[ \t].*)?$"#, .systemTeal),
        Rule(#"^[ \t]*>.*$"#, .secondaryLabel),
        Rule(#"^[ \t]*(?:[-+*]|\d+[.)])[ \t]+(?:\[[ xX]\])?"#, .systemOrange),
        Rule(#"^[ \t]*(?:-{3,}|\*{3,}|_{3,})[ \t]*$|\|"#, .tertiaryLabel),
        Rule(#"\*\*[^*\r\n]+\*\*|__[^_\r\n]+__|~~[^~\r\n]+~~"#, .systemIndigo),
        Rule(#"(?<!\*)\*[^*\r\n]+\*(?!\*)|(?<!_)_[^_\r\n]+_(?!_)"#, .systemPurple),
        Rule(#"==[^=\r\n]+==|\$[^$\r\n]+\$"#, .systemOrange),
        Rule(#"!?\[[^\]\r\n]*\]\([^\)\r\n]*\)|\[\[[^\]\r\n]+\]\]|\[![A-Za-z]+\]"#, .systemBlue),
        Rule(#"`[^`\r\n]+`"#, .systemGreen),
        Rule(#"(?s)^[ \t]{0,3}(```|~~~|\$\$).*?(?:^[ \t]{0,3}\1[ \t]*$|\z)"#, .systemGreen)
    ]

    // Keep the source plain. Attribute-only edits avoid assigning attributedText,
    // which resets UIKit's insertion point and can break active undo groups.
    static func apply(to view: VaultTextView) {
        let storage = view.textStorage
        guard storage.length > 0, view.markedTextRange == nil else { return }
        let string = storage.string
        var range = NSRange(location: 0, length: storage.length)
        if storage.length > 80_000 {
            let top = view.closestPosition(to: CGPoint(x: view.bounds.minX, y: view.bounds.minY))
            let offset = top.map { view.offset(from: view.beginningOfDocument, to: $0) } ?? view.selectedRange.location
            let start = max(0, min(storage.length, offset) - 8_192)
            range = NSRange(location: start, length: min(24_576, storage.length - start))
            range = (string as NSString).rangeOfComposedCharacterSequences(for: range)
        }
        storage.beginEditing()
        storage.addAttribute(.foregroundColor, value: UIColor.label, range: range)
        for rule in rules {
            rule.regex.enumerateMatches(in: string, options: [.withoutAnchoringBounds], range: range) { match, _, _ in
                if let match { storage.addAttribute(.foregroundColor, value: rule.color, range: match.range) }
            }
        }
        storage.endEditing()
        view.typingAttributes[.foregroundColor] = UIColor.label
    }
}
