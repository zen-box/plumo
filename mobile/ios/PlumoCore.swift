import Foundation

/// Swift wrapper over `libplumo_ffi.a` (`crates/plumo-ffi/include/plumo_ffi.h`).
/// Add `plumo_ffi.h` to your Xcode Bridging Header and link `libplumo_ffi.a`.
public enum PlumoError: LocalizedError {
    case core(String)
    case decode(String)

    public var errorDescription: String? {
        switch self {
        case .core(let msg), .decode(let msg): return msg
        }
    }
}

public struct PlumoNote: Codable, Identifiable, Hashable {
    public var id: String { path }
    public let path: String
    public let rel: String
    public let title: String
    public let excerpt: String
    public let modifiedMs: UInt64
}

public struct PlumoVaultList: Codable {
    public let root: String
    public let notes: [PlumoNote]
    public let folders: [String]
}

public struct PlumoSearchHit: Codable, Identifiable {
    public var id: String { "\(path):\(line)" }
    public let path: String
    public let title: String
    public let line: Int
    public let snippet: String
}

/// Persist checkpointJson before retrying, even though this operation failed.
public struct PlumoSyncError: LocalizedError, CustomStringConvertible {
    public let description: String
    public let checkpointJson: String
    public let massDelete: Bool
    public let vaultMismatch: Bool
    public var errorDescription: String? { description }
}

public struct PlumoCheckpoint: Decodable {
    public let checkpointJson: String
    public let recoveryKey: String?
    public let vaultId: String?
}

public struct PlumoSyncReport: Decodable {
    public let checkpointJson: String
    public let uploaded, downloaded, deleted, skipped, conflicts: Int
    public let keysChanged: Bool
    public let warnings: [String]
}

public struct PlumoGCReport: Decodable {
    public let checkpointJson: String
    public let deletedPacks, deletedBlobs, deletedSessions, freedBytes: UInt64
}

public struct PlumoDevice: Decodable {
    public let device_id, name: String
    public let added_at_ms, last_sync_ms, key_generation: UInt64
    public let revoked: Bool
}

public struct PlumoPairOffer: Decodable {
    public let sessionId, code, uri: String
    public let expiresAtMs: UInt64
}

public struct PlumoGuest: Decodable {
    public let guestJson: String
    public let expiresAtMs: UInt64
}

public struct PlumoPairPoll: Decodable {
    public let status: String
    public let deviceId, name, vaultId, checkpointJson: String?
}

private struct Envelope<T: Decodable>: Decodable {
    let ok: Bool
    let data: T?
    let error, checkpointJson: String?
    let massDelete, vaultMismatch: Bool?
}

public final class PlumoCore: Sendable {
    public static let shared = PlumoCore()
    private init() {}

    private func consume<T: Decodable>(_ raw: UnsafeMutablePointer<CChar>?) throws -> T {
        guard let raw else { throw PlumoError.core("null FFI response") }
        defer { plumo_free_string(raw) }
        let str = String(cString: raw)
        guard let data = str.data(using: .utf8) else {
            throw PlumoError.decode("invalid UTF-8")
        }
        let env = try JSONDecoder().decode(Envelope<T>.self, from: data)
        if env.ok, let payload = env.data {
            return payload
        }
        if let saved = env.checkpointJson {
            throw PlumoSyncError(description: env.error ?? "sync failed", checkpointJson: saved,
                                 massDelete: env.massDelete == true, vaultMismatch: env.vaultMismatch == true)
        }
        throw PlumoError.core(env.error ?? "unknown error")
    }

    public func listVault(root: String, localKeyB64: String? = nil) throws -> PlumoVaultList {
        try consume(plumo_vault_list(root, localKeyB64))
    }

    public func readNote(path: String, localKeyB64: String? = nil) throws -> String {
        try consume(plumo_note_read(path, localKeyB64))
    }

    public func writeNote(path: String, text: String, localKeyB64: String? = nil) throws {
        let _: Bool = try consume(plumo_note_write(path, text, localKeyB64))
    }

    public func createNote(vaultRoot: String, dirRel: String? = nil) throws -> String {
        try consume(plumo_note_create(vaultRoot, dirRel))
    }

    public func search(vaultRoot: String, query: String, localKeyB64: String? = nil) throws -> [PlumoSearchHit] {
        try consume(plumo_vault_search(vaultRoot, query, localKeyB64))
    }

    public func generateDevice(id: String = UUID().uuidString) throws -> String {
        let device: [String: String] = try consume(plumo_device_generate(id))
        return String(decoding: try JSONEncoder().encode(device), as: UTF8.self)
    }

    public func testBackend(backendJson: String) throws -> [String: UInt64] {
        try consume(plumo_sync_test(backendJson))
    }

    public func initE2EE(backendJson: String, deviceJson: String, name: String) throws -> PlumoCheckpoint {
        try consume(plumo_sync_init_e2ee_v2(backendJson, deviceJson, name))
    }

    public func initPlaintext(deviceJson: String) throws -> PlumoCheckpoint {
        try consume(plumo_sync_init_plaintext_v2(deviceJson))
    }

    public func unlockRecovery(backendJson: String, deviceJson: String, name: String, recoveryKey: String) throws -> PlumoCheckpoint {
        try consume(plumo_sync_unlock_recovery_v2(backendJson, deviceJson, name, recoveryKey))
    }

    public func unlockPassphrase(backendJson: String, deviceJson: String, name: String, passphrase: String) throws -> PlumoCheckpoint {
        guard !passphrase.utf8.contains(0) else { throw PlumoError.core("NUL in passphrase") }
        return try consume(plumo_sync_unlock_passphrase_v2(backendJson, deviceJson, name, passphrase))
    }

    public func setPassphrase(backendJson: String, checkpointJson: String, passphrase: String) throws {
        guard !passphrase.utf8.contains(0) else { throw PlumoError.core("NUL in passphrase") }
        let _: Bool = try consume(plumo_sync_set_passphrase_v2(backendJson, checkpointJson, passphrase))
    }

    public func runSync(vaultRoot: String, backendJson: String, checkpointJson: String,
                        localKeyB64: String? = nil, allowMassDelete: Bool = false, rebind: Bool = false) throws -> PlumoSyncReport {
        var options: [String: Any] = ["allowMassDelete": allowMassDelete, "rebind": rebind]
        if let localKeyB64 { options["localKeyB64"] = localKeyB64 }
        let json = String(decoding: try JSONSerialization.data(withJSONObject: options), as: UTF8.self)
        return try consume(plumo_sync_run_v2(vaultRoot, backendJson, checkpointJson, json))
    }

    public func devices(backendJson: String, checkpointJson: String) throws -> [PlumoDevice] {
        try consume(plumo_sync_devices_v2(backendJson, checkpointJson))
    }

    public func revokeDevice(backendJson: String, checkpointJson: String, targetId: String) throws -> PlumoCheckpoint {
        try consume(plumo_sync_revoke_device_v2(backendJson, checkpointJson, targetId))
    }

    public func regenerateRecovery(backendJson: String, checkpointJson: String) throws -> [String: String] {
        try consume(plumo_sync_regenerate_recovery_v2(backendJson, checkpointJson))
    }

    public func gc(backendJson: String, checkpointJson: String) throws -> PlumoGCReport {
        try consume(plumo_sync_gc_v2(backendJson, checkpointJson))
    }

    public func startPairing(backendJson: String, checkpointJson: String) throws -> PlumoPairOffer {
        try consume(plumo_pair_host_start_v2(backendJson, checkpointJson))
    }

    public func pollHost(sessionId: String) throws -> PlumoPairPoll {
        try consume(plumo_pair_host_poll_v2(sessionId))
    }

    public func approvePairing(sessionId: String, checkpointJson: String) throws {
        let _: Bool = try consume(plumo_pair_host_approve_v2(sessionId, checkpointJson))
    }

    public func cancelPairing(sessionId: String) throws {
        let _: Bool = try consume(plumo_pair_host_cancel_v2(sessionId))
    }

    public func joinPairing(backendJson: String, codeOrUri: String, deviceJson: String, name: String) throws -> PlumoGuest {
        try consume(plumo_pair_join_v2(backendJson, codeOrUri, deviceJson, name))
    }

    public func pollGuest(backendJson: String, guestJson: String) throws -> PlumoPairPoll {
        try consume(plumo_pair_guest_poll_v2(backendJson, guestJson))
    }
}
