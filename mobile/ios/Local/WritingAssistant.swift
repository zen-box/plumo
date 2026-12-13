import Foundation

struct WritingConfig: Codable, Equatable {
    var enabled = false
    var baseURL = "https://api.deepseek.com/v1"
    var apiKey = ""
    var model = "deepseek-chat"
    var prompts: [WritingPrompt] = []

    func fields() throws -> [String: Any] {
        let base = baseURL.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let url = URLComponents(string: base), let host = url.host, !host.isEmpty,
              ["http", "https"].contains(url.scheme ?? ""), url.user == nil, url.password == nil,
              url.query == nil, url.fragment == nil, !model.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            throw PlumoError.core("请检查服务地址和模型名称。")
        }
        return ["baseUrl": base, "enabled": enabled, "model": model, "apiKey": apiKey]
    }
    func test() throws -> Int {
        try MobileAPI.request("testAI", ["config": try fields()])
    }
    func complete(_ task: String, input: WritingInput) throws -> String {
        guard enabled else { throw PlumoError.core("请先开启 AI 写作。") }
        let result: String = try MobileAPI.request("complete", ["config": try fields(), "instruction": task, "text": input.text])
        guard !result.isEmpty, !result.utf8.contains(0) else { throw PlumoError.core("返回内容为空或包含无效字符。") }
        return result
    }
}

struct WritingContext: Identifiable {
    let id = UUID()
    let vaultID: String
    let file: URL
    let source: String
    let selection: NSRange?

    func input(selectedOnly: Bool) throws -> WritingInput {
        if selectedOnly && selection == nil { throw PlumoError.core("请重新选择文字。") }
        return try WritingInput(source, file: file, selection: selectedOnly ? selection : nil)
    }
}

struct WritingInput {
    let original: String
    let range: NSRange
    let file: URL
    var text: String { (original as NSString).substring(with: range) }
    init(_ source: String, file: URL, selection: NSRange?) throws {
        let range = selection ?? NSRange(location: 0, length: source.utf16.count)
        guard range.location >= 0, range.location < source.utf16.count, range.length > 0,
              range.length <= source.utf16.count - range.location, Range(range, in: source) != nil else {
            throw PlumoError.core("内容为空或选区已失效，请重新选择。")
        }
        self.file = file; original = source; self.range = range
    }
    func validate(current: String, file: URL) throws {
        guard self.file == file, current.utf8.elementsEqual(original.utf8) else {
            throw PlumoError.core("笔记已切换或正文已变化，未发送。请重新打开 AI 写作。")
        }
    }
    func applying(_ result: String, append: Bool, current: String, file: URL) throws -> (String, NSRange) {
        guard self.file == file, current.utf8.elementsEqual(original.utf8), !result.utf8.contains(0), !result.isEmpty else {
            throw PlumoError.core("原文或结果已变化，未修改笔记。请先复制结果。")
        }
        let target = append ? NSRange(location: NSMaxRange(range), length: 0) : range
        let gap = append ? (original.contains("\r\n") ? "\r\n\r\n" : "\n\n") : ""
        let updated = (original as NSString).replacingCharacters(in: target, with: gap + result)
        return (updated, NSRange(location: target.location + gap.utf16.count, length: result.utf16.count))
    }
}

#if canImport(SwiftUI)
import SwiftUI

struct WritingAssistant: View {
    let space: Workspace
    @State private var context: WritingContext

    init(space: Workspace, context: WritingContext) {
        self.space = space
        _context = State(initialValue: context)
    }
    init(space: Workspace, selection: NSRange?) {
        self.init(space: space, context: WritingContext(vaultID: space.vault.id, file: space.file,
                                                       source: space.source, selection: selection))
    }
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var phase
    @State private var requestID: UUID?
    @State private var config = WritingConfig()
    @State private var preset = WritingPrompt()
    @State private var selectedOnly = false
    @State private var message: String?
    @State private var issue: String?
    @State private var sending = false
    @State private var confirm = false
    @State private var testing = false
    @State private var snapshot: WritingInput?
    @State private var result = ""
    @State private var loaded = false
    private var account: String { "writing.v1." + context.vaultID }
    private var hasSelection: Bool { (context.selection?.length ?? 0) != 0 }
    private var selected: WritingInput? {
        try? context.input(selectedOnly: selectedOnly)
    }
    var body: some View {
        NavigationStack {
            Form {
                if let issue { Text(issue).foregroundStyle(.red).textSelection(.enabled) }
                if let message { Text(message).foregroundStyle(.secondary) }
                if sending { ProgressView(testing ? "测试连接…" : "正在生成…") }
                if let snapshot, !result.isEmpty {
                    Section("结果预览") {
                        Text(verbatim: result).textSelection(.enabled)
                        Button("复制结果", systemImage: "doc.on.doc") { UIPasteboard.general.string = result }
                        Toggle("追加到原文后", isOn: $preset.append)
                        Button(preset.append ? "追加" : "替换原文") { apply(snapshot) }
                        Button("舍弃结果", role: .destructive) { result = ""; self.snapshot = nil }
                    }
                }
                if loaded {
                    Toggle("开启 AI 写作", isOn: $config.enabled)
                    if config.enabled && !space.active.isEmpty && result.isEmpty { writing }
                    settings
                }
            }.disabled(sending)
            .navigationTitle("AI 写作").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("关闭") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) { Button("保存设置") { save() }.disabled(!loaded || sending) }
            }
            .onAppear(perform: load)
            .onDisappear { requestID = nil; sending = false }
            .overlay { if phase != .active { Color(uiColor: .systemBackground).ignoresSafeArea() } }
            .onChange(of: space.vault.id) { if space.vault.id != context.vaultID { dismiss() } }
            .onChange(of: space.locked) { if space.locked { dismiss() } }
            .alert(testing ? "发送连接测试？" : "发送\(selectedOnly ? "选区" : "全文")给 AI？", isPresented: $confirm) {
                Button("发送") { send() }
                Button("取消", role: .cancel) {}
            } message: {
                Text("\(config.baseURL) · \(config.model)\n\(testing ? "仅发送 ping 和测试指令。" : "将发送明文 \(snapshot?.text.count ?? 0) 字符和写作指令。")\(config.baseURL.trimmingCharacters(in: .whitespacesAndNewlines).hasPrefix("http://") ? "\n警告：HTTP 不加密，密钥与内容将明文传输。" : "")")
            }
        }
    }
    private var settings: some View {
        Section("OpenAI 兼容服务") {
            TextField("服务地址", text: $config.baseURL).keyboardType(.URL).textInputAutocapitalization(.never).autocorrectionDisabled()
            TextField("模型", text: $config.model).textInputAutocapitalization(.never).autocorrectionDisabled()
            SecureField("API Key（本机钥匙串）", text: $config.apiKey).textInputAutocapitalization(.never).autocorrectionDisabled()
            Button("测试连接", systemImage: "network") { prepare(test: true) }
            Button("移除本机设置和密钥", role: .destructive) {
                do { try SyncKeychain.delete(account); loaded = false; load() } catch { issue = error.localizedDescription }
            }
        }
    }
    private var writing: some View {
        Section("写作指令") {
            if hasSelection { Toggle("仅发送选区", isOn: $selectedOnly) }
            Menu(preset.name.isEmpty ? "选择预设" : preset.name) {
                ForEach(config.prompts) { item in Button(item.name) { preset = item } }
                Button("新建指令", systemImage: "plus") { preset = WritingPrompt() }
            }
            TextField("预设名称", text: $preset.name)
            TextField("指令内容", text: $preset.instruction, axis: .vertical).lineLimit(2...10)
            Toggle("默认追加", isOn: $preset.append)
            Button(preset.isBuiltin ? "另存为自定义指令" : "保存指令") {
                if preset.isBuiltin { preset.id = UUID().uuidString; preset.isBuiltin = false }
                config.prompts.removeAll { $0.id == preset.id }; config.prompts.append(preset); save()
            }.disabled(preset.name.isEmpty || preset.instruction.isEmpty)
            if !preset.isBuiltin && config.prompts.contains(where: { $0.id == preset.id }) {
                Button("删除指令", role: .destructive) {
                    config.prompts.removeAll { $0.id == preset.id }; preset = config.prompts.first ?? WritingPrompt(); save()
                }
            }
            if let selected {
                DisclosureGroup("\(selectedOnly ? "选区" : "全文") · \(selected.text.count) 字符") { Text(verbatim: selected.text).textSelection(.enabled) }
            } else if selectedOnly { Text("选区已失效，请重新选择文字。").foregroundStyle(.red) }
            Button("生成预览", systemImage: "sparkles") { prepare(test: false) }.disabled(selected == nil || preset.instruction.isEmpty)
        }
    }
    private func load() {
        guard !loaded else { return }
        do {
            config = try SyncKeychain.read(account) ?? WritingConfig()
            let defaults: [WritingPrompt] = try MobileAPI.request("prompts")
            config.prompts = defaults + config.prompts.filter { !$0.isBuiltin }
            preset = config.prompts.first ?? WritingPrompt(); selectedOnly = hasSelection; loaded = true
        } catch { issue = error.localizedDescription }
    }
    private func save() {
        do { try SyncKeychain.write(config, account: account); message = "已保存到本机钥匙串"; issue = nil }
        catch { issue = error.localizedDescription }
    }
    private func prepare(test: Bool) {
        do {
            _ = try config.fields()
            if !test {
                let input = try context.input(selectedOnly: selectedOnly)
                try input.validate(current: space.source, file: space.file)
                snapshot = input
            }
            testing = test; confirm = true
        } catch { issue = error.localizedDescription }
    }
    private func send() {
        guard !sending else { return }
        let ticket = UUID()
        requestID = ticket
        let service = config, instruction = preset.instruction, input = snapshot
        sending = true; message = nil; issue = nil
        Task {
            defer { if requestID == ticket { sending = false; requestID = nil } }
            guard requestID == ticket else { return }
            do {
                guard !space.locked, context.vaultID == space.vault.id else { throw PlumoError.core("文件库已切换或锁定。") }
                if testing {
                    let ms = try await Task.detached { try service.test() }.value
                    guard requestID == ticket, !space.locked, space.vault.id == context.vaultID else { return }
                    message = "连接成功 · \(ms) ms"
                } else if let input {
                    try input.validate(current: space.source, file: space.file)
                    let output = try await Task.detached { try service.complete(instruction, input: input) }.value
                    guard requestID == ticket, !space.locked, space.vault.id == context.vaultID else { return }
                    result = output
                }
            } catch { if requestID == ticket { issue = error.localizedDescription } }
        }
    }
    private func apply(_ input: WritingInput) {
        do {
            guard !space.locked, context.vaultID == space.vault.id else { throw PlumoError.core("文件库已切换或锁定。") }
            let (updated, range) = try input.applying(result, append: preset.append, current: space.source, file: space.file)
            space.edit(updated); space.record(range)
            space.mode = .edit; space.showDocument = true; dismiss()
        } catch { issue = error.localizedDescription }
    }
}
#endif
