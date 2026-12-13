import SwiftUI

/// Minimal native SwiftUI shell powered by `PlumoCore` (`libplumo_ffi.a`).
@main
struct PlumoMobileApp: App {
    var body: some Scene {
        WindowGroup {
            VaultListView()
        }
    }
}

struct VaultListView: View {
    @State private var notes: [PlumoNote] = []
    @State private var query: String = ""
    @State private var errorMsg: String?

    private var vaultRoot: String {
        let docs = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
        let dir = docs.appendingPathComponent("PlumoVault", isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir.path
    }

    var body: some View {
        NavigationStack {
            List(notes) { note in
                NavigationLink(destination: NoteEditorView(note: note)) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(note.title).font(.headline)
                        if !note.excerpt.isEmpty {
                            Text(note.excerpt)
                                .font(.caption)
                                .foregroundStyle(.secondary)
                                .lineLimit(2)
                        }
                    }
                }
            }
            .navigationTitle("Plumo")
            .searchable(text: $query, prompt: "搜索笔记…")
            .toolbar {
                ToolbarItem(placement: .primaryAction) {
                    Button {
                        if let _ = try? PlumoCore.shared.createNote(vaultRoot: vaultRoot) {
                            reload()
                        }
                    } label: {
                        Image(systemName: "square.and.pencil")
                    }
                }
            }
            .onAppear { reload() }
            .alert("错误", isPresented: Binding(get: { errorMsg != nil }, set: { if !$0 { errorMsg = nil } })) {
                Button("好", role: .cancel) {}
            } message: {
                Text(errorMsg ?? "")
            }
        }
    }

    private func reload() {
        do {
            let list = try PlumoCore.shared.listVault(root: vaultRoot)
            notes = list.notes
        } catch {
            errorMsg = error.localizedDescription
        }
    }
}

struct NoteEditorView: View {
    let note: PlumoNote
    @State private var text: String = ""
    @State private var previewMode: Bool = false

    var body: some View {
        Group {
            if previewMode {
                ScrollView {
                    Text((try? AttributedString(markdown: text)) ?? AttributedString(text))
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding()
                }
            } else {
                TextEditor(text: $text)
                    .font(.body)
                    .padding(.horizontal, 12)
                    .onChange(of: text) { _, newValue in
                        try? PlumoCore.shared.writeNote(path: note.path, text: newValue)
                    }
            }
        }
        .navigationTitle(note.title)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button(previewMode ? "编辑" : "预览") {
                    previewMode.toggle()
                }
            }
        }
        .onAppear {
            text = (try? PlumoCore.shared.readNote(path: note.path)) ?? ""
        }
    }
}
