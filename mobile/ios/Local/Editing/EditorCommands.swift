import Foundation

struct EditorBlock: Identifiable, Equatable {
    let title: String
    let detail: String
    let keywords: String
    let snippet: String
    var id: String { title }

    private init(_ title: String, _ detail: String, _ keywords: String, _ snippet: String) {
        self.title = title
        self.detail = detail
        self.keywords = keywords
        self.snippet = snippet
    }

    static let all: [EditorBlock] = [
        .init("一级标题", "大标题 #", "h1 bt biaoti title heading 1 large heading", "# "),
        .init("二级标题", "中标题 ##", "h2 bt biaoti title heading 2 medium heading", "## "),
        .init("三级标题", "小标题 ###", "h3 bt biaoti title heading 3 small heading", "### "),
        .init("任务列表", "可勾选待办 - [ ]", "todo task list rw renwu checklist", "- [ ] "),
        .init("无序列表", "项目符号 -", "ul bullet list lb liebiao bulleted list", "- "),
        .init("有序列表", "编号列表 1.", "ol numbered list lb liebiao ordered list", "1. "),
        .init("表格", "3 列 Markdown 表格", "table bg biaoge 3-column", "| 列 1 | 列 2 | 列 3 |\n| --- | --- | --- |\n|  |  |  |\n"),
        .init("代码块", "多行代码围栏", "code block dm daima fenced", "```\n\n```\n"),
        .init("数学公式", "块级公式 $$", "math block latex gs gongshi formula display", "$$\nE = mc^2\n$$\n"),
        .init("Mermaid 图表", "流程图 ```mermaid", "mermaid chart flow diagram lct liuchengtu flowchart", "```mermaid\nflowchart LR\n  A[开始] --> B[处理] --> C[完成]\n```\n"),
        .init("提示块", "绿色提示 > [!TIP]", "tip callout ts tishi green", "> [!TIP]\n> "),
        .init("备注块", "蓝色备注 > [!NOTE]", "note callout bz beizhu blue", "> [!NOTE]\n> "),
        .init("警告块", "橙色警告 > [!WARNING]", "warn warning callout jg jinggao amber", "> [!WARNING]\n> "),
        .init("引用", "块级引用 >", "quote yy yinyong blockquote", "> "),
        .init("分割线", "水平分隔线 ---", "hr divider fgx fengexian horizontal rule", "---\n")
    ]
}

struct EditorPalette: Equatable {
    let range: NSRange
    let matches: [EditorBlock]
    var selected = 0

    static func detect(in source: NSString, selection: NSRange) -> EditorPalette? {
        guard selection.length == 0, selection.location > 0, selection.location <= source.length else { return nil }
        let line = source.lineRange(for: selection)
        let prefix = source.substring(with: NSRange(location: line.location, length: selection.location - line.location))
        let command = prefix.drop(while: { $0 == " " || $0 == "\t" })
        guard command.first == "/" || command.first == "、" else { return nil }
        let query = command.dropFirst().lowercased()
        guard query.unicodeScalars.count <= 16, !query.contains(where: \.isWhitespace) else { return nil }
        let matches = EditorBlock.all.filter {
            query.isEmpty || $0.title.lowercased().contains(query) || $0.detail.lowercased().contains(query) || $0.keywords.contains(query)
        }
        guard !matches.isEmpty else { return nil }
        let length = command.utf16.count
        return EditorPalette(range: NSRange(location: selection.location - length, length: length), matches: matches)
    }
}

enum EditorLocation {
    // Use NSString line endings (including CRLF), counting the trailing empty line.
    static func caret(line: Int, in source: NSString) -> NSRange {
        var position = 0
        var current = 1
        while current < line && position < source.length {
            var end = 0
            var contents = 0
            source.getLineStart(nil, end: &end, contentsEnd: &contents, for: NSRange(location: position, length: 0))
            if contents == end { break }
            position = end
            current += 1
        }
        return NSRange(location: position, length: 0)
    }
}
