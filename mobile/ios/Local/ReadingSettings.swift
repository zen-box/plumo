import SwiftUI
import MarkdownUI
import UniformTypeIdentifiers

enum Paper: String, CaseIterable {
    case automatic = "系统", light = "浅色", warm = "纸色", dark = "深色"

    var scheme: ColorScheme? {
        switch self {
        case .automatic: return nil
        case .light, .warm: return .light
        case .dark: return .dark
        }
    }

    var background: Color {
        self == .warm ? Color(red: 0.985, green: 0.957, blue: 0.89) : Color(uiColor: .systemBackground)
    }
}

enum Typeface: String, CaseIterable {
    case standard = "系统", serif = "衬线", rounded = "圆体", mono = "等宽"

    var design: Font.Design {
        switch self {
        case .standard: return .default
        case .serif: return .serif
        case .rounded: return .rounded
        case .mono: return .monospaced
        }
    }
}

struct ReadingPage: View {
    let catalog: VaultFontCatalog
    let source: String
    @AppStorage("reader.paper") private var paper = Paper.automatic
    @AppStorage("reader.face") private var face = Typeface.standard.rawValue
    @AppStorage("reader.size") private var size = 17
    @ScaledMetric(relativeTo: .body) private var scale: CGFloat = 1

    var body: some View {
        Markdown(source)
            .markdownTheme(.gitHub.text {
                FontFamily(catalog.resolve(face).map { .custom($0) } ?? .system(Typeface(rawValue: face)?.design ?? .default))
                FontSize(CGFloat(size) * scale)
                ForegroundColor(.primary)
                BackgroundColor(.clear)
            })
            .markdownImageProvider(.asset)
            .markdownInlineImageProvider(.asset)
            .textSelection(.enabled)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 20).padding(.vertical, 16)
            .background(paper.background)
            .environment(\.openURL, OpenURLAction { url in
                guard let scheme = url.scheme?.lowercased(), ["https", "http", "mailto"].contains(scheme) else { return .discarded }
                return .systemAction
            })
    }
}

struct ReadingSettings: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(Workspace.self) private var space
    @State private var picking = false
    @State private var importing = false
    @State private var error: String?
    @State private var applied: String?
    @AppStorage("reader.paper") private var paper = Paper.automatic
    @AppStorage("reader.face") private var face = Typeface.standard.rawValue
    @AppStorage("reader.size") private var size = 17

    var body: some View {
        let catalog = VaultFonts.shared.catalog(for: space.root)
        NavigationStack {
            Form {
                Section("阅读预览") {
                    ReadingPage(catalog: catalog, source: "**山间日记**\n\n雨停了，松针上的水滴落进溪里。\n\nA quiet morning · 07:30")
                        .listRowInsets(EdgeInsets())
                }
                Section("外观") {
                    Picker("主题", selection: $paper) {
                        ForEach(Paper.allCases, id: \.self) { Text($0.rawValue).tag($0) }
                    }.pickerStyle(.segmented)
                    Picker("正文字体", selection: $face) {
                        ForEach(Typeface.allCases, id: \.self) { Text($0.rawValue).font(.system(.body, design: $0.design)).tag($0.rawValue) }
                        ForEach(catalog.choices, id: \.self) { family in
                            Text(family).font(.custom(catalog.resolve(family) ?? family, size: 17)).tag(family)
                        }
                        if Typeface(rawValue: face) == nil && !catalog.choices.contains(face) {
                            Text("\(face)（当前库不可用）").tag(face)
                        }
                    }
                    Stepper("正文字号  \(size) pt", value: $size, in: 13...28)
                }
                Section {
                    Button { picking = true } label: {
                        Label("导入并应用字体", systemImage: "square.and.arrow.down")
                    }.disabled(importing)
                    if importing { ProgressView("正在导入…") }
                    else if let applied, applied == face { Text("已导入并应用：\(applied)").foregroundStyle(.secondary) }
                } header: { Text("资料库字体 · 已导入 \(catalog.count) 个文件") }
                  footer: { Text("支持 .ttf 或 .otf，保存在当前库的 .plumo/fonts/ 目录。") }
                Section {
                    Button("恢复默认设置") {
                        paper = .automatic
                        face = Typeface.standard.rawValue
                        size = 17
                    }
                }
            }
            .navigationTitle("设置").navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button("完成") { dismiss() } } }
        }
        .preferredColorScheme(paper.scheme)
        .task(id: space.root) { await VaultFonts.shared.load(space.root, refresh: true) }
        .fileImporter(isPresented: $picking, allowedContentTypes: [.font]) { result in
            let root = space.root
            importing = true
            Task { @MainActor in
                defer { importing = false }
                do {
                    let family = try await VaultFonts.shared.add(result.get(), to: root)
                    guard space.root == root else { return }
                    face = family
                    applied = family
                } catch { self.error = error.localizedDescription }
            }
        }
        .alert("无法导入字体", isPresented: Binding(get: { error != nil }, set: { if !$0 { error = nil } })) {
            Button("好", role: .cancel) {}
        } message: { Text(error ?? "") }
    }
}

struct MarkdownDocument: FileDocument {
    static let type = UTType(filenameExtension: "md", conformingTo: .plainText) ?? .plainText
    static var readableContentTypes: [UTType] { [type] }
    static var importTypes: [UTType] {
        [type, UTType(filenameExtension: "markdown") ?? .plainText, .plainText]
    }
    let source: String

    init(source: String) { self.source = source }

    init(configuration: ReadConfiguration) throws {
        guard let data = configuration.file.regularFileContents else { throw LibraryRules.Problem.unsupported }
        source = try LibraryRules.decode(data)
    }

    func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper {
        FileWrapper(regularFileWithContents: Data(source.utf8))
    }

    static func readCopy(_ url: URL) async throws -> String {
        try await Task.detached(priority: .userInitiated) {
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            return try LibraryRules.read(url)
        }.value
    }
}
