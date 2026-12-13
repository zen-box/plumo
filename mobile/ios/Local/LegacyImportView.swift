import SwiftUI

@MainActor struct LegacyImportView: View {
    let space: Workspace
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var phase
    @State private var candidates: [URL] = []
    @State private var preview: LegacyPreview?
    @State private var target: VaultIO?
    @State private var issue: String?
    @State private var working = false
    @State private var confirming = false
    @State private var imported = false

    var body: some View {
        NavigationStack {
            List {
                if working { ProgressView(preview == nil ? "正在只读检查…" : "正在处理副本…") }
                if let issue { Text(issue).foregroundStyle(.red) }
                if let preview {
                    if imported {
                        Section {
                            Label("副本已导入，旧库已保留", systemImage: "checkmark.circle")
                            Text("\(space.vault.name) / \(preview.destination)")
                            if issue != nil { Button("重新刷新文件库") { refresh() } }
                        }
                    } else { details(preview) }
                } else {
                    Section("本机旧版数据库") {
                        if candidates.isEmpty && issue == nil {
                            Text("未在本应用的 Application Support 目录找到旧版数据库。请保留旧版应用和备份。")
                        }
                        ForEach(candidates, id: \.self) { url in
                            Button { inspect(url) } label: { Label(url.lastPathComponent, systemImage: "doc.text.magnifyingglass") }
                        }
                        Button("重新检测", systemImage: "arrow.clockwise") { discover() }
                    }
                    Text("点选文件只读预览。确认前不会导入，原库始终保留。")
                        .font(.footnote).foregroundStyle(.secondary)
                }
            }
            .disabled(working || space.busy || space.locked)
            .navigationTitle("从旧版导入")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button(imported ? "完成" : "关闭") { dismiss() }.disabled(working) }
            .task { discover() }
            .confirmationDialog("确认向「\(space.vault.name)」导入副本？", isPresented: $confirming, titleVisibility: .visible) {
                Button("确认导入副本") { copy() }
                Button("取消", role: .cancel) {}
            } message: {
                Text("将新建文件夹，重复导入会产生多份副本。原库不会被修改。")
            }
        }
        .interactiveDismissDisabled(working)
        .overlay { if phase != .active || space.locked { Color(uiColor: .systemBackground).ignoresSafeArea() } }
        .onChange(of: space.locked) { if space.locked { dismiss() } }
    }

    @ViewBuilder private func details(_ batch: LegacyPreview) -> some View {
        Section("只读预览 · \(batch.source.lastPathComponent)") {
            Text("\(batch.notebooks.count) 个笔记本 · \(batch.notes.count) 篇笔记")
            Text(batch.fields).font(.footnote).foregroundStyle(.secondary)
            Text("目标：\(space.vault.name) / \(batch.destination)")
            Text("标题和笔记本名称会清理并加编号，正文按原文保存。附件、时间、标签等其他字段不导入。")
                .font(.footnote).foregroundStyle(.secondary)
            Button("导入副本…", systemImage: "square.and.arrow.down") { confirming = true }
                .disabled(batch.notes.isEmpty && batch.notebooks.isEmpty)
            Button("返回重新检测") { discover() }
        }
        if !batch.notebooks.isEmpty {
            Section("笔记本") {
                ForEach(batch.notebooks, id: \.self) { folder in Label(folder, systemImage: "folder") }
            }
        }
        if !batch.notes.isEmpty {
            Section("文件与正文摘要") {
                ForEach(batch.notes) { note in
                    VStack(alignment: .leading, spacing: 4) {
                        Text(note.path)
                        Text(verbatim: note.text.isEmpty ? "（空正文）" : String(note.text.prefix(180)))
                            .font(.caption).foregroundStyle(.secondary).lineLimit(3)
                    }
                }
            }
        }
    }

    private func discover() {
        preview = nil; candidates = []; issue = nil; target = nil
        do {
            guard let directory = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first else {
                throw PlumoError.core("无法定位应用数据目录。")
            }
            candidates = try LegacyStore.candidates(in: directory)
        } catch { issue = error.localizedDescription }
    }

    private func inspect(_ url: URL) {
        working = true; issue = nil; target = space.io
        Task {
            defer { working = false }
            do { preview = try await Task.detached(priority: .userInitiated) { try LegacyStore.preview(url) }.value }
            catch { issue = "\(url.lastPathComponent)：\(error.localizedDescription) 原库未修改。" }
        }
    }

    private func copy() {
        guard let preview, let target, !working, !imported else { return }
        guard target === space.io, !space.locked, !space.busy else { issue = "文件库状态已变化，请重新预览。"; return }
        working = true; issue = nil
        Task {
            do {
                try await target.importLegacy(preview)
                imported = true
                refresh()
            } catch {
                issue = "导入未完成，旧库未修改。\(error.localizedDescription)"
                working = false
            }
        }
    }

    private func refresh() {
        working = true; issue = nil
        Task {
            defer { working = false }
            do { try await space.refresh() }
            catch { issue = "副本已保存，无需再次导入。刷新失败：\(error.localizedDescription)" }
        }
    }
}
