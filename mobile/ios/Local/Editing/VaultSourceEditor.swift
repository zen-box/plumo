import SwiftUI
import UIKit
import PhotosUI
import ImageIO
import UniformTypeIdentifiers

private enum EditorOffsetKey: EnvironmentKey { static let defaultValue = 0 }
extension EnvironmentValues {
    var editorOffset: Int {
        get { self[EditorOffsetKey.self] }
        set { self[EditorOffsetKey.self] = newValue }
    }
}

@MainActor
struct VaultSourceEditor: UIViewRepresentable {
    @Binding var text: String
    @Binding var jumpLine: Int?
    let input: VaultInputSession
    let file: URL
    let root: URL
    let fontName: String?
    let fontSize: CGFloat
    private var bodyFont: UIFont {
        let font = fontName.flatMap { UIFont(name: $0, size: fontSize) } ?? .monospacedSystemFont(ofSize: fontSize - 1, weight: .regular)
        return UIFontMetrics.default.scaledFont(for: font)
    }
    @Environment(Workspace.self) fileprivate var space
    @Environment(\.editorOffset) fileprivate var offset
    private var restored: NSRange {
        guard let saved = space.positions[space.active], saved.location >= offset else { return NSRange() }
        let local = NSRange(location: saved.location - offset, length: saved.length)
        return Range(local, in: text) == nil ? NSRange() : local
    }

    func makeCoordinator() -> VaultInputSession { input }

    func makeUIView(context: Context) -> VaultTextView {
        let view = VaultTextView(usingTextLayoutManager: true)
        view.text = text
        view.accessibilityLabel = "Markdown 源码"
        view.backgroundColor = .clear
        view.font = bodyFont
        view.adjustsFontForContentSizeCategory = true
        view.textContainerInset = UIEdgeInsets(top: 14, left: 14, bottom: 24, right: 14)
        view.autocorrectionType = .no
        view.autocapitalizationType = .none
        view.smartQuotesType = .no
        view.smartDashesType = .no
        view.smartInsertDeleteType = .no
        view.spellCheckingType = .no
        view.keyboardDismissMode = .interactive
        view.alwaysBounceVertical = true
        view.isFindInteractionEnabled = true
        view.selectedRange = restored
        input.baseline = text
        space.editor = input
        input.view = view
        input.owner = self
        view.session = input
        view.delegate = input
        input.highlight()
        return view
    }

    func updateUIView(_ view: VaultTextView, context: Context) {
        input.owner = self
        if view.markedTextRange == nil, !input.composing, !input.editing, view.font != bodyFont {
            view.font = bodyFont
            input.highlight()
        }
        // SwiftUI redraws must not replace a marked range or reset selection.
        if view.markedTextRange == nil, !input.composing, !input.editing, !input.baseline.utf8.elementsEqual(text.utf8) {
            input.editing = true
            input.baseline = text
            view.text = text
            view.selectedRange = restored
            view.scrollRangeToVisible(view.selectedRange)
            view.undoManager?.removeAllActions()
            input.editing = false
            input.refreshLater()
            input.highlight()
        }
        if jumpLine != nil { input.refreshLater() }
    }

    static func dismantleUIView(_ view: VaultTextView, coordinator: VaultInputSession) {
        if let space = coordinator.owner?.space, space.editor === coordinator { space.editor = nil }
        view.delegate = nil
        view.session = nil
        coordinator.owner = nil
        coordinator.view = nil
        coordinator.highlightTask?.cancel()
    }
}

final class VaultTextView: UITextView {
    weak var session: VaultInputSession?
    private var firstAppearance = true

    override func didMoveToWindow() {
        super.didMoveToWindow()
        guard window != nil, firstAppearance else { return }
        firstAppearance = false
        DispatchQueue.main.async { [weak self] in
            guard let self, self.window != nil else { return }
            self.becomeFirstResponder()
            self.scrollRangeToVisible(self.selectedRange)
            self.session?.refreshLater()
        }
    }

    override func unmarkText() {
        super.unmarkText()
        session?.refreshLater()
    }

    override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
        if action == #selector(paste(_:)), UIPasteboard.general.hasImages { return markedTextRange == nil }
        return super.canPerformAction(action, withSender: sender)
    }

    override func paste(_ sender: Any?) {
        if let session, UIPasteboard.general.hasImages, let image = UIPasteboard.general.image {
            session.importImage { image.pngData() }
        } else {
            super.paste(sender)
        }
    }

    override var keyCommands: [UIKeyCommand]? {
        var commands = super.keyCommands ?? []
        guard markedTextRange == nil else { return commands }
        for key in ["b", "i", "k", "f"] {
            let command = UIKeyCommand(input: key, modifierFlags: .command, action: #selector(shortcut(_:)))
            command.wantsPriorityOverSystemBehavior = true
            commands.append(command)
        }
        if session?.palette != nil {
            for key in [UIKeyCommand.inputUpArrow, UIKeyCommand.inputDownArrow, UIKeyCommand.inputEscape, "\t"] {
                let command = UIKeyCommand(input: key, modifierFlags: [], action: #selector(shortcut(_:)))
                command.wantsPriorityOverSystemBehavior = true
                commands.append(command)
            }
        }
        return commands
    }

    @objc private func shortcut(_ command: UIKeyCommand) {
        guard markedTextRange == nil, let session else { return }
        switch command.input {
        case "b": session.apply(.bold)
        case "i": session.apply(.italic)
        case "k": session.apply(.link)
        case "f": session.find()
        case UIKeyCommand.inputEscape: session.dismissPalette()
        case UIKeyCommand.inputDownArrow: session.move(1)
        case UIKeyCommand.inputUpArrow: session.move(-1)
        case "\t": session.confirm()
        default: break
        }
    }
}

@MainActor
final class VaultInputSession: NSObject, ObservableObject, UITextViewDelegate {
    fileprivate weak var view: VaultTextView?
    fileprivate var owner: VaultSourceEditor?
    fileprivate var editing = false
    fileprivate var baseline = ""
    fileprivate var highlightTask: Task<Void, Never>?
    private var queued = false
    private var dismissed: EditorPalette?
    @Published private(set) var palette: EditorPalette?
    @Published private(set) var composing = false
    @Published private(set) var canUndo = false
    @Published private(set) var canRedo = false
    @Published private(set) var importing = false
    @Published var error: String?

    func textViewDidChange(_ textView: UITextView) {
        guard !editing else { return }
        if textView.markedTextRange == nil { publish() }
        refreshLater()
        highlight()
    }

    func textViewDidChangeSelection(_ textView: UITextView) {
        if !editing { refreshLater() }
    }

    func scrollViewDidScroll(_ scrollView: UIScrollView) {
        guard !editing, let view, view.textStorage.length > 80_000 else { return }
        highlight()
    }

    func textViewDidBeginEditing(_ textView: UITextView) { refreshLater() }
    func textViewDidEndEditing(_ textView: UITextView) {
        publish()
        refreshLater()
    }

    func textView(_ textView: UITextView, shouldChangeTextIn range: NSRange, replacementText text: String) -> Bool {
        guard !editing, !composing, textView.markedTextRange == nil, text == "\n",
              palette != nil, range == textView.selectedRange else { return true }
        return !confirm()
    }

    func textView(_ textView: UITextView, editMenuForTextIn range: NSRange, suggestedActions: [UIMenuElement]) -> UIMenu? {
        guard range.length > 0, textView.markedTextRange == nil else { return nil }
        let items: [MarkdownTool] = [.bold, .italic, .strike, .code, .link, .highlight]
        var actions: [UIMenuElement] = items.map { tool in
            UIAction(title: tool.label.title, image: UIImage(systemName: tool.label.icon)) { [weak self] _ in
                self?.apply(tool)
            }
        }
        if let owner {
            let families = VaultFonts.shared.catalog(for: owner.root).choices
            for group in SpanTool.groups(families: families) where !group.tools.isEmpty {
                actions.append(UIMenu(title: group.title, children: group.tools.map { tool in
                    UIAction(title: tool.title, image: tool.swatch) { [weak self] _ in self?.apply(tool) }
                }))
            }
        }
        return UIMenu(children: suggestedActions + [UIMenu(title: "格式", children: actions)])
    }

    private func publish() {
        guard let view, let owner, view.markedTextRange == nil, owner.space.editor === self,
              owner.file == owner.space.file, owner.text.utf8.elementsEqual(baseline.utf8) else { return }
        if !baseline.utf8.elementsEqual(view.text.utf8) {
            owner.text = view.text
            baseline = owner.text
        }
        recordSelection()
    }

    private func recordSelection() {
        guard let view, let owner, owner.space.editor === self, owner.file == owner.space.file,
              view.markedTextRange == nil, view.selectedRange.location != NSNotFound,
              baseline.utf8.elementsEqual(view.text.utf8), owner.text.utf8.elementsEqual(baseline.utf8) else { return }
        let range = NSRange(location: owner.offset + view.selectedRange.location, length: view.selectedRange.length)
        owner.space.record(range)
    }

    // Delegate callbacks can occur before UIKit finishes an IME commit or undo group.
    fileprivate func refreshLater() {
        guard !queued else { return }
        queued = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.queued = false
            self.refresh()
        }
    }

    private func refresh() {
        guard let view, let owner, !editing, owner.space.editor === self, owner.file == owner.space.file else { return }
        let marked = view.markedTextRange != nil
        if composing != marked {
            composing = marked
            if !marked { publish(); highlight() }
        }
        let undo = view.undoManager?.canUndo == true
        let redo = view.undoManager?.canRedo == true
        if undo != canUndo { canUndo = undo }
        if redo != canRedo { canRedo = redo }
        if !marked, let line = owner.jumpLine, view.window != nil {
            let caret = EditorLocation.caret(line: line, in: view.text as NSString)
            owner.jumpLine = nil
            view.findInteraction?.dismissFindNavigator()
            view.becomeFirstResponder()
            view.selectedRange = caret
            view.scrollRangeToVisible(caret)
        }
        if !marked { recordSelection() }
        var next = !marked && view.isFirstResponder ? EditorPalette.detect(in: view.text as NSString, selection: view.selectedRange) : nil
        if next != dismissed { dismissed = nil } else { next = nil }
        if next?.range == palette?.range, next?.matches == palette?.matches { next?.selected = palette?.selected ?? 0 }
        if palette != next {
            palette = next
            UIMenuSystem.main.setNeedsRebuild()
        }
    }

    private var imageRequest: UUID?

    func finish() {
        imageRequest = nil
        guard let view else { return }
        view.findInteraction?.dismissFindNavigator()
        view.unmarkText()
        view.resignFirstResponder()
        publish()
    }

    func history(redo: Bool) {
        guard let view, view.markedTextRange == nil else { return }
        view.becomeFirstResponder()
        if redo { view.undoManager?.redo() } else { view.undoManager?.undo() }
        textViewDidChange(view)
        view.scrollRangeToVisible(view.selectedRange)
    }

    func find() {
        guard let view, view.markedTextRange == nil else { return }
        dismissPalette()
        view.becomeFirstResponder()
        view.findInteraction?.presentFindNavigator(showingReplace: true)
    }

    func apply(_ tool: MarkdownTool) {
        guard let view, view.markedTextRange == nil,
              let edit = tool.change(in: view.text, selection: view.selectedRange) else { return }
        replace(edit.range, with: edit.text, selection: edit.selection)
    }

    func apply(_ tool: SpanTool) {
        guard let view, !composing, view.markedTextRange == nil,
              let edit = tool.change(in: view.text, selection: view.selectedRange) else { return }
        replace(edit.range, with: edit.text, selection: edit.selection)
    }

    func move(_ delta: Int) {
        guard var menu = palette else { return }
        menu.selected = (menu.selected + menu.matches.count + delta) % menu.matches.count
        palette = menu
    }

    func dismissPalette() {
        dismissed = palette
        dismissed?.selected = 0
        palette = nil
        UIMenuSystem.main.setNeedsRebuild()
    }

    @discardableResult func confirm() -> Bool {
        guard let palette else { return false }
        return insert(palette.matches[palette.selected], fromPalette: true)
    }

    @discardableResult func insert(_ block: EditorBlock, fromPalette: Bool = false) -> Bool {
        guard let view, view.markedTextRange == nil else { return false }
        var range = view.selectedRange
        if fromPalette {
            guard let active = EditorPalette.detect(in: view.text as NSString, selection: range),
                  active.range == palette?.range, active.matches.contains(block) else { return false }
            range = active.range
        }
        return replace(range, with: block.snippet)
    }

    // Go through UIKit's normal insertion pipeline for native coalescing, undo and redo.
    @discardableResult private func replace(_ range: NSRange, with text: String, selection: NSRange? = nil) -> Bool {
        guard let view, !editing, view.markedTextRange == nil, Range(range, in: view.text) != nil else { return false }
        editing = true
        view.becomeFirstResponder()
        view.selectedRange = range
        if text.isEmpty { view.deleteBackward() } else { view.insertText(text) }
        let caret = selection ?? NSRange(location: range.location + text.utf16.count, length: 0)
        if Range(caret, in: view.text) != nil { view.selectedRange = caret }
        editing = false
        textViewDidChange(view)
        view.scrollRangeToVisible(view.selectedRange)
        return true
    }

    fileprivate func highlight() {
        highlightTask?.cancel()
        highlightTask = Task { [weak self] in
            do { try await Task.sleep(for: .milliseconds(110)) } catch { return }
            guard let self, let view, view.markedTextRange == nil else { return }
            self.editing = true
            VaultSyntax.apply(to: view)
            self.editing = false
        }
    }

    func importPhoto(_ item: PhotosPickerItem) {
        importImage { try await item.loadTransferable(type: Data.self) }
    }

    fileprivate func importImage(_ load: @escaping @MainActor () async throws -> Data?) {
        guard !importing, let view, view.markedTextRange == nil, let owner else { return }
        let range = view.selectedRange
        let snapshot = view.text ?? ""
        let file = owner.file
        let root = owner.root
        let request = UUID()
        imageRequest = request
        importing = true
        Task { [weak view] in
            defer { importing = false; imageRequest = nil }
            @MainActor func current(_ view: VaultTextView) -> Bool {
                imageRequest == request && view === self.view && view.window != nil &&
                owner.space.editor === self && !owner.space.locked && !owner.space.busy &&
                owner.space.file == file && owner.space.root == root && view.markedTextRange == nil &&
                view.selectedRange == range && view.text.utf8.elementsEqual(snapshot.utf8) &&
                owner.text.utf8.elementsEqual(snapshot.utf8)
            }
            do {
                guard let data = try await load() else { error = "无法读取所选图片。"; return }
                guard let view, current(view) else { return }
                let url = try await Task.detached(priority: .userInitiated) {
                    try EditorImage.save(data, beside: file, root: root)
                }.value
                guard current(view),
                      replace(range, with: "![图片](assets/\(url.lastPathComponent))") else {
                    try? FileManager.default.removeItem(at: url)
                    self.error = "编辑位置已改变，请重新插入图片。"
                    return
                }
            } catch {
                self.error = "请检查图片格式和笔记目录的写入权限。\n\(error.localizedDescription)"
            }
        }
    }
}

private enum EditorImage {
    static func save(_ data: Data, beside file: URL, root: URL) throws -> URL {
        let scope = root.startAccessingSecurityScopedResource()
        defer { if scope { root.stopAccessingSecurityScopedResource() } }
        let vault = root.standardizedFileURL.resolvingSymlinksInPath()
        let folder = file.deletingLastPathComponent().standardizedFileURL.resolvingSymlinksInPath()
        let assets = folder.appendingPathComponent("assets", isDirectory: true)
        guard file.isFileURL, root.isFileURL, folder.pathComponents.starts(with: vault.pathComponents),
              assets.resolvingSymlinksInPath().path == assets.path else { throw CocoaError(.fileWriteNoPermission) }
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
              CGImageSourceGetCount(source) > 0, let type = CGImageSourceGetType(source) else {
            throw CocoaError(.fileReadCorruptFile)
        }
        let ext: String
        let output: Data
        switch type as String {
        case UTType.png.identifier: ext = "png"; output = data
        case UTType.jpeg.identifier: ext = "jpg"; output = data
        case UTType.gif.identifier: ext = "gif"; output = data
        default:
            guard let jpeg = UIImage(data: data)?.jpegData(compressionQuality: 0.92) else {
                throw CocoaError(.fileReadCorruptFile)
            }
            ext = "jpg"
            output = jpeg
        }
        if !FileManager.default.fileExists(atPath: assets.path) {
            try FileManager.default.createDirectory(at: assets, withIntermediateDirectories: false)
        }
        let url = assets.appendingPathComponent("image-\(UUID().uuidString).\(ext)")
        try output.write(to: url, options: .withoutOverwriting)
        return url
    }
}

extension SpanTool {
    @MainActor var swatch: UIImage? {
        guard case .color(let hex) = self, let rgb = Int(hex.dropFirst(), radix: 16) else { return nil }
        let tint = UIColor(red: CGFloat(rgb >> 16) / 255, green: CGFloat((rgb >> 8) & 255) / 255,
                           blue: CGFloat(rgb & 255) / 255, alpha: 1)
        return UIImage(systemName: "circle.fill")?.withTintColor(tint, renderingMode: .alwaysOriginal)
    }
}
