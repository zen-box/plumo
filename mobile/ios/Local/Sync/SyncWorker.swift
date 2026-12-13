import Foundation

enum SyncPermit: Equatable, Sendable { case massDelete, rebind }

enum SyncCommand: Sendable {
    case load, retryWrite, acknowledge, forget
    case folder(URL, SyncBackend), configure(SyncBackend), test(SyncBackend)
    case create, plaintext, recovery(String), unlock(String), run(SyncPermit?), gc
    case devices, revoke(String), regenerate, setPassphrase(String)
    case host, join(String), poll, approve(String), cancel
}

struct SyncPair: Sendable {
    let code: String?
    let uri: String?
    var deadline: Date
    var requester: String?
    var name: String?
}

struct SyncDeviceRow: Identifiable, Sendable {
    let id: String
    let name: String
    let added: Date
    let lastSync: Date?
    let generation: UInt64
    let revoked: Bool
}

struct SyncSnapshot: Sendable {
    var deviceID = ""
    var backend = SyncBackend()
    var folderSelection: SyncBackend?
    var linked = false
    var remoteID: String?
    var recovery: String?
    var lastSync: Date?
    var canManage = false
    var devices: [SyncDeviceRow]?
    var pair: SyncPair?
    var permit: SyncPermit?
    var pendingWrite = false
    var notice: String?
    var error: String?
}

// One lane for all sheets, including the FFI's process-wide, non-serializable host.
// Queue confinement covers reads, mutations, Keychain and the complete read/FFI/commit cycle.
final class SyncWorker: @unchecked Sendable {
    private static let queue = DispatchQueue(label: "Plumo.Sync.v2", qos: .userInitiated)
    private let root: URL
    private let vaultID: String
    private let localKey: String?
    private let core = PlumoCore.shared
    private var store: SyncStore?
    private var archive = SyncArchive()
    private var state = SyncSnapshot()
    private var hostID: String?
    private var guest: String?
    private var folderScope: URL?

    init(root: URL, vaultID: String, localKeyB64: String?) {
        self.root = root
        self.vaultID = vaultID
        localKey = localKeyB64
    }

    func submit(_ command: SyncCommand) async -> SyncSnapshot {
        await withCheckedContinuation { continuation in
            Self.queue.async { [self] in
                continuation.resume(returning: perform(command))
            }
        }
    }

    func close() {
        Self.queue.async { [self] in try? endPair(cancel: true) }
    }

    private func perform(_ command: SyncCommand) -> SyncSnapshot {
        state.error = nil
        state.folderSelection = nil
        if !state.pendingWrite { state.notice = nil }
        do {
            if case .load = command, store == nil {
                let opened = try SyncStore(root: root, vaultID: vaultID)
                archive = try opened.load()
                store = opened
                state.deviceID = opened.deviceID
            } else if let store {
                if state.pendingWrite {
                    guard case .retryWrite = command else { throw SyncIssue("请先保存进度。") }
                    try commit(store)
                    if state.notice == nil { state.notice = "已保存本机进度。请检查状态后再继续。" }
                } else {
                    try execute(command, store: store)
                }
            }
        } catch let issue as SyncIssue {
            state.error = issue.message
        } catch {
            // Core/network diagnostics can contain paths, URLs or credentials. Never log or echo them.
            state.error = describe(error, command: command)
        }
        if state.pendingWrite {
            state.error = "本机写入失败。请保持此页面，解锁设备并检查剩余空间。重试保存不会重复远端操作。"
        }
        state.backend = archive.backend
        state.linked = archive.current != nil
        state.remoteID = archive.current?.remoteID
        state.recovery = archive.current?.pendingRecovery
        state.lastSync = archive.current?.lastSync
        return state
    }

    private func commit(_ store: SyncStore) throws {
        state.pendingWrite = true
        try store.save(archive)
        state.pendingWrite = false
    }

    private func execute(_ command: SyncCommand, store: SyncStore) throws {
        if state.pair != nil {
            switch command {
            case .poll: try poll(store)
            case .approve(let id): try approve(id)
            case .cancel: try endPair(cancel: true)
            default: throw SyncIssue("请先结束配对。")
            }
            return
        }
        if archive.current?.pendingRecovery != nil {
            guard case .acknowledge = command else { throw SyncIssue("请先备份恢复密钥。") }
            archive.current?.pendingRecovery = nil
            try commit(store)
            state.notice = "恢复密钥已从本机提示中清除。"
            return
        }
        let previous = state.permit
        state.permit = nil
        switch command {
        case .folder(let url, let draft):
            state.folderSelection = try store.pickFolder(url, root: root, draft: draft)
            return
        case .configure(let draft), .test(let draft):
            let config = try draft.normalized()
            let access = try store.openFolder(config, root: root)
            defer { access?.stopAccessingSecurityScopedResource() }
            if case .test = command {
                let result = try core.testBackend(backendJson: config.json())
                state.notice = "读写测试成功，耗时 \(result["latencyMs"] ?? 0) 毫秒。"
            } else {
                try store.saveCredentials(config)
                archive.backend = config
                state.canManage = false
                state.devices = nil
                try commit(store)
                state.notice = "同步设置已保存。"
            }
            return
        case .forget:
            try store.forgetCredentials(archive.backend)
            archive.current = nil
            archive.backend = SyncBackend(name: archive.backend.name)
            state.canManage = false
            state.devices = nil
            try commit(store)
            state.notice = "已移除本机连接。远端内容和本地笔记未删除。"
            return
        default: break
        }

        let config = try archive.backend.normalized()
        let backend = try config.json()
        let access = try store.openFolder(config, root: root)
        defer {
            if state.pair != nil { folderScope = access }
            else { access?.stopAccessingSecurityScopedResource() }
        }
        guard let link = archive.current else {
            let result: PlumoCheckpoint
            switch command {
            case .create:
                result = try core.initE2EE(backendJson: backend, deviceJson: store.device, name: config.name)
            case .plaintext:
                result = try core.initPlaintext(deviceJson: store.device)
                archive.current = SyncLink(checkpoint: result.checkpointJson, remoteID: nil)
                try commit(store)
                state.notice = "已选择明文模式，尚未同步。"
                return
            case .recovery(let key):
                result = try core.unlockRecovery(backendJson: backend, deviceJson: store.device,
                                                 name: config.name, recoveryKey: checked(key))
            case .unlock(let phrase):
                result = try core.unlockPassphrase(backendJson: backend, deviceJson: store.device,
                                                   name: config.name, passphrase: checked(phrase))
            case .join(let code):
                let joined = try core.joinPairing(backendJson: backend, codeOrUri: checked(code),
                                                  deviceJson: store.device, name: config.name)
                guest = joined.guestJson
                state.pair = SyncPair(code: nil, uri: nil, deadline: date(joined.expiresAtMs))
                return
            default: throw SyncIssue("请先连接远端库。")
            }
            guard let id = result.vaultId, !id.isEmpty else { throw SyncIssue("未收到加密库标识。") }
            archive.current = SyncLink(checkpoint: result.checkpointJson, remoteID: id, pendingRecovery: result.recoveryKey)
            try commit(store)
            state.notice = "已连接加密库，尚未同步。"
            return
        }

        if case .run(let permit) = command {
            guard permit == nil || permit == previous else { throw SyncIssue("授权已失效，请重新同步。") }
            try sync(store, backend: backend, permit: permit)
            return
        }
        guard link.remoteID != nil, state.canManage else { throw SyncIssue("管理加密库前请先同步成功一次。") }
        let saved = link.checkpoint
        switch command {
        case .gc:
            let report: PlumoGCReport
            do { report = try core.gc(backendJson: backend, checkpointJson: saved) }
            catch let failure as PlumoSyncError {
                archive.current?.checkpoint = failure.checkpointJson
                state.canManage = false
                try commit(store)
                throw failure
            }
            archive.current?.checkpoint = report.checkpointJson
            state.notice = "已清理 \(report.deletedPacks) 个数据包、\(report.deletedBlobs) 个对象、\(report.deletedSessions) 个会话，释放 \(report.freedBytes) 字节。"
            try commit(store)
        case .devices:
            state.devices = nil
            state.devices = try core.devices(backendJson: backend, checkpointJson: saved).map { device in
                SyncDeviceRow(id: device.device_id, name: device.name, added: date(device.added_at_ms),
                              lastSync: device.last_sync_ms == 0 ? nil : date(device.last_sync_ms),
                              generation: device.key_generation, revoked: device.revoked)
            }
        case .revoke(let target):
            guard target != store.deviceID, state.devices?.contains(where: { $0.id == target && !$0.revoked }) == true else {
                throw SyncIssue("不能撤销此设备。")
            }
            state.devices = nil
            state.canManage = false
            let rotated = try core.revokeDevice(backendJson: backend, checkpointJson: saved, targetId: target)
            archive.current?.checkpoint = rotated.checkpointJson
            archive.current?.pendingRecovery = rotated.recoveryKey
            try commit(store)
            state.notice = "设备已撤销。密钥已轮换，如需口令解锁，请重新设置口令。"
        case .regenerate:
            let response = try core.regenerateRecovery(backendJson: backend, checkpointJson: saved)
            guard let key = response["recoveryKey"], !key.isEmpty else { throw SyncIssue("未收到新的恢复密钥。") }
            archive.current?.pendingRecovery = key
            try commit(store)
            state.notice = "旧恢复密钥已失效。"
        case .setPassphrase(let phrase):
            guard phrase.count >= 12 else { throw SyncIssue("新口令至少需要 12 个字符。") }
            try core.setPassphrase(backendJson: backend, checkpointJson: saved, passphrase: checked(phrase))
            state.notice = "解锁口令已更新。"
        case .host:
            let offer = try core.startPairing(backendJson: backend, checkpointJson: saved)
            hostID = offer.sessionId
            state.pair = SyncPair(code: offer.code, uri: offer.uri, deadline: date(offer.expiresAtMs))
        default: throw SyncIssue("操作已失效，请刷新状态。")
        }
    }

    private func sync(_ store: SyncStore, backend: String, permit: SyncPermit?) throws {
        state.canManage = false
        state.devices = nil
        guard let link = archive.current, try root.resourceValues(forKeys: [.isDirectoryKey]).isDirectory == true else {
            throw SyncIssue("无法打开本地笔记目录。")
        }
        let report: PlumoSyncReport
        do {
            report = try core.runSync(vaultRoot: root.path, backendJson: backend, checkpointJson: link.checkpoint,
                                      localKeyB64: localKey, allowMassDelete: permit == .massDelete, rebind: permit == .rebind)
        } catch let failure as PlumoSyncError {
            archive.current?.checkpoint = failure.checkpointJson
            if failure.massDelete { state.permit = .massDelete }
            else if failure.vaultMismatch { state.permit = .rebind }
            state.notice = "同步未完成，需检查后重试。"
            try commit(store)
            throw failure
        }
        archive.current?.checkpoint = report.checkpointJson
        archive.current?.lastSync = Date()
        state.notice = "上传 \(report.uploaded) · 下载 \(report.downloaded) · 删除 \(report.deleted) · 跳过 \(report.skipped) · 冲突 \(report.conflicts)"
        if report.keysChanged { state.notice?.append("\n本机密钥已更新。") }
        if !report.warnings.isEmpty { state.notice?.append("\n有 \(report.warnings.count) 条警告，请核对笔记和附件。") }
        try commit(store)
        state.canManage = link.remoteID != nil
    }

    private func date(_ ms: UInt64) -> Date { Date(timeIntervalSince1970: Double(ms) / 1000) }

    private func checked(_ value: String) throws -> String {
        guard !value.isEmpty, !value.utf8.contains(0) else { throw SyncIssue("输入为空或包含无效字符。") }
        return value
    }

    private func endPair(cancel: Bool) throws {
        defer {
            folderScope?.stopAccessingSecurityScopedResource()
            folderScope = nil
            hostID = nil
            guest = nil
            state.pair = nil
        }
        if cancel, let hostID { try core.cancelPairing(sessionId: hostID) }
    }

    private func approve(_ target: String) throws {
        guard let hostID, let pair = state.pair, pair.requester == target,
              let link = archive.current, Date() < pair.deadline else {
            try endPair(cancel: true)
            throw SyncIssue("请求已失效，请重新配对。")
        }
        do { try core.approvePairing(sessionId: hostID, checkpointJson: link.checkpoint) }
        catch {
            // The native host consumes the request even if the remote write subsequently fails.
            try? endPair(cancel: true)
            throw SyncIssue("批准未完成，设备可能已登记。请先核对设备列表，再重新发起配对。")
        }
        try endPair(cancel: false)
        state.devices = nil
        state.notice = "已批准新设备。"
    }

    private func poll(_ store: SyncStore) throws {
        guard let pair = state.pair else { return }
        if Date() >= pair.deadline && (pair.requester != nil || guest != nil) {
            try endPair(cancel: true)
            throw SyncIssue("配对已过期。")
        }
        if let hostID {
            if pair.requester != nil { return }
            let result = try core.pollHost(sessionId: hostID)
            switch result.status {
            case "waiting": return
            case "request":
                guard let target = result.deviceId, !target.isEmpty, target != store.deviceID, let name = result.name else {
                    try endPair(cancel: true)
                    throw SyncIssue("设备信息无效，已取消配对。")
                }
                state.pair?.requester = target
                state.pair?.name = String(name.prefix(64))
                // v2 host poll has no second timestamp; pairing.rs adds five minutes to the offer.
                state.pair?.deadline = pair.deadline.addingTimeInterval(300)
            case "failed", "expired":
                try endPair(cancel: false)
                throw SyncIssue(result.status == "failed" ? "配对码验证失败，请重新发起。" : "邀请已过期。")
            default:
                try endPair(cancel: true)
                throw SyncIssue("配对状态异常。")
            }
        } else if let guest {
            let backend = try archive.backend.json()
            let result = try core.pollGuest(backendJson: backend, guestJson: guest)
            guard result.status != "waiting" else { return }
            // Keep the scoped folder accessible until the first sync has finished.
            defer { try? endPair(cancel: false) }
            self.guest = nil
            guard result.status == "accepted", let id = result.vaultId, !id.isEmpty,
                  let checkpoint = result.checkpointJson, !checkpoint.isEmpty else {
                throw SyncIssue(result.status == "expired" ? "配对已过期。" : "配对未获批准，请重新发起。")
            }
            archive.current = SyncLink(checkpoint: checkpoint, remoteID: id)
            try commit(store)
            try sync(store, backend: backend, permit: nil)
        }
    }

    private func describe(_ error: Error, command: SyncCommand) -> String {
        if state.permit == .massDelete { return "检测到大批删除，已暂停同步。" }
        if state.permit == .rebind { return "当前笔记目录与原绑定目录不同，已暂停同步。" }
        let text = error.localizedDescription
        if text.contains("generation mismatch") { return "密钥版本或远端库不匹配，请检查后端并重新同步。" }
        if text.contains("撤销") { return "设备授权可能已撤销，请在其他设备上核对。" }
        if text.contains("401") || text.contains("403") { return "后端拒绝访问，请检查凭据和读写权限。" }
        switch command {
        case .load: return "无法解密或读取同步设置，未覆盖已有数据。请解锁设备后重试。"
        case .folder: return "无法访问该文件夹，请重新选择可读写的目录。"
        case .create: return "加密库创建未完成。请检查连接和远端是否已有库，不要重复初始化。"
        case .recovery, .unlock: return "解锁失败，请核对后端、恢复密钥或口令。"
        case .join: return "无法加入，请核对后端、配对码和有效期。"
        case .poll: return "检查配对状态失败，请检查网络，稍后重试。"
        case .cancel: return "本机会话已结束，远端配对记录可能未清理。"
        case .run, .gc: return "操作未完成。请检查目录、加密模式、后端连接及读写权限，再重试。"
        default: return "操作失败，请检查后端设置、访问权限和密钥版本后重试。"
        }
    }
}
