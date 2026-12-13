import Foundation

// Two independent vaults, two device identities and a disposable local-folder backend only.
@main struct LocalSyncTests {
    static func main() async throws {
        for encrypted in [false, true] { try await roundTrip(encrypted) }
    }

    static func roundTrip(_ encrypted: Bool) async throws {
        let core = PlumoCore.shared, fm = FileManager.default
        let root = fm.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let a = root.appendingPathComponent("A"), b = root.appendingPathComponent("B")
        let folder = root.appendingPathComponent("backend")
        defer { try? fm.removeItem(at: root) }
        for url in [a, b, folder] { try fm.createDirectory(at: url, withIntermediateDirectories: true) }
        let backend = try MobileAPI.json(["kind":"local-folder", "path":folder.path])
        let device = try core.generateDevice()
        let first = try encrypted ? core.initE2EE(backendJson: backend, deviceJson: device, name: "A")
                                  : core.initPlaintext(deviceJson: device)
        let localKey = encrypted ? Data(repeating: 37, count: 32).base64EncodedString() : nil
        let sender = VaultIO(a, key: localKey), receiver = VaultIO(b)
        let text = "# 本地合成笔记\r\n\r\n同步 📝\r\n"
        let path = try await sender.create(in: "", text: text, name: "回归.md")
        func sync(_ url: URL, _ checkpoint: String) throws -> PlumoSyncReport {
            try core.runSync(vaultRoot: url.path, backendJson: backend, checkpointJson: checkpoint,
                             localKeyB64: url == a ? localKey : nil)
        }
        let upload = try sync(a, first.checkpointJson)
        precondition(upload.uploaded == 1 && upload.conflicts == 0)
        let second: PlumoCheckpoint
        if encrypted {
            guard let recovery = first.recoveryKey, first.vaultId != nil else { fatalError("missing recovery") }
            second = try core.unlockRecovery(backendJson: backend, deviceJson: core.generateDevice(), name: "B", recoveryKey: recovery)
            precondition(second.vaultId == first.vaultId)
        } else {
            second = try core.initPlaintext(deviceJson: core.generateDevice())
        }
        let download = try sync(b, second.checkpointJson)
        let original = try await receiver.read(path)
        precondition(download.downloaded == 1 && original.utf8.elementsEqual(text.utf8))
        let revised = text + "第二台设备追加\n"
        try await receiver.save(path, text: revised, expected: text)
        let back = try sync(b, download.checkpointJson)
        precondition(back.uploaded == 1 && back.conflicts == 0)
        let receive = try sync(a, upload.checkpointJson)
        let result = try await sender.read(path)
        precondition(receive.downloaded == 1 && result.utf8.elementsEqual(revised.utf8))
        if encrypted {
            let stored = try Data(contentsOf: a.appendingPathComponent(path))
            precondition(stored.range(of: Data(revised.utf8)) == nil)
            let devices = try core.devices(backendJson: backend, checkpointJson: receive.checkpointJson)
            precondition(devices.count == 2)
        }
        // A checkpoint from A must not silently rebind to B. Retry on the original vault with the error checkpoint.
        var retry = ""
        do {
            _ = try sync(b, receive.checkpointJson)
            fatalError("unexpected automatic rebind")
        } catch let issue as PlumoSyncError {
            precondition(issue.vaultMismatch && !issue.checkpointJson.isEmpty)
            retry = issue.checkpointJson
        }
        let idle = try sync(a, retry)
        precondition(idle.downloaded == 0 && idle.uploaded == 0 && idle.conflicts == 0 && idle.deleted == 0)
        print("Local-folder \(encrypted ? "E2EE" : "plaintext") bidirectional sync and checkpoint retry passed")
    }
}
