import SwiftUI
import MarkdownUI

private enum VaultThemeKey: EnvironmentKey {
    static let defaultValue: VaultTheme? = nil
}

extension EnvironmentValues {
    var vaultTheme: VaultTheme? {
        get { self[VaultThemeKey.self] }
        set { self[VaultThemeKey.self] = newValue }
    }
}

extension Color {
    init(rgba: [UInt8]) {
        guard rgba.count == 4 else { self = .primary; return }
        self.init(.sRGB, red: Double(rgba[0]) / 255, green: Double(rgba[1]) / 255,
                  blue: Double(rgba[2]) / 255, opacity: Double(rgba[3]) / 255)
    }
}

struct ExtensionSettings: View {
    let space: Workspace
    @Environment(\.dismiss) private var dismiss
    @State private var pending: ExtensionInfo?
    @State private var working = false
    @State private var error: String?

    var body: some View {
        NavigationStack {
            List {
                if let error { Text(error).foregroundStyle(.red) }
                Section("文件库主题") {
                    Button { select("") } label: {
                        HStack { Text("跟随阅读设置"); Spacer(); if space.theme == nil { Image(systemName: "checkmark") } }
                    }
                    ForEach(space.themes) { theme in
                        Button { select(theme.id) } label: {
                            HStack {
                                Text("Aa").font(.system(size: CGFloat(theme.fontSize), weight: .semibold))
                                    .foregroundStyle(Color(rgba: theme.foreground)).frame(width: 44, height: 44)
                                    .background(Color(rgba: theme.background), in: RoundedRectangle(cornerRadius: 6))
                                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(Color(rgba: theme.border)))
                                VStack(alignment: .leading) {
                                    Text(theme.name).foregroundStyle(.primary)
                                    Text(theme.author).foregroundStyle(.secondary).font(.caption)
                                }
                                Spacer()
                                Circle().fill(Color(rgba: theme.accent)).frame(width: 16, height: 16)
                                if space.selectedTheme == theme.id { Image(systemName: "checkmark") }
                            }
                        }.buttonStyle(.plain)
                    }
                    Button("安装抹茶示例主题", systemImage: "paintpalette") { reload(sample: "sampleTheme") }
                }
                Section("本机插件授权") {
                    ForEach(space.plugins) { plugin in pluginRow(plugin) }
                    ForEach(space.trusted.keys.filter { id in !space.plugins.contains { $0.id == id } }.sorted(), id: \.self) { id in
                        Button("撤销已移除插件的授权：\(id)", role: .destructive) { trust(id, hash: nil) }
                    }
                    Button("安装字数目标示例", systemImage: "puzzlepiece.extension") { reload(sample: "samplePlugin") }
                }
            }
            .navigationTitle("主题与插件").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) { Button("刷新", systemImage: "arrow.clockwise") { reload() } }
                ToolbarItem(placement: .confirmationAction) { Button("完成") { dismiss() } }
            }
            .disabled(working).overlay { if working { ProgressView() } }
            .alert("信任此版本？", isPresented: Binding(get: { pending != nil }, set: { if !$0 { pending = nil } }), presenting: pending) { plugin in
                Button("仅信任此哈希") { trust(plugin.id, hash: plugin.hash) }
                Button("取消", role: .cancel) {}
            } message: { plugin in
                Text("\(plugin.name) · \(plugin.version)\n插件可读取当前笔记的路径、标题及统计。\n声明权限：\(plugin.permissions.joined(separator: "、"))\nSHA-256：\(plugin.hash)")
            }
        }.interactiveDismissDisabled(working)
    }
    private func pluginRow(_ plugin: ExtensionInfo) -> some View {
        VStack(alignment: .leading, spacing: 7) {
            Text("\(plugin.name) · \(plugin.version)").font(.headline)
            Text(plugin.description).font(.subheadline)
            if plugin.tampered { Label("入口文件已更改，已停用", systemImage: "shield.slash").foregroundStyle(.orange) }
            if let issue = plugin.error { Text(issue).foregroundStyle(.red) }
            DisclosureGroup("权限及指纹") {
                Text(plugin.permissions.joined(separator: "、"))
                Text(plugin.hash).font(.caption.monospaced()).textSelection(.enabled)
            }.font(.caption)
            HStack {
                if !plugin.enabled && plugin.error == nil && plugin.hash.count == 64 {
                    Button(plugin.tampered ? "审核新版本" : "审核并启用") { pending = plugin }
                }
                if space.trusted[plugin.id] != nil {
                    Button("撤销授权", role: .destructive) { trust(plugin.id, hash: nil) }
                }
            }.buttonStyle(.bordered)
        }
    }
    private func select(_ id: String) { space.selectedTheme = id; space.remember() }
    private func trust(_ id: String, hash: String?) {
        space.trusted[id] = hash
        space.remember()
        reload()
    }
    private func reload(sample: String? = nil) {
        working = true; error = nil
        Task {
            defer { working = false }
            do {
                if let sample {
                    let root = space.root
                    try await Task.detached {
                        let parts = sample == "sampleTheme" ? [".plumo", "themes", "matcha.json"] : [".plumo", "plugins", "word-goal"]
                        var url = root
                        for part in parts {
                            url.appendPathComponent(part)
                            if (try? FileManager.default.destinationOfSymbolicLink(atPath: url.path)) != nil { throw PlumoError.core("不支持符号链接") }
                        }
                        guard !FileManager.default.fileExists(atPath: url.path) else { throw PlumoError.core("示例已存在，未覆盖原文件。") }
                        let _: Bool = try MobileAPI.request(sample, ["root": root.path])
                    }.value
                }
                try await space.extensionsList()
            } catch { self.error = error.localizedDescription }
        }
    }
}

struct NodeView: View {
    let node: PluginNode
    @Environment(\.vaultTheme) private var theme
    private var tone: Color {
        switch node.tone {
        case "success": return .green
        case "info": return .accentColor
        case "warning": return .orange
        case "danger": return .red
        default: return theme.map { Color(rgba: $0.muted) } ?? .secondary
        }
    }
    private var ink: Color {
        switch node.style {
        case "muted": return theme.map { Color(rgba: $0.muted) } ?? .secondary
        case "accent": return .accentColor
        default: return theme.map { Color(rgba: $0.foreground) } ?? .primary
        }
    }
    private var children: some View {
        let elements = node.children ?? node.items ?? []
        return ForEach(elements.indices, id: \.self) { index in NodeView(node: elements[index]) }
    }
    var body: some View {
        switch node.type {
        case "row": HStack(spacing: CGFloat(min(32, max(0, node.gap ?? 6)))) { children }
        case "column", "list": VStack(alignment: .leading, spacing: CGFloat(min(32, max(0, node.gap ?? 4)))) { children }
        case "divider": Divider()
        case "badge": Text(verbatim: node.text ?? "").foregroundStyle(tone).padding(.horizontal, 6).padding(.vertical, 2).background(tone.opacity(0.15), in: Capsule())
        case "progress":
            HStack { ProgressView(value: min(1, max(0, node.value ?? 0))).frame(width: 68); if let label = node.label { Text(verbatim: label) } }
        case "markdown":
            Markdown(node.content ?? "").markdownImageProvider(.asset).markdownInlineImageProvider(.asset)
                .environment(\.openURL, OpenURLAction { url in ["https", "http", "mailto"].contains(url.scheme?.lowercased() ?? "") ? .systemAction : .discarded })
        case "button":
            // The core has no command dispatcher. Do not expose arbitrary plugin actions as native commands.
            if node.action == "copy", let payload = node.payload {
                Button(node.label ?? "复制", systemImage: "doc.on.doc") { UIPasteboard.general.string = payload }
            } else { Text(verbatim: node.label ?? "").foregroundStyle(.secondary) }
        default: Text(verbatim: node.text ?? "").foregroundStyle(ink).fontWeight(node.style == "bold" ? .semibold : .regular)
        }
    }
}
