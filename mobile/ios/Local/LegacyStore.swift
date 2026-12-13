import Foundation
import SQLite3

/// A bounded in-memory snapshot. No SwiftData container, schema migration or persistent import state.
struct LegacyPreview: Sendable {
    struct Note: Identifiable, Sendable {
        let id: Int64
        let path: String
        let text: String
    }
    let source: URL
    let fields: String
    let notebooks: [String]
    let notes: [Note]
    let destination = "旧版笔记-" + UUID().uuidString.prefix(8)
    fileprivate let stamp: LegacyStore.Stamp
}

enum LegacyStore {
    static func candidates(in directory: URL) throws -> [URL] {
        let files: [URL]
        do {
            files = try FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil,
                                                               options: [.skipsHiddenFiles])
        } catch CocoaError.fileReadNoSuchFile { return [] }
        return files.filter { ["store", "sqlite", "sqlite3", "db"].contains($0.pathExtension.lowercased()) }
            .sorted { $0.lastPathComponent < $1.lastPathComponent }
    }

    fileprivate struct Stamp: Equatable, Sendable {
        let size: UInt64
        let date: Date
        let inode: UInt64?
    }

    // immutable=1 prevents SQLite creating or touching -shm, but can ignore uncheckpointed WAL data.
    fileprivate static func stamp(_ source: URL) throws -> Stamp {
        let fm = FileManager.default
        for suffix in ["-wal", "-journal"] {
            do {
                let sidecar = try fm.attributesOfItem(atPath: source.path + suffix)
                guard sidecar[.type] as? FileAttributeType == .typeRegular,
                      (sidecar[.size] as? NSNumber)?.uint64Value == 0 else {
                    throw PlumoError.core("旧库有未确认的数据库日志。请保留主文件及所有日志，使用旧版正常关闭或导出笔记后再试。")
                }
            } catch CocoaError.fileReadNoSuchFile { continue }
        }
        let attrs = try fm.attributesOfItem(atPath: source.path)
        guard attrs[.type] as? FileAttributeType == .typeRegular,
              let size = attrs[.size] as? NSNumber, size.uint64Value > 0,
              let date = attrs[.modificationDate] as? Date else { throw unknown }
        return Stamp(size: size.uint64Value, date: date, inode: (attrs[.systemFileNumber] as? NSNumber)?.uint64Value)
    }

    private static let unknown = PlumoError.core("无法确认旧库的 Entry、Notebook 字段或数据类型。请保留原库，尝试从旧版导出。")
    private static let unreadable = PlumoError.core("无法完整读取 SQLite 数据库。请检查文件是否完整，或从旧版导出。")
    private static let tooLarge = PlumoError.core("旧库超出安全预览限制（每类最多 1 万条、单篇 5 MB、合计 32 MB）。请从旧版分批导出。")
    fileprivate static let changed = PlumoError.core("旧库已变化，请重新预览。")

    static func preview(_ source: URL) throws -> LegacyPreview {
        let initial = try stamp(source)
        var handle: OpaquePointer?
        defer { sqlite3_close(handle) }
        let flags = SQLITE_OPEN_READONLY | SQLITE_OPEN_URI | SQLITE_OPEN_PRIVATECACHE
        guard sqlite3_open_v2(source.absoluteString + "?mode=ro&immutable=1", &handle, flags, nil) == SQLITE_OK,
              let db = handle, sqlite3_db_readonly(db, "main") == 1 else { throw unreadable }
        sqlite3_limit(db, SQLITE_LIMIT_LENGTH, 8 * 1024 * 1024)
        guard sqlite3_exec(db, "PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY; BEGIN", nil, nil, nil) == SQLITE_OK else { throw unreadable }

        func rows(_ sql: String, _ visit: (OpaquePointer) throws -> Void) throws {
            var statement: OpaquePointer?
            guard sqlite3_prepare_v2(db, sql, -1, &statement, nil) == SQLITE_OK, let row = statement else { throw unreadable }
            defer { sqlite3_finalize(row) }
            while true {
                try Task.checkCancellation()
                switch sqlite3_step(row) {
                case SQLITE_ROW: try visit(row)
                case SQLITE_DONE: return
                case SQLITE_TOOBIG: throw tooLarge
                default: throw unreadable
                }
            }
        }
        func number(_ row: OpaquePointer, _ index: Int32) throws -> Int64 {
            guard sqlite3_column_type(row, index) == SQLITE_INTEGER else { throw unknown }
            return sqlite3_column_int64(row, index)
        }
        var remaining = 32 * 1024 * 1024
        func string(_ row: OpaquePointer, _ index: Int32, limit: Int = 4096) throws -> String {
            guard sqlite3_column_type(row, index) == SQLITE_TEXT,
                  let ptr = sqlite3_column_text(row, index) else { throw unknown }
            let count = Int(sqlite3_column_bytes(row, index))
            guard count <= limit, count <= remaining else { throw tooLarge }
            remaining -= count
            let bytes = UnsafeBufferPointer(start: ptr, count: count)
            guard !bytes.contains(0), let value = String(bytes: bytes, encoding: .utf8) else { throw unknown }
            return value
        }

        var tables = Set<String>()
        try rows("SELECT name FROM sqlite_master WHERE type='table' AND rootpage>0 AND name IN ('ZENTRY','ZNOTEBOOK','Z_PRIMARYKEY')") {
            tables.insert(try string($0, 0))
        }
        guard tables.count == 3 else { throw unknown }
        func columns(_ table: String) throws -> [String: String] {
            var fields = [String: String]()
            try rows("PRAGMA table_info(\(table))") { row in
                let field = try string(row, 1)
                fields[field] = try string(row, 2).uppercased()
            }
            guard fields["Z_ENT"] == "INTEGER", fields["Z_PK"] == "INTEGER" else { throw unknown }
            return fields
        }
        // SQL identifiers below come only from fixed lists, never from arbitrary schema text.
        func textField(_ choices: [String], in fields: [String: String]) throws -> String {
            let present = choices.filter { fields[$0] != nil }
            guard present.count == 1, let name = present.first,
                  ["TEXT", "VARCHAR"].contains(fields[name] ?? "") else { throw unknown }
            return name
        }
        let entry = try columns("ZENTRY"), book = try columns("ZNOTEBOOK")
        guard entry["ZNOTEBOOK"] == "INTEGER" else { throw unknown }
        let body = try textField(["ZBODY", "ZCONTENT", "ZTEXT", "ZMARKDOWN", "ZSOURCE"], in: entry)
        let title = try textField(["ZTITLE", "ZNAME"], in: entry)
        let name = try textField(["ZNAME", "ZTITLE"], in: book)
        var entities = [String: Int64]()
        try rows("SELECT Z_NAME,Z_ENT FROM Z_PRIMARYKEY WHERE Z_NAME IN ('Entry','Notebook')") { row in
            let entity = try string(row, 0)
            guard entities[entity] == nil else { throw unknown }
            entities[entity] = try number(row, 1)
        }
        guard let entryID = entities["Entry"], let bookID = entities["Notebook"], entryID != bookID else { throw unknown }

        var folders = [Int64: String]()
        try rows("SELECT Z_PK,Z_ENT,\(name) FROM ZNOTEBOOK") { row in
            guard folders.count < 10_000 else { throw tooLarge }
            let id = try number(row, 0)
            guard id > 0, folders[id] == nil, try number(row, 1) == bookID else { throw unknown }
            let label = try string(row, 2)
            folders[id] = "\(id)-" + (label.isEmpty ? "未命名笔记本" : String(LibraryRules.filename(label).dropLast(3)))
        }
        var notes = [LegacyPreview.Note]()
        var ids = Set<Int64>()
        try rows("SELECT Z_PK,Z_ENT,ZNOTEBOOK,\(title),\(body) FROM ZENTRY") { row in
            guard notes.count < 10_000 else { throw tooLarge }
            let id = try number(row, 0)
            guard id > 0, ids.insert(id).inserted, try number(row, 1) == entryID else { throw unknown }
            var prefix = ""
            if sqlite3_column_type(row, 2) != SQLITE_NULL {
                guard let folder = folders[try number(row, 2)] else { throw PlumoError.core("存在无法对应到笔记本的笔记，请保留原库并检查旧版数据。") }
                prefix = folder + "/"
            }
            let label = sqlite3_column_type(row, 3) == SQLITE_NULL ? "" : try string(row, 3)
            let text = try string(row, 4, limit: LibraryRules.maximumBytes)
            notes.append(.init(id: id, path: prefix + "\(id)-" + LibraryRules.filename(label), text: text))
        }
        guard try stamp(source) == initial else { throw changed }
        return LegacyPreview(source: source, fields: "Entry.\(title) → 文件名 · \(body) → 正文 · ZNOTEBOOK → Notebook.\(name)",
                             notebooks: folders.values.sorted(), notes: notes, stamp: initial)
    }
}

extension VaultIO {
    /// Publish one verified batch, without creating placeholder notes or replacing existing paths.
    func importLegacy(_ preview: LegacyPreview) throws {
        guard !preview.notes.isEmpty || !preview.notebooks.isEmpty else { throw PlumoError.core("旧库为空。") }
        guard try LegacyStore.stamp(preview.source) == preview.stamp else { throw LegacyStore.changed }
        let fm = FileManager.default
        let destination = try paths.url(String(preview.destination))
        let stage = paths.root.appendingPathComponent(".legacy-" + UUID().uuidString, isDirectory: true)
        let collision = PlumoError.core("目标文件夹已存在。请重新预览以生成新名称。")
        guard !fm.fileExists(atPath: destination.path) else { throw collision }
        try fm.createDirectory(at: stage, withIntermediateDirectories: false)
        do {
            let staging = VaultPath(root: stage)
            for book in preview.notebooks {
                try fm.createDirectory(at: staging.url(book), withIntermediateDirectories: false)
            }
            let core = PlumoCore.shared
            for note in preview.notes {
                try Task.checkCancellation()
                let file = try staging.url(note.path)
                guard !fm.fileExists(atPath: file.path) else { throw collision }
                try core.writeNote(path: file.path, text: note.text, localKeyB64: key)
                let copy = try core.readNote(path: file.path, localKeyB64: key)
                guard copy.utf8.elementsEqual(note.text.utf8) else { throw PlumoError.core("笔记副本校验失败。") }
            }
            try Task.checkCancellation()
            guard try LegacyStore.stamp(preview.source) == preview.stamp else { throw LegacyStore.changed }
            try fm.moveItem(at: stage, to: destination)
        } catch {
            let failure = error
            do { try fm.removeItem(at: stage) }
            catch { throw PlumoError.core("\(failure.localizedDescription) 暂存目录未能清理：\(stage.lastPathComponent)，请检查文件库。") }
            throw failure
        }
    }
}
