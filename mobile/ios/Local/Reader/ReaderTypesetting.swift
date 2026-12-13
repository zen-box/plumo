import SwiftUI
import UIKit

struct ReaderCode: View {
    let language: String
    let code: String
    let size: CGFloat
    @State private var copied = false

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(language.isEmpty ? "代码" : language.uppercased()).foregroundStyle(.secondary)
                Spacer()
                Button {
                    UIPasteboard.general.string = code
                    copied = true
                } label: {
                    Label(copied ? "已复制" : "复制", systemImage: copied ? "checkmark" : "doc.on.doc")
                }
                .task(id: copied) {
                    guard copied else { return }
                    try? await Task.sleep(for: .seconds(1.5))
                    if !Task.isCancelled { copied = false }
                }
            }.font(.caption)
            ScrollView(.horizontal) {
                Text(highlighted).font(.system(size: size * 0.88, design: .monospaced))
                    .fixedSize().textSelection(.enabled).padding(.bottom, 5)
            }
        }
        .padding(12).background(Color.secondary.opacity(0.08), in: RoundedRectangle(cornerRadius: 8))
    }

    private static let tokens = ReaderPattern(#"(?m)(//[^\n]*|/\*[\s\S]*?\*/|#[^\n]*)|("(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|`[^`\n]*`)|(\b(?:0x[\da-fA-F]+|\d+(?:\.\d+)?)\b)|([\w.-]+(?=\s*:))|\b(import|from|use|package|export|public|private|protected|return|throw|throws|try|catch|guard|let|var|const|func|fn|def|function|class|struct|enum|interface|type|async|await|if|else|for|in|while|do|break|continue|case|switch|match|true|false|null|nil|self|this|new|void|static|int|string|bool|double|print|SELECT|FROM|WHERE|AND|OR)\b"#)

    private var highlighted: AttributedString {
        guard code.utf8.count < 100_000 else { return AttributedString(code) }
        let colors: [Color] = [.secondary, .green, .orange, .blue, .purple]
        var result = AttributedString()
        var end = code.startIndex
        for match in Self.tokens.regex.matches(in: code, range: NSRange(code.startIndex..., in: code)) {
            guard let range = Range(match.range, in: code),
                  let group = (1..<match.numberOfRanges).first(where: { match.range(at: $0).location != NSNotFound }) else { continue }
            result.append(AttributedString(String(code[end..<range.lowerBound])))
            var token = AttributedString(String(code[range]))
            token.foregroundColor = colors[group - 1]
            result.append(token)
            end = range.upperBound
        }
        result.append(AttributedString(String(code[end...])))
        return result
    }
}

struct ReaderFormula: View {
    let formula: String
    let size: CGFloat

    var body: some View {
        expression(formula, at: size, depth: 0)
            .fixedSize().textSelection(.enabled)
            .accessibilityElement(children: .ignore).accessibilityLabel(formula)
            .contextMenu { Button("复制公式", systemImage: "doc.on.doc") { UIPasteboard.general.string = formula } }
    }

    // Keep inline runs in one Text so they wrap and select with surrounding prose.
    private static let spans = ReaderPattern(#"`[^`]*`|(?<!\\)(?:\$([^\s$](?:[^$\n]*?[^\s$])?)\$|==([^=\n]+)==)"#)
    static func inline(_ text: String) -> AttributedString? {
        guard (text.contains("$") || text.contains("==")), !text.contains("\n"),
              !text.hasPrefix("#"), !text.hasPrefix(">"), !text.hasPrefix("- "),
              !text.contains("!["), text.utf8.count < 16_384 else { return nil }
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        func prose(_ part: Substring) -> AttributedString {
            (try? AttributedString(markdown: String(part), options: options)) ?? AttributedString(String(part))
        }
        var result = AttributedString()
        var start = text.startIndex
        for match in spans.regex.matches(in: text, range: NSRange(text.startIndex..., in: text)) {
            guard let range = Range(match.range, in: text), text[range].first != "`" else { continue }
            result.append(prose(text[start..<range.lowerBound]))
            if let math = Range(match.range(at: 1), in: text) {
                var span = AttributedString(linear(String(text[math])))
                span.inlinePresentationIntent = .emphasized
                result.append(span)
            } else if let mark = Range(match.range(at: 2), in: text) {
                var span = prose(text[mark])
                span.backgroundColor = Color.yellow.opacity(0.42)
                result.append(span)
            }
            start = range.upperBound
        }
        guard start != text.startIndex else { return nil }
        result.append(prose(text[start...]))
        return result
    }

    private static let symbols = ["alpha":"α", "beta":"β", "gamma":"γ", "delta":"δ", "epsilon":"ε", "theta":"θ", "lambda":"λ", "mu":"μ", "pi":"π", "rho":"ρ", "sigma":"σ", "phi":"φ", "omega":"ω", "Delta":"Δ", "Sigma":"Σ", "Omega":"Ω", "infty":"∞", "sum":"∑", "prod":"∏", "int":"∫", "partial":"∂", "nabla":"∇", "le":"≤", "leq":"≤", "ge":"≥", "geq":"≥", "neq":"≠", "approx":"≈", "pm":"±", "times":"×", "cdot":"·", "div":"÷", "to":"→", "rightarrow":"→", "Rightarrow":"⇒", "in":"∈", "forall":"∀", "exists":"∃", "left":"", "right":"", "quad":"　", "sin":"sin", "cos":"cos", "tan":"tan", "log":"log", "lim":"lim", "ln":"ln"]
    private static let command = ReaderPattern(#"\\([a-zA-Z]+)|([_^])(?:\{([^{}]+)\}|([a-zA-Z0-9+-]))"#)
    private static let fraction = ReaderPattern(#"\\frac\{([^{}]*)\}\{([^{}]*)\}"#)
    private static let root = ReaderPattern(#"\\sqrt\{([^{}]*)\}"#)

    static func linear(_ source: String) -> String {
        let full = NSRange(source.startIndex..., in: source)
        let fractions = fraction.regex.stringByReplacingMatches(in: source, range: full, withTemplate: "($1)⁄($2)")
        let text = root.regex.stringByReplacingMatches(in: fractions, range: NSRange(fractions.startIndex..., in: fractions), withTemplate: "√($1)")
        var result = ""
        var start = text.startIndex
        for match in command.regex.matches(in: text, range: NSRange(text.startIndex..., in: text)) {
            guard let range = Range(match.range, in: text) else { continue }
            result += text[start..<range.lowerBound]
            let token = String(text[range])
            if token.first == "\\" {
                result += symbols[String(token.dropFirst())] ?? token
            } else {
                let table = Array(token.first == "^" ? "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻ⁿⁱ" : "₀₁₂₃₄₅₆₇₈₉₊₋ₙᵢ")
                let values = token.dropFirst().filter { $0 != "{" && $0 != "}" }
                let digits = Array("0123456789+-ni")
                let mapped = values.compactMap { digits.firstIndex(of: $0).map { table[$0] } }
                result += mapped.count == values.count ? String(mapped) : token
            }
            start = range.upperBound
        }
        return result + text[start...]
    }

    // Parse balanced arguments, including nested fractions and radicals. Limit view depth for untrusted notes.
    private func expression(_ input: String, at size: CGFloat, depth: Int) -> AnyView {
        func plain(_ s: String) -> AnyView {
            AnyView(Text(verbatim: Self.linear(s)).font(.system(size: size, design: .serif)))
        }
        guard depth < 8, input.utf8.count <= 2048 else { return plain(input) }
        var rest = input[...]
        var row: [AnyView] = []
        var pending = ""
        func flush() {
            if !pending.isEmpty { row.append(plain(pending)); pending = "" }
        }
        func argument() -> String? {
            while rest.first == " " { rest.removeFirst() }
            guard rest.first == "{" else { return nil }
            rest.removeFirst()
            let begin = rest.startIndex
            var nesting = 1
            for index in rest.indices {
                if rest[index] == "{" { nesting += 1 }
                if rest[index] == "}" { nesting -= 1 }
                if nesting == 0 {
                    let value = String(rest[begin..<index])
                    rest = rest[rest.index(after: index)...]
                    return value
                }
            }
            return nil
        }
        while !rest.isEmpty {
            if rest.hasPrefix("\\begin{") {
                guard let grid = FormulaGrid(rest) else { return plain(input) }
                flush()
                rest = rest.dropFirst(grid.consumed)
                let height = size * min(8, max(1.4, CGFloat(grid.rows.count) * 1.3))
                let aligned = grid.environment == "aligned"
                let cases = grid.environment == "cases"
                row.append(AnyView(HStack(spacing: 3) {
                    if !grid.left.isEmpty { Text(grid.left).font(.system(size: height, design: .serif)) }
                    Grid(horizontalSpacing: aligned ? 2 : size * 0.65, verticalSpacing: size * 0.25) {
                        ForEach(grid.rows.indices, id: \.self) { r in
                            GridRow {
                                ForEach(grid.rows[r].indices, id: \.self) { c in
                                    expression(grid.rows[r][c], at: size, depth: depth + 1)
                                        .gridColumnAlignment(aligned && c.isMultiple(of: 2) ? .trailing : (cases || aligned ? .leading : .center))
                                }
                            }
                        }
                    }
                    if !grid.right.isEmpty { Text(grid.right).font(.system(size: height, design: .serif)) }
                }))
                continue
            }
            let longFraction = rest.hasPrefix("\\dfrac") || rest.hasPrefix("\\tfrac")
            let frac = longFraction || rest.hasPrefix("\\frac")
            if frac || rest.hasPrefix("\\sqrt") {
                flush()
                rest = rest.dropFirst(longFraction ? 6 : 5)
                guard let top = argument() else { return plain(input) }
                if frac {
                    guard let bottom = argument() else { return plain(input) }
                    let numerator = expression(top, at: size * 0.9, depth: depth + 1)
                    let denominator = expression(bottom, at: size * 0.9, depth: depth + 1)
                    row.append(AnyView(VStack(spacing: 3) { numerator; denominator }
                        .padding(.horizontal, 3).overlay { Rectangle().frame(height: 1) }))
                } else {
                    let value = expression(top, at: size, depth: depth + 1)
                    row.append(AnyView(HStack(spacing: 0) {
                        Text("√").font(.system(size: size * 1.35, design: .serif))
                        value.padding(.top, 1).overlay(alignment: .top) { Rectangle().frame(height: 1) }
                    }))
                }
            } else { pending.append(rest.removeFirst()) }
        }
        flush()
        return AnyView(HStack(spacing: 2) { ForEach(row.indices, id: \.self) { row[$0] } })
    }
}

struct ReaderTypography {
    let catalog: VaultFontCatalog
    let face: String
    let pointSize: CGFloat
    let scale: CGFloat

    var design: Font.Design { Typeface(rawValue: face)?.design ?? .default }
    var name: String? { catalog.resolve(face) }

    func font(size: CGFloat, family: String? = nil) -> Font {
        if let resolved = family.flatMap({ catalog.resolve($0) }) ?? name {
            return .custom(resolved, fixedSize: size)
        }
        return .system(size: size, design: design)
    }

    private func color(_ rgba: UInt32) -> Color {
        Color(red: Double(rgba >> 24) / 255, green: Double((rgba >> 16) & 255) / 255,
              blue: Double((rgba >> 8) & 255) / 255, opacity: Double(rgba & 255) / 255)
    }

    func styled(_ source: String) -> AttributedString? {
        guard let parsed = ReaderSpan.parse(source) else { return ReaderFormula.inline(source) }
        var markdown = parsed.markdown
        var base = pointSize
        let level = markdown.prefix(while: { $0 == "#" }).count
        let heading = (1...6).contains(level) && markdown.dropFirst(level).first == " "
        if heading {
            markdown.removeFirst(level + 1)
            let sizes: [CGFloat] = [2, 1.5, 1.25, 1, 0.875, 0.85]
            base *= sizes[level - 1]
        }
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        let prose = ReaderFormula.inline(markdown) ?? (try? AttributedString(markdown: markdown, options: options)) ?? AttributedString(markdown)
        let parts = prose.characters.split(separator: ReaderSpan.boundary, omittingEmptySubsequences: false)
        guard parts.count == parsed.styles.count else { return nil }
        var result = AttributedString()
        for (part, style) in zip(parts, parsed.styles) where !part.isEmpty {
            var run = AttributedString(prose[part.startIndex..<part.endIndex])
            if let foreground = style.foreground { run.foregroundColor = color(foreground) }
            if let background = style.background { run.backgroundColor = color(background) }
            if heading || style.size != nil || style.family != nil {
                let type = font(size: style.size.map { CGFloat($0) * scale } ?? base, family: style.family)
                run.font = heading ? type.bold() : type
            }
            result.append(run)
        }
        return result
    }
}
