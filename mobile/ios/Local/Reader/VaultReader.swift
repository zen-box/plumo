import SwiftUI
import MarkdownUI

struct VaultReader: View {
    @Binding var source: String
    let file: URL
    let root: URL
    @Binding var jumpLine: Int?
    let openNote: (URL) -> Void

    @Environment(\.vaultTheme) private var theme
    @AppStorage("reader.paper") private var paper = Paper.automatic
    @State private var parsed: (source: String, document: ReaderDocument)?
    @State private var linkError = false

    init(source: Binding<String>, file: URL, root: URL, jumpLine: Binding<Int?>, openNote: @escaping (URL) -> Void) {
        _source = source
        self.file = file
        self.root = root
        _jumpLine = jumpLine
        self.openNote = openNote
    }

    private var location: ReaderLocation { ReaderLocation(file: file, root: root) }

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                if let parsed {
                    if parsed.document.blocks.isEmpty {
                        ContentUnavailableView("空白笔记", systemImage: "doc")
                    } else {
                        LazyVStack(alignment: .leading, spacing: 10) {
                            ForEach(parsed.document.blocks) { block in
                                ReaderRow(source: $source, location: location, content: block.content, snapshot: parsed.source).id(block.id)
                            }
                        }
                        .padding(.horizontal, 20).padding(.vertical, 16)
                        .frame(maxWidth: 760)
                        .environment(\.openURL, OpenURLAction { url in
                            route(url, document: parsed.document, proxy: proxy)
                        })
                    }
                } else { ProgressView("正在排版…").padding() }
            }
            .id(file)
            .background(theme.map { Color(rgba: $0.background) } ?? paper.background)
            .task(id: root) { await VaultFonts.shared.load(root) }
            .task(id: source) {
                let text = source
                let document = await Task.detached(priority: .userInitiated) { ReaderDocument(text) }.value
                guard !Task.isCancelled else { return }
                parsed = (text, document)
            }
            .onChange(of: parsed?.source, initial: true) { consumeJump(proxy) }
            .onChange(of: jumpLine) { consumeJump(proxy) }
            .alert("无法打开链接", isPresented: $linkError) { Button("好", role: .cancel) {} }
                message: { Text("请检查标题或笔记路径。只能打开当前资料库中的 Markdown 笔记。") }
        }
    }

    private func consumeJump(_ proxy: ScrollViewProxy) {
        guard let line = jumpLine, let parsed, parsed.source == source else { return }
        if let target = parsed.document.destination(line) { proxy.scrollTo(target, anchor: .top) }
        jumpLine = nil
    }

    private func route(_ url: URL, document: ReaderDocument, proxy: ScrollViewProxy) -> OpenURLAction.Result {
        if let scheme = url.scheme?.lowercased() {
            return ["https", "http", "mailto"].contains(scheme) ? .systemAction : .discarded
        }
        if url.relativeString.hasPrefix("#"), let key = url.fragment(percentEncoded: false)?.lowercased(),
           let line = document.anchors[key] {
            proxy.scrollTo(line, anchor: .top)
        } else if let target = location.local(url, note: true) {
            openNote(target)
        } else {
            linkError = true
        }
        return .handled
    }

}

private struct ReaderRow: View {
    @Binding var source: String
    let location: ReaderLocation
    let content: ReaderBlock.Content
    let snapshot: String
    @Environment(\.vaultTheme) private var theme
    @AppStorage("reader.face") private var face = "系统"
    @AppStorage("reader.size") private var size = 17
    @ScaledMetric(relativeTo: .body) private var scale: CGFloat = 1
    private var pointSize: CGFloat { CGFloat(max(12, (theme?.fontSize ?? 17) + Double(size - 17))) * scale }
    private var ink: Color { theme.map { Color(rgba: $0.foreground) } ?? .primary }
    var body: some View {
        switch content {
        case .markdown(let text):
            prose(text)
        case .task(let item):
            HStack(alignment: .top, spacing: 2) {
                Button {
                    guard source.utf8.elementsEqual(snapshot.utf8) else { return }
                    item.toggle(in: &source)
                } label: {
                    Image(systemName: item.completed ? "checkmark.square.fill" : "square")
                        .font(.system(size: pointSize + 2)).frame(width: 44, height: 44).contentShape(Rectangle())
                }
                .buttonStyle(.borderless)
                .accessibilityLabel(item.completed ? "标为未完成：\(item.label)" : "标为已完成：\(item.label)")
                prose(item.label).opacity(item.completed ? 0.6 : 1).padding(.top, max(0, 22 - pointSize * 0.6))
            }
            .padding(.leading, CGFloat(min(10, item.indent)) * 8 - 10).padding(.vertical, -5)
        case .callout(let kind, let title, let body):
            let style = calloutStyle(kind)
            VStack(alignment: .leading, spacing: 8) {
                Label(title.isEmpty ? style.title : title, systemImage: style.symbol)
                    .font(.headline).foregroundStyle(style.color)
                if !body.isEmpty { prose(body) }
            }
            .padding(12).frame(maxWidth: .infinity, alignment: .leading)
            .background(style.color.opacity(0.07)).overlay(alignment: .leading) { style.color.frame(width: 3) }
        case .metadata(let yaml):
            DisclosureGroup {
                ReaderCode(language: "yaml", code: yaml, size: pointSize)
            } label: { Label("文档属性", systemImage: "tag").font(.subheadline) }
        case .code(let language, let code):
            if language == "mermaid", let diagram = ReaderDiagram(code) {
                DiagramView(diagram: diagram)
                DisclosureGroup("图表源码") { ReaderCode(language: language, code: code, size: pointSize) }
                    .font(.caption)
            } else {
                ReaderCode(language: language, code: code, size: pointSize)
            }
        case .math(let formula):
            ScrollView(.horizontal) {
                ReaderFormula(formula: formula, size: pointSize * 1.12).padding(.vertical, 6)
            }.defaultScrollAnchor(.center)
        case .media(let item):
            ReaderMedia(item: item, location: location).id(item)
        }
    }

    @ViewBuilder private func prose(_ text: String) -> some View {
        let type = ReaderTypography(catalog: VaultFonts.shared.catalog(for: location.root), face: face, pointSize: pointSize, scale: scale)
        if let styled = type.styled(text) {
            Text(styled).font(type.font(size: pointSize)).foregroundStyle(ink).textSelection(.enabled)
        } else {
            // Mirror ReadingPage's theme, but leave URL routing and block spacing to this reader.
            Markdown(text)
                .markdownTheme(.gitHub.text {
                    FontFamily(type.name.map { .custom($0) } ?? .system(type.design))
                    FontSize(pointSize)
                    ForegroundColor(ink)
                    BackgroundColor(.clear)
                })
                .markdownImageProvider(.asset)
                .markdownInlineImageProvider(.asset)
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func calloutStyle(_ kind: String) -> (title: String, symbol: String, color: Color) {
        switch kind {
        case "tip": return ("提示", "lightbulb", .green)
        case "important": return ("重要", "exclamationmark.bubble", .purple)
        case "warning": return ("警告", "exclamationmark.triangle", .orange)
        case "caution": return ("注意", "exclamationmark.octagon", .red)
        default: return ("备注", "info.circle", .blue)
        }
    }
}

struct LivePage: View {
    @Binding var source: String
    let file: URL
    let root: URL
    @Binding var jumpLine: Int?
    let openNote: (URL) -> Void
    @Environment(Workspace.self) private var space
    @State private var document: LiveDocument?
    @State private var editing: Int?
    @State private var problem: String?
    @State private var refresh = 0
    @State private var line: Int?
    @State private var snapshot = ""
    private var location: ReaderLocation { ReaderLocation(file: file, root: root) }

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                if let document {
                    LazyVStack(alignment: .leading, spacing: 12) {
                        ForEach(document.parts.indices, id: \.self) { index in
                            let part = document.parts[index]
                            if editing == index {
                                VaultEditor(text: binding(index), file: file, root: root, jumpLine: $line, preview: finish)
                                    .environment(\.editorOffset, document.offset(at: index))
                                    .frame(height: 255).overlay(alignment: .leading) { Color.accentColor.frame(width: 2) }.id(index)
                            } else {
                                HStack(alignment: .top, spacing: 0) {
                                    LivePreview(text: binding(index), location: location)
                                    Button { activate(index, proxy) } label: {
                                        Image(systemName: "pencil").frame(width: 40, height: 44)
                                    }.accessibilityLabel("编辑第 \(part.line) 行的块")
                                }.id(index)
                            }
                        }
                        Button("新增段落", systemImage: "plus") { append(proxy) }
                            .frame(maxWidth: .infinity).padding(.vertical)
                    }.padding(.leading, 16).padding(.vertical, 12)
                    .environment(\.openURL, OpenURLAction { route($0) })
                } else if let problem { Text(problem).foregroundStyle(.red) }
                else { ProgressView() }
            }
            .task(id: refresh) { await parse(proxy) }
            .task(id: root) { await VaultFonts.shared.load(root) }
            .onChange(of: source) {
                if !source.utf8.elementsEqual(snapshot.utf8) { editing = nil; document = nil; refresh &+= 1 }
            }
            .onChange(of: jumpLine) { if jumpLine != nil { finish() } }
            .alert("无法打开", isPresented: Binding(get: { problem != nil }, set: { if !$0 { problem = nil } })) {
                Button("好", role: .cancel) {}
            } message: { Text(problem ?? "") }
        }
    }
    private func binding(_ index: Int) -> Binding<String> {
        Binding(get: {
            guard let doc = document, doc.parts.indices.contains(index) else { return "" }
            return doc.parts[index].source
        }, set: { value in
            guard source.utf8.elementsEqual(snapshot.utf8), var doc = document, doc.parts.indices.contains(index) else { return }
            doc.parts[index].source = value
            document = doc; snapshot = doc.text; source = snapshot
        })
    }
    private func finish() { space.editor?.finish(); editing = nil; line = nil; refresh &+= 1 }
    private func activate(_ index: Int, _ proxy: ScrollViewProxy) {
        space.editor?.finish()
        editing = index
        DispatchQueue.main.async { proxy.scrollTo(index, anchor: .center) }
    }
    private func append(_ proxy: ScrollViewProxy) {
        space.editor?.finish()
        guard let doc = document?.addingParagraph(), source.utf8.elementsEqual(snapshot.utf8) else { return }
        document = doc
        activate(doc.parts.count - 1, proxy)
    }
    private func parse(_ proxy: ScrollViewProxy) async {
        let text = source
        do {
            let doc = try await Task.detached { try MobileAPI.request("blocks", ["text": text]) as LiveDocument }.value
            guard !Task.isCancelled, editing == nil, source.utf8.elementsEqual(text.utf8) else { return }
            guard doc.text.utf8.elementsEqual(text.utf8) else { throw PlumoError.core("分块校验失败，原文未修改。") }
            snapshot = text; document = doc
            if let target = jumpLine {
                let index = doc.parts.lastIndex { $0.line <= target } ?? 0
                jumpLine = nil
                DispatchQueue.main.async { proxy.scrollTo(index, anchor: .top) }
            }
        } catch { if !Task.isCancelled { problem = error.localizedDescription } }
    }
    private func route(_ url: URL) -> OpenURLAction.Result {
        if let scheme = url.scheme?.lowercased() { return ["https", "http", "mailto"].contains(scheme) ? .systemAction : .discarded }
        if url.relativeString.hasPrefix("#"), let key = url.fragment(percentEncoded: false)?.lowercased(), let target = ReaderDocument(source).anchors[key] { jumpLine = target }
        else if let note = location.local(url, note: true) { openNote(note) }
        else { problem = "找不到目标笔记或标题。" }
        return .handled
    }
}

private struct LivePreview: View {
    @Binding var text: String
    let location: ReaderLocation
    var body: some View {
        let value = text
        VStack(alignment: .leading, spacing: 8) {
            ForEach(ReaderDocument(value).blocks) { block in
                ReaderRow(source: $text, location: location, content: block.content, snapshot: value)
            }
        }.frame(maxWidth: .infinity, alignment: .leading)
    }
}
