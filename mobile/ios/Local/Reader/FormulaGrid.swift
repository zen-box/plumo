import Foundation

// Balanced TeX environments used by the desktop renderer. Keep cell contents intact
// so fractions, escaped separators and nested matrices can be laid out recursively.
struct FormulaGrid {
    let left: String
    let right: String
    let environment: String
    let rows: [[String]]
    let consumed: Int

    static let delimiters = ["pmatrix": ("(", ")"), "bmatrix": ("[", "]"), "Bmatrix": ("{", "}"),
                             "vmatrix": ("|", "|"), "Vmatrix": ("‖", "‖"), "matrix": ("", ""),
                             "cases": ("{", ""), "aligned": ("", "")]

    init?(_ source: Substring) {
        guard source.hasPrefix("\\begin{"), source.utf8.count <= 8192 else { return nil }
        var rest = source
        func tag(_ prefix: String) -> String? {
            guard rest.hasPrefix(prefix), let end = rest.firstIndex(of: "}") else { return nil }
            let name = String(rest[..<end].dropFirst(prefix.count))
            rest = rest[rest.index(after: end)...]
            return name
        }
        guard let env = tag("\\begin{"), let pair = Self.delimiters[env] else { return nil }
        var nested: [(String, Int)] = []
        var depth = 0, cells = 0
        var table = [[String]](), row = [String]()
        var start = rest.startIndex
        func pushCell() {
            row.append(source[start..<rest.startIndex].trimmingCharacters(in: .whitespacesAndNewlines))
            cells += 1
        }
        while !rest.isEmpty {
            guard cells < 256, depth <= 32, nested.count <= 8 else { return nil }
            if rest.hasPrefix("\\begin{") {
                guard let sub = tag("\\begin{"), Self.delimiters[sub] != nil else { return nil }
                nested.append((sub, depth))
            } else if rest.hasPrefix("\\end{") {
                if let (sub, level) = nested.popLast() {
                    guard depth == level, tag("\\end{") == sub else { return nil }
                    continue
                }
                guard depth == 0 else { return nil }
                pushCell()
                guard tag("\\end{") == env else { return nil }
                if row != [""] || table.isEmpty { table.append(row) }
                (left, right) = pair
                environment = env
                rows = table
                consumed = source.distance(from: source.startIndex, to: rest.startIndex)
                return
            } else if nested.isEmpty, depth == 0, rest.first == "&" || rest.hasPrefix("\\\\") {
                pushCell()
                if rest.first == "&" { rest.removeFirst() }
                else { table.append(row); row = []; rest.removeFirst(2) }
                start = rest.startIndex
            } else {
                switch rest.removeFirst() {
                case "\\": if !rest.isEmpty { rest.removeFirst() }
                case "{": depth += 1
                case "}": depth -= 1; if depth < 0 { return nil }
                default: break
                }
            }
        }
        return nil
    }
}
