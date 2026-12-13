// Run: swiftc Local/MarkdownTool.swift Tests/main.swift -o /tmp/plumo-format && /tmp/plumo-format
import Foundation

func check(_ tool: MarkdownTool, _ text: String, _ offset: Int, _ count: Int,
           _ expected: String, _ start: Int, _ length: Int) {
    let edit = tool.change(in: text, selection: NSRange(location: offset, length: count))!
    let actual = (text as NSString).replacingCharacters(in: edit.range, with: edit.text)
    precondition(actual == expected && edit.selection == NSRange(location: start, length: length),
                 "\(tool): \(actual.debugDescription), \(edit.selection)")
}

check(.bold, "📝中文", 2, 2, "📝**中文**", 4, 2)
check(.bold, "📝**中文**", 4, 2, "📝中文", 2, 2)
check(.italic, "", 0, 0, "__", 1, 0)
check(.task, "甲\n乙\n丙", 0, 3, "- [ ] 甲\n- [ ] 乙\n丙", 6, 9)
check(.task, "- [ ] 甲\n- [ ] 乙\n丙", 6, 9, "甲\n乙\n丙", 0, 3)
check(.quote, "甲\r\n乙", 0, 4, "> 甲\r\n> 乙", 2, 6)
check(.bullet, "甲\n", 2, 0, "甲\n- ", 4, 0)
check(.heading, "abc", 1, 0, "## abc", 4, 0)
check(.code, "中文", 0, 2, "`中文`", 1, 2)
check(.link, "📝", 0, 2, "[📝](https://)", 5, 8)
precondition(MarkdownTool.bold.change(in: "📝", selection: NSRange(location: 1, length: 0)) == nil)
print("11 formatting checks passed")
