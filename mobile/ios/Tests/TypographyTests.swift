import Foundation

@main struct TypographyTests {
    static func main() throws {
        grids()
        spans()
        try fontFiles()
        print("Formula grids, UTF-16 styles and font container checks passed")
    }

    static func grids() {
        func parse(_ s: String) -> FormulaGrid? { FormulaGrid(s[...]) }
        func matrix(_ body: String) -> String { #"\begin{matrix}"# + body + #"\end{matrix}"# }
        for (name, delimiters) in ["pmatrix":"()", "bmatrix":"[]", "Bmatrix":"{}", "vmatrix":"||",
                                  "Vmatrix":"‖‖", "cases":"{", "matrix":"", "aligned":""] {
            let input = "\\begin{\(name)}中 & 2 \\\\ 3 & 4\\end{\(name)}+x"
            let grid = parse(input)!
            precondition(grid.environment == name && grid.left + grid.right == delimiters)
            precondition(grid.rows == [["中", "2"], ["3", "4"]] && input.dropFirst(grid.consumed) == "+x")
        }
        let inner = matrix(#"a&b\\c&d"#)
        let expression = #"\dfrac{\sqrt{x}}{a&b}"#
        let grid = parse(matrix(expression + "&" + inner + #"\\A\&B\\"#))!
        precondition(grid.rows == [[expression, inner], [#"A\&B"#]])
        precondition(parse(matrix(#"a\\\\b&"#))?.rows == [["a"], [""], ["b", ""]])
        precondition(parse(matrix(String(repeating: "a&", count: 255)))?.rows.first?.count == 256)
        let deep = (0..<10).reduce("x") { text, _ in matrix(text) }
        for broken in [#"\begin{matrix}"#, #"\begin{cases}a\end{matrix}"#, matrix("}"), matrix("{a"),
                       matrix(#"\begin{matrix}x\end{cases}"#), matrix(String(repeating: "&", count: 256)),
                       matrix(String(repeating: "中", count: 2800)), matrix(String(repeating: "{", count: 33) + String(repeating: "}", count: 33)), deep] {
            precondition(parse(broken) == nil)
        }
    }

    static func spans() {
        var source = "前排版📝后"
        var selection = NSRange(location: 1, length: 4)
        for tool in [SpanTool.color("#e11d48"), .size(13), .family("霞鹜文楷"), .size(20)] {
            let change = tool.change(in: source, selection: selection)!
            source.replaceSubrange(Range(change.range, in: source)!, with: change.text)
            selection = change.selection
            precondition(source[Range(selection, in: source)!] == "排版📝")
        }
        let parsed = ReaderSpan.parse(source)!
        precondition(parsed.styles.count == 3 && !source.contains("13px"))
        let style = parsed.styles[1]
        precondition(style.foreground == 0xe11d48ff && style.family == "霞鹜文楷" && style.size == 20)
        let nested = ReaderSpan.parse(#"<span style='color:#0af;font-size:99px'>x<span style='background:#1234;font-size:1'>y</span>z</span>"#)!.styles
        precondition(nested[1].size == 48 && nested[2].size == 10 && nested[3].size == 48)
        precondition(nested[2].background == 0x11223344 && nested[2].foreground == 0x00aaffff)
        precondition(ReaderSpan.parse("`\(source)`") == nil && ReaderSpan.parse(source + "</span>") == nil)
        for name in ["", " A", "a;b", "a\"b", "a\nb", "a<b", String(repeating: "中", count: 86)] {
            precondition(SpanTool.family(name).change(in: source, selection: selection) == nil)
        }
        precondition(SpanTool.size(20).change(in: "📝", selection: NSRange(location: 1, length: 0)) == nil)
        let blank = SpanTool.size(13).change(in: "", selection: NSRange(location: 0, length: 0))!
        precondition(blank.text[Range(blank.selection, in: blank.text)!] == "文本")
    }

    static func fontFiles() throws {
        let fm = FileManager.default
        let root = fm.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try fm.createDirectory(at: root, withIntermediateDirectories: false)
        defer { try? fm.removeItem(at: root) }
        for (name, header, count, accept) in [("1.TTF", "true", 12, true), ("2.otf", "OTTO", 16, true),
            ("3.ttf", "\0\u{1}\0\0", 12, true), ("4.ttc", "OTTO", 12, false),
            ("5.otf", "wOFF", 12, false), ("6.ttf", "true", 11, false)] {
            let file = root.appendingPathComponent(name)
            let data = Data(header.utf8) + Data(repeating: 0, count: count - 4)
            try data.write(to: file)
            let read = try FontContainer.read(file)
            precondition(read == (accept ? data : nil))
        }
        precondition(FontContainer.sizes.contains(67_108_864) && !FontContainer.sizes.contains(67_108_865))
    }
}
