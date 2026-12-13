import Foundation
import SQLite3

// Standalone executable, like VaultTests. All databases are synthetic and temporary.
@main struct LegacyTests {
    static func execute(_ url: URL, _ sql: String) throws {
        var db: OpaquePointer?
        defer { sqlite3_close(db) }
        guard sqlite3_open(url.path, &db) == SQLITE_OK, sqlite3_exec(db, sql, nil, nil, nil) == SQLITE_OK else {
            throw PlumoError.core("合成数据库失败：\(String(cString: sqlite3_errmsg(db)))")
        }
    }

    static func main() async throws {
        let fm = FileManager.default
        let root = fm.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try fm.createDirectory(at: root, withIntermediateDirectories: false)
        defer { try? fm.removeItem(at: root) }
        let source = root.appendingPathComponent("旧 #1.store")
        precondition((try? LegacyStore.preview(source)) == nil && !fm.fileExists(atPath: source.path))
        let schema = """
            CREATE TABLE Z_PRIMARYKEY(Z_ENT INTEGER PRIMARY KEY, Z_NAME VARCHAR);
            INSERT INTO Z_PRIMARYKEY VALUES(7,'Entry'),(9,'Notebook');
            CREATE TABLE ZNOTEBOOK(Z_PK INTEGER PRIMARY KEY,Z_ENT INTEGER,ZNAME VARCHAR);
            INSERT INTO ZNOTEBOOK VALUES(1,9,'../工作'),(2,9,'../工作');
            CREATE TABLE ZENTRY(Z_PK INTEGER PRIMARY KEY,Z_ENT INTEGER,ZNOTEBOOK INTEGER,ZTITLE TEXT,ZCONTENT VARCHAR);
            INSERT INTO ZENTRY VALUES(1,7,1,'../同名','# 内容 📝'||char(13,10)), (2,7,1,'../同名','二'),(3,7,NULL,NULL,'');
            """
        try execute(source, schema)
        let before = try Data(contentsOf: source)
        let candidates = try LegacyStore.candidates(in: root)
        precondition(candidates.map(\.lastPathComponent) == [source.lastPathComponent])
        let batch = try LegacyStore.preview(source)
        precondition(batch.notes.count == 3 && Set(batch.notebooks).count == 2)
        precondition(Set(batch.notes.map(\.path)).count == 3 && batch.notes.allSatisfy { !$0.path.contains("../") })
        precondition(batch.notes.first(where: { $0.id == 1 })?.text == "# 内容 📝\r\n")
        precondition((try? fm.contentsOfDirectory(atPath: root.path)) == [source.lastPathComponent])
        let vault = root.appendingPathComponent("vault")
        try fm.createDirectory(at: vault, withIntermediateDirectories: false)
        let invalid = VaultIO(vault, key: "bad")
        do { try await invalid.importLegacy(batch); fatalError("invalid key accepted") } catch {}
        precondition((try? fm.contentsOfDirectory(atPath: vault.path)) == [])
        let io = VaultIO(vault, key: Data(repeating: 7, count: 32).base64EncodedString())
        try await io.importLegacy(batch)
        do { try await io.importLegacy(batch); fatalError("overwrote existing folder") } catch {}
        let listing = try await io.scan()
        precondition(listing.notes.count == 3)
        for note in batch.notes {
            let path = "\(batch.destination)/\(note.path)"
            let value = try await io.read(path)
            precondition(value.utf8.elementsEqual(note.text.utf8))
            let raw = try Data(contentsOf: vault.appendingPathComponent(path))
            precondition(raw != Data(note.text.utf8))
        }
        precondition((try? Data(contentsOf: source)) == before)
        for suffix in ["-wal", "-journal"] {
            let log = URL(fileURLWithPath: source.path + suffix)
            try Data([1]).write(to: log)
            precondition((try? LegacyStore.preview(source)) == nil && (try? Data(contentsOf: log)) == Data([1]))
            try fm.removeItem(at: log)
        }
        let stale = try LegacyStore.preview(source)
        try execute(source, "CREATE TABLE another(value TEXT)")
        do { try await io.importLegacy(stale); fatalError("stale preview accepted") } catch {}
        let broken = root.appendingPathComponent("broken.sqlite")
        for statement in ["ALTER TABLE ZENTRY ADD COLUMN ZBODY TEXT", "UPDATE ZENTRY SET ZNOTEBOOK=88",
                          "UPDATE ZENTRY SET ZCONTENT=x'80'", "UPDATE ZENTRY SET ZCONTENT=char(0)",
                          "UPDATE ZENTRY SET ZCONTENT=NULL", "UPDATE ZENTRY SET Z_ENT=9", "DROP TABLE ZNOTEBOOK"] {
            try execute(broken, schema + statement)
            precondition((try? LegacyStore.preview(broken)) == nil, statement)
            try fm.removeItem(at: broken)
        }
        print("LegacyTests passed")
    }
}
