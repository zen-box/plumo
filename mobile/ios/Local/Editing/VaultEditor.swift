import SwiftUI
import PhotosUI

@MainActor
struct VaultEditor: View {
    @Binding var text: String
    let file: URL
    let root: URL
    @Binding var jumpLine: Int?
    let preview: () -> Void

    var body: some View {
        EditorPane(text: $text, file: file, root: root, jumpLine: $jumpLine, preview: preview)
            .id(file)
    }
}

@MainActor
private struct EditorPane: View {
    @Binding var text: String
    let file: URL
    let root: URL
    @Binding var jumpLine: Int?
    let preview: () -> Void
    @StateObject private var input = VaultInputSession()
    @State private var photo: PhotosPickerItem?
    @AppStorage("reader.face") private var face = Typeface.standard.rawValue
    @AppStorage("reader.size") private var size = 17
    private var catalog: VaultFontCatalog { VaultFonts.shared.catalog(for: root) }

    var body: some View {
        VStack(spacing: 0) {
            VaultSourceEditor(text: $text, jumpLine: $jumpLine, input: input, file: file, root: root,
                              fontName: catalog.resolve(face), fontSize: CGFloat(size))
            VStack(spacing: 0) {
                Divider()
                if let palette = input.palette {
                    paletteBar(palette)
                    Divider()
                }
                controls
            }.background(.bar)
        }
        .task(id: root) { await VaultFonts.shared.load(root) }
        .onChange(of: photo) { _, item in
            guard let item else { return }
            photo = nil
            input.importPhoto(item)
        }
        .alert("无法插入图片", isPresented: Binding(get: { input.error != nil }, set: { if !$0 { input.error = nil } })) {
            Button("知道了", role: .cancel) {}
        } message: { Text(input.error ?? "") }
    }

    private func tool(_ title: String, _ icon: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: icon).frame(width: 44, height: 46).contentShape(Rectangle())
        }.accessibilityLabel(title).help(title)
    }

    private var typography: some View {
        Menu {
            ForEach(SpanTool.groups(families: catalog.choices), id: \.title) { group in
                Menu(group.title) {
                    ForEach(group.tools, id: \.self) { tool in
                        Button { input.apply(tool) } label: {
                            if let image = tool.swatch { Label { Text(tool.title) } icon: { Image(uiImage: image) } }
                            else { Text(tool.title) }
                        }
                    }
                }.disabled(group.tools.isEmpty)
            }
        } label: {
            Image(systemName: "textformat").frame(width: 44, height: 46)
        }.accessibilityLabel("文字排版").help("文字排版")
    }

    private var controls: some View {
        let importing = input.importing
        return HStack(spacing: 0) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 0) {
                    tool("撤销", "arrow.uturn.backward") { input.history(redo: false) }.disabled(!input.canUndo)
                    tool("重做", "arrow.uturn.forward") { input.history(redo: true) }.disabled(!input.canRedo)
                    tool("查找与替换", "magnifyingglass", action: input.find)
                    typography
                    Menu {
                        ForEach(EditorBlock.all) { block in
                            Button(block.title) { input.insert(block) }
                        }
                    } label: {
                        Image(systemName: "plus.circle").frame(width: 44, height: 46)
                    }.accessibilityLabel("插入块").help("插入块")
                    PhotosPicker(selection: $photo, matching: .images) {
                        ZStack {
                            if importing { ProgressView() }
                            else { Image(systemName: "photo") }
                        }.frame(width: 44, height: 46)
                    }.disabled(importing).accessibilityLabel("插入图片").help("插入图片")
                    ForEach(MarkdownTool.allCases, id: \.self) { item in
                        tool(item.label.title, item.label.icon) { input.apply(item) }
                    }
                }.disabled(input.composing)
            }
            Divider().frame(height: 24)
            tool("收起键盘", "keyboard.chevron.compact.down", action: input.finish)
            tool("阅读预览", "book") {
                input.finish()
                preview()
            }.foregroundStyle(.tint)
        }.padding(.horizontal, 4).buttonStyle(.plain)
    }

    private func paletteBar(_ palette: EditorPalette) -> some View {
        HStack(spacing: 0) {
            ScrollViewReader { proxy in
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 4) {
                        ForEach(palette.matches) { block in
                            let active = block == palette.matches[palette.selected]
                            Button { input.insert(block, fromPalette: true) } label: {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(block.title).font(.subheadline.weight(.medium))
                                    Text(block.detail).font(.caption).foregroundStyle(.secondary)
                                }
                                .padding(.horizontal, 12).frame(minHeight: 46)
                                .background(active ? Color.accentColor.opacity(0.14) : .clear, in: RoundedRectangle(cornerRadius: 7))
                            }.id(block.id).accessibilityAddTraits(active ? .isSelected : [])
                        }
                    }.padding(4)
                }.onChange(of: palette) { _, current in
                    proxy.scrollTo(current.matches[current.selected].id, anchor: .center)
                }
            }
            tool("关闭插入菜单", "xmark", action: input.dismissPalette)
        }.buttonStyle(.plain)
    }
}
