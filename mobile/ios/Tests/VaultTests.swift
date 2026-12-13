import Foundation

@main struct VaultTests {
    static func main() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let io = VaultIO(root)
        let first = try await io.scan()
        precondition(first.notes.isEmpty)
        for path in ["..", "../x", "/test", "one/../two", "a//b", "assets", "node_modules", ".plumo", "a\\b", "a\0b"] {
            precondition((try? io.paths.url(path)) == nil)
        }
        for name in [".", "..", "", "   ", "a/b", "a\\b", "a\nb", "全部笔记", "未归档", "TEST", String(repeating:"a",count:61)] {
            precondition((try? LibraryRules.folderName(name, excluding: ["test"])) == nil)
        }
        precondition(LibraryRules.filename(".") == "未命名笔记.md")
        precondition(LibraryRules.filename("a/b.md") == "a-b.md")
        precondition(LibraryRules.filename(String(repeating:"中",count:300)).utf8.count <= 203)
        for bytes: [UInt8] in [[0xef,0xbb,0xbf,65],[0xff,0xfe,65,0],[0xfe,0xff,0,65],[65]] {
            precondition((try? LibraryRules.decode(Data(bytes))) == "A")
        }
        for bytes: [UInt8] in [[0xff],[0],[0xff,0xfe,65]] { precondition((try? LibraryRules.decode(Data(bytes))) == nil) }
        let max = Data(repeating: 65, count: LibraryRules.maximumBytes)
        precondition((try? LibraryRules.decode(max)) != nil)
        precondition((try? LibraryRules.decode(max + Data([65]))) == nil)
        try await io.mkdir("Work")
        let doc = "# 标题\r\n\r\n内容 📝\r\n"
        let path = try await io.create(in: "Work", text: doc, name: "测试.md")
        let notes = try await io.scan()
        precondition(notes.notes.first?.rel == "Work/测试.md" && notes.notes.first?.title == "标题")
        let search = try await io.search("内容")
        precondition(search.first?.line == 2)
        let stats = try MobileAPI.stats(doc)
        precondition(stats.headings.first?.line == 0 && stats.blocks == 2)
        let live: LiveDocument = try MobileAPI.request("blocks", ["text":doc])
        precondition(live.text == doc && live.parts.last?.line == 3)
        do { try await io.save(path, text: "bad", expected: "stale"); fatalError() } catch {}
        do { try await io.save(path, text: "a\0b", expected: doc); fatalError() } catch {}
        let kept = try await io.read(path)
        precondition(kept == doc)
        let moved = try await io.move(path, to: "")
        try await io.trash(moved)
        let items = try await io.trashItems()
        precondition(items.count == 1)
        try await io.restore(items[0], erase: false)
        let restored = try await io.read(moved)
        precondition(restored == doc)
        let encrypted = VaultIO(root, key: Data(repeating: 8, count: 32).base64EncodedString())
        try await encrypted.save(moved, text: doc, expected: doc)
        let decrypted = try await encrypted.read(moved)
        precondition(decrypted == doc)
        do { _ = try await io.read(moved); fatalError() } catch {}
        let themes: [VaultTheme] = try MobileAPI.value(plumo_themes_load(root.path))
        precondition(themes.count >= 4)
        let _: Bool = try MobileAPI.request("samplePlugin", ["root":root.path])
        let plugins: [ExtensionInfo] = try MobileAPI.request("plugins", ["root":root.path,"hashes":[String:String]()])
        precondition(plugins.count == 1 && !plugins[0].enabled)
        let plugin = plugins[0]
        let outputs = try MobileAPI.plugins(root, hashes:[plugin.id:plugin.hash], file:moved, source:doc, stats:stats, dirty:false)
        precondition(outputs.first?.statusBar != nil)
        let prompts: [WritingPrompt] = try MobileAPI.request("prompts")
        precondition(prompts.count == 5)
        try await protectionAndTrash(io, encrypted, root)
        try writingAndReading(root)
        let disabled = try MobileAPI.plugins(root, hashes: [:], file: moved, source: doc, stats: stats, dirty: false)
        precondition(disabled.isEmpty)
        let script = root.appendingPathComponent(".plumo/plugins/word-goal/main.js")
        try Data("// changed".utf8).write(to: script)
        let updated: [ExtensionInfo] = try MobileAPI.request("plugins", ["root": root.path, "hashes": [plugin.id: plugin.hash]])
        precondition(updated.count == 1 && updated[0].tampered && !updated[0].enabled)
        let rejected = try MobileAPI.plugins(root, hashes: [plugin.id: plugin.hash], file: moved, source: doc, stats: stats, dirty: true)
        precondition(rejected.isEmpty)
        let nodes = #"{"type":"column","children":[{"type":"text","text":"T"},{"type":"markdown","content":"*a*"},{"type":"badge","label":"B"},{"type":"row","children":[{"type":"divider"}]},{"type":"progress","value":0.5},{"type":"list","items":[{"type":"button","label":"复制","action":"copy","payload":"a"}]}]}"#
        let tree = try JSONDecoder().decode(PluginNode.self, from: Data(nodes.utf8))
        precondition(tree.children?.last?.items?.first?.payload == "a")
        print("Swift + Rust vault, conflict, encryption, trash, search, blocks, reader, diagrams, themes, plugin and offline AI checks passed")
    }

    static func protectionAndTrash(_ plain: VaultIO, _ sealed: VaultIO, _ root: URL) async throws {
        let salt = Data(repeating: 1, count: 16).base64EncodedString()
        func derive(_ password: String) throws -> String {
            try MobileAPI.request("derive", ["password": password, "salt": salt])
        }
        let key = try derive("测试密码一二三四")
        let key2 = try derive("测试密码一二三四")
        let other = try derive("测试密码五六七八")
        precondition(key == key2 && key != other && Data(base64Encoded: key)?.count == 32)
        let empty = try await sealed.create(in: "", name: "空.md")
        let raw = try Data(contentsOf: root.appendingPathComponent(empty))
        let blank = try await sealed.read(empty)
        precondition(!raw.isEmpty && blank.isEmpty)
        do { _ = try await plain.read(empty); fatalError("plaintext read of encrypted blank") } catch {}
        try await sealed.save(empty, text: "正文", expected: "")
        try await sealed.save(empty, text: "", expected: "正文")
        let single = try await plain.create(in: "Work", text: "一篇", name: "one.md")
        try await plain.trash("Work")
        let items = try await plain.trashItems()
        precondition(items.count == 1 && items[0].hasSuffix("/Work"))
        try await plain.mkdir("Work")
        do { try await plain.restore(items[0], erase: false); fatalError("overwrote folder") } catch {}
        _ = try await plain.rename("Work", name: "Other", folder: true)
        let deleted = try await plain.create(in: "", text: "另一篇", name: "two.md")
        try await plain.trash(deleted)
        let wrong = VaultIO(root, key: other)
        let foreign = try await wrong.create(in: "", text: "独立密钥", name: "foreign.md")
        do { try await sealed.convert(encrypt: true); fatalError("wrong key accepted") } catch {}
        let stillForeign = try await wrong.read(foreign)
        precondition(stillForeign == "独立密钥")
        try await wrong.trash(foreign)
        let all = try await wrong.trashItems()
        try await wrong.restore(all.first { $0.hasSuffix("/" + foreign) }!, erase: true)
        try await sealed.convert(encrypt: true)
        let both = try await sealed.trashItems()
        precondition(both.count == 2)
        for item in both { try await sealed.restore(item, erase: false) }
        for path in [single, deleted, empty] {
            do { _ = try await plain.read(path); fatalError("plaintext remained: \(path)") } catch {}
        }
        let restored = try await sealed.read(single)
        precondition(restored == "一篇")
        try await sealed.trash("Work")
        try await sealed.convert(encrypt: false)
        let bins = try await plain.trashItems()
        try await plain.restore(bins[0], erase: false)
        let texts = try await [plain.read(single), plain.read(deleted), plain.read(empty)]
        precondition(texts == ["一篇", "另一篇", ""])
        let link = root.appendingPathComponent("Alias")
        if (try? FileManager.default.createSymbolicLink(at: link, withDestinationURL: root.appendingPathComponent("Work"))) != nil {
            precondition((try? plain.paths.url("Alias/one.md")) == nil)
            try FileManager.default.removeItem(at: link)
            print("Symlink check passed")
        } else { print("Symlink creation unavailable; skipped") }
    }

    static func writingAndReading(_ root: URL) throws {
        let file = root.appendingPathComponent("a.md")
        let text = "甲📝乙\r\n\r\n二段\r\n"
        let context = WritingContext(vaultID: "test", file: file, source: text, selection: NSRange(location: 1, length: 2))
        let input = try context.input(selectedOnly: true)
        precondition(input.text == "📝")
        for range in [NSRange(location: NSNotFound, length: 2), NSRange(location: 2, length: 1), NSRange(location: 0, length: Int.max), NSRange(location: 1, length: 0)] {
            precondition((try? WritingInput(text, file: file, selection: range)) == nil)
        }
        try input.validate(current: text, file: file)
        for (current, url) in [(text, root), (text + " ", file)] {
            precondition((try? input.validate(current: current, file: url)) == nil)
            precondition((try? input.applying("abc", append: false, current: current, file: url)) == nil)
        }
        for invalid in ["", "a\0b"] { precondition((try? input.applying(invalid, append: true, current: text, file: file)) == nil) }
        let (updated, selection) = try input.applying("新📝", append: false, current: text, file: file)
        precondition(updated == "甲新📝乙\r\n\r\n二段\r\n" && selection == NSRange(location: 1, length: 3))
        let (appended, span) = try input.applying("加", append: true, current: text, file: file)
        precondition(appended.hasPrefix("甲📝\r\n\r\n加乙") && span.location == 7)
        let full = try WritingInput("甲\n乙", file: file, selection: nil)
        let lf = try full.applying("丙", append: true, current: full.original, file: file)
        precondition(lf.0 == "甲\n乙\n\n丙" && lf.1.location == 5)
        var config = WritingConfig()
        _ = try config.fields()
        for invalid in ["", "file:///tmp", "https://user@example.org/", "http://example.org?a=b", "https://example.org#test"] {
            config.baseURL = invalid
            precondition((try? config.fields()) == nil)
        }
        let live: LiveDocument = try MobileAPI.request("blocks", ["text": text])
        precondition(live.parts.count == 2 && live.offset(at: 1) == 8)
        let added = live.addingParagraph()
        precondition(added.text == text + "\r\n" && added.parts.last?.line == 5 && added.addingParagraph().parts.count == 3)
        let blank: LiveDocument = try MobileAPI.request("blocks", ["text": ""])
        precondition(blank.addingParagraph().parts.count == 1)
        let gantt = ReaderDiagram("gantt\ntitle 项目\ndateFormat YYYY-MM-DD\n准备:done, 1d\nsection 阶段二\n发布:active, 12:30, 2d")
        precondition(gantt?.title == "项目" && gantt?.tasks.first?.section == "默认" && gantt?.tasks.last?.section == "阶段二" && gantt?.tasks.last?.meta == "active, 12:30, 2d")
        precondition(ReaderDiagram("gantt\ntitle 无任务") == nil)
        let graph = ReaderDiagram("graph LR\nsubgraph 测试\nA[甲] --- B[乙] --> C\nend")
        precondition(graph?.groups[1] == "测试" && graph?.edges.first?.directed == false && graph?.positions().count == 3)
        precondition(ReaderDiagram("pie title 测试\n甲: 1\n\"乙\": 2")?.slices.count == 2)
        precondition(ReaderDiagram("sequenceDiagram\nparticipant A as 甲\nA-->>B: 请求")?.edges.first?.dashed == true)
        precondition(ReaderDiagram("stateDiagram-v2\n[*] --> 开始\n开始 --> [*]")?.edges.count == 2)
        var md = "---\r\ntitle: 例\r\n---\n# 正文\r\n  - [ ] 待办\n```\n- [ ] 代码\n```"
        let blocks = ReaderDocument(md).blocks
        let tasks = blocks.compactMap { block -> ReaderTask? in if case let .task(task) = block.content { return task }; return nil }
        precondition(tasks.count == 1)
        tasks[0].toggle(in: &md); tasks[0].toggle(in: &md)
        precondition(md.contains("正文\r\n  - [x] 待办\n") && md.contains("- [ ] 代码"))
        let palette = EditorPalette.detect(in: "  /todo", selection: NSRange(location: 7, length: 0))
        precondition(palette?.matches.first?.snippet == "- [ ] ")
        precondition(EditorLocation.caret(line: 2, in: "中📝\r\n行").location == 5)
    }
}
