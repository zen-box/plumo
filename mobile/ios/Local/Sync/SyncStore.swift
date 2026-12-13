import Foundation
import CryptoKit
import Security

struct SyncIssue: LocalizedError {
    let message: String
    init(_ message: String) { self.message = message }
    var errorDescription: String? { message }
}

struct SyncBackend: Codable, Equatable, Sendable {
    enum Kind: String, CaseIterable, Codable, Sendable {
        case none, folder = "local-folder", dav = "web-dav", s3, github = "git-hub"

        var label: String {
            switch self {
            case .none: "未配置"
            case .folder: "文件夹"
            case .dav: "WebDAV"
            case .s3: "S3 / R2"
            case .github: "GitHub"
            }
        }
    }

    var kind: Kind = .none
    var name = "iOS"
    var path = ""
    var bookmark: Data?
    var url = "", username = ""
    var endpoint = "", region = "us-east-1", bucket = "", prefix = ""
    var owner = "", repo = "", branch = "main"
    // Excluded from the file by CodingKeys. Only the active kind's credentials go to Keychain.
    var password = "", accessKey = "", secretKey = "", token = ""
    private enum CodingKeys: String, CodingKey {
        case kind, name, path, bookmark, url, username, endpoint, region, bucket, prefix, owner, repo, branch
    }

    var credentials: [String: String] {
        get {
            switch kind {
            case .none, .folder: [:]
            case .dav: ["password": password]
            case .s3: ["access_key": accessKey, "secret_key": secretKey]
            case .github: ["token": token]
            }
        }
        set {
            password = newValue["password"] ?? ""
            accessKey = newValue["access_key"] ?? ""
            secretKey = newValue["secret_key"] ?? ""
            token = newValue["token"] ?? ""
        }
    }

    var destination: String {
        switch kind {
        case .none: "未配置"
        case .folder: URL(fileURLWithPath: path).lastPathComponent
        case .dav: url
        case .s3: "\(bucket)/\(prefix)"
        case .github: "\(owner)/\(repo) · \(branch)"
        }
    }

    // Same location fields as SyncBackendConfig::location_id. Hash a tuple to avoid delimiter collisions.
    var location: String {
        let fields: [String]
        switch kind {
        case .none: fields = []
        case .folder: fields = [path]
        case .dav: fields = [username, url]
        case .s3: fields = [endpoint, bucket, prefix]
        case .github: fields = [owner, repo, branch]
        }
        return SyncStore.hash(([kind.rawValue] + fields).joined(separator: "\0"))
    }

    func normalized() throws -> Self {
        var config = SyncBackend(kind: kind)
        func clean(_ text: String) -> String { text.trimmingCharacters(in: .whitespacesAndNewlines) }
        func server(_ text: String) throws -> String {
            var value = clean(text)
            while value.hasSuffix("/") { value.removeLast() }
            guard let parts = URLComponents(string: value), parts.scheme == "https",
                  parts.host?.isEmpty == false, parts.user == nil, parts.password == nil,
                  parts.query == nil, parts.fragment == nil, !value.contains(where: \.isWhitespace) else {
                throw SyncIssue("请填写有效的 HTTPS 地址，不含用户名、密码、查询参数或片段。")
            }
            return value
        }
        config.name = clean(name)
        guard (1...64).contains(config.name.unicodeScalars.count), !name.utf8.contains(0) else {
            throw SyncIssue("设备名称应为 1 至 64 个字符。")
        }
        switch kind {
        case .none: break
        case .folder:
            guard path.hasPrefix("/"), bookmark != nil else { throw SyncIssue("请选择独立的同步文件夹。") }
            config.path = path
            config.bookmark = bookmark
        case .dav:
            config.url = try server(url)
            config.username = clean(username)
            config.password = password
        case .s3:
            config.endpoint = try server(endpoint)
            config.region = clean(region)
            config.bucket = clean(bucket)
            config.prefix = clean(prefix).trimmingCharacters(in: CharacterSet(charactersIn: "/"))
            config.accessKey = clean(accessKey)
            config.secretKey = secretKey
            guard !config.bucket.isEmpty, !config.accessKey.isEmpty, !secretKey.isEmpty else {
                throw SyncIssue("请填写存储桶、访问密钥和秘密密钥。")
            }
        case .github:
            config.owner = clean(owner)
            config.repo = clean(repo)
            config.branch = clean(branch)
            config.token = clean(token)
            guard !config.owner.isEmpty, !config.repo.isEmpty, !config.branch.isEmpty, !config.token.isEmpty else {
                throw SyncIssue("请填写仓库所有者、仓库、分支和访问令牌。")
            }
        }
        guard !config.fields.values.contains(where: { $0.utf8.contains(0) }) else {
            throw SyncIssue("设置包含无效字符。")
        }
        return config
    }

    private var fields: [String: String] {
        var data = credentials
        data["kind"] = kind.rawValue
        switch kind {
        case .none: break
        case .folder: data["path"] = path
        case .dav:
            data["url"] = url
            data["username"] = username
        case .s3:
            data["endpoint"] = endpoint
            data["region"] = region
            data["bucket"] = bucket
            data["prefix"] = prefix
        case .github:
            data["owner"] = owner
            data["repo"] = repo
            data["branch"] = branch
        }
        return data
    }

    func json() throws -> String {
        guard kind != .none else { throw SyncIssue("请先配置同步后端。") }
        return String(decoding: try JSONEncoder().encode(fields), as: UTF8.self)
    }
}

struct SyncLink: Codable {
    var checkpoint: String
    let remoteID: String? // nil only after explicit plaintext initialization
    var pendingRecovery: String?
    var lastSync: Date?
}

struct SyncArchive: Codable {
    var backend = SyncBackend()
    private var links: [String: SyncLink] = [:]
    var current: SyncLink? {
        get { links[backend.location] }
        set { links[backend.location] = newValue }
    }
}

enum SyncKeychain {
    static func query(_ account: String) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword,
         kSecAttrService as String: (Bundle.main.bundleIdentifier ?? "Plumo") + ".sync.v2",
         kSecAttrAccount as String: account,
         kSecAttrSynchronizable as String: false]
    }

    static func read<T: Decodable>(_ account: String) throws -> T? {
        var request = query(account)
        request[kSecReturnData as String] = true
        request[kSecMatchLimit as String] = kSecMatchLimitOne
        var value: CFTypeRef?
        let status = SecItemCopyMatching(request as CFDictionary, &value)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess, let data = value as? Data else {
            throw SyncIssue("无法读取钥匙串（\(status)），请解锁设备再试。")
        }
        return try JSONDecoder().decode(T.self, from: data)
    }

    static func write(_ value: some Encodable, account: String) throws {
        let item = query(account)
        let attributes: [String: Any] = [kSecValueData as String: try JSONEncoder().encode(value),
            kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly]
        var status = SecItemUpdate(item as CFDictionary, attributes as CFDictionary)
        if status == errSecItemNotFound {
            status = SecItemAdd(item.merging(attributes) { _, new in new } as CFDictionary, nil)
        }
        guard status == errSecSuccess else { throw SyncIssue("无法写入本机钥匙串（\(status)）。") }
    }

    static func delete(_ account: String) throws {
        let status = SecItemDelete(query(account) as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else {
            throw SyncIssue("钥匙串凭据删除失败（\(status)）。")
        }
    }
}

struct SyncStore {
    private struct Identity: Codable {
        let id: String
        let device: String
        let key: Data
    }
    private let identity: Identity
    private let file: URL
    private let account: String
    var device: String { identity.device }
    var deviceID: String { identity.id }
    private var aad: Data { Data((account + ":" + deviceID).utf8) }

    static func hash(_ value: String) -> String {
        SHA256.hash(data: Data(value.utf8)).map { String(format: "%02x", $0) }.joined()
    }

    static func checkSeparate(_ one: URL, _ two: URL) throws {
        func components(_ url: URL) -> [String] {
            url.standardizedFileURL.resolvingSymlinksInPath().pathComponents.map { $0.lowercased() }
        }
        let a = components(one), b = components(two)
        guard !a.starts(with: b), !b.starts(with: a) else {
            throw SyncIssue("同步文件夹、笔记库和应用私有存储不能相同或互相嵌套。")
        }
    }

    init(root: URL, vaultID: String) throws {
        guard root.isFileURL, !vaultID.isEmpty else { throw SyncIssue("本地笔记库标识无效。") }
        let fm = FileManager.default
        var directory = try fm.url(for: .applicationSupportDirectory, in: .userDomainMask,
                                   appropriateFor: nil, create: true).appendingPathComponent("PlumoSyncV2", isDirectory: true)
        try Self.checkSeparate(root, directory)
        try fm.createDirectory(at: directory, withIntermediateDirectories: true,
                               attributes: [.protectionKey: FileProtectionType.complete])
        var flags = URLResourceValues()
        flags.isExcludedFromBackup = true
        try directory.setResourceValues(flags)
        account = Self.hash(vaultID)
        file = directory.appendingPathComponent(account + ".sealed")
        if let saved: Identity = try SyncKeychain.read("identity") {
            identity = saved
        } else {
            guard try fm.contentsOfDirectory(atPath: directory.path).allSatisfy({ !$0.hasSuffix(".sealed") }) else {
                throw SyncIssue("本机密钥缺失，未覆盖已有同步数据。")
            }
            let id = UUID().uuidString
            let new = Identity(id: id, device: try PlumoCore.shared.generateDevice(id: id),
                               key: SymmetricKey(size: .bits256).withUnsafeBytes { Data($0) })
            try SyncKeychain.write(new, account: "identity")
            identity = new
        }
    }

    func load() throws -> SyncArchive {
        let data: Data
        do { data = try Data(contentsOf: file) }
        catch let error as CocoaError where error.code == .fileReadNoSuchFile { return SyncArchive() }
        let clear = try AES.GCM.open(AES.GCM.SealedBox(combined: data), using: SymmetricKey(data: identity.key),
                                     authenticating: aad)
        var archive = try JSONDecoder().decode(SyncArchive.self, from: clear)
        archive.backend.credentials = try SyncKeychain.read(account + archive.backend.location) ?? [:]
        return archive
    }

    func save(_ archive: SyncArchive) throws {
        let clear = try JSONEncoder().encode(archive)
        let box = try AES.GCM.seal(clear, using: SymmetricKey(data: identity.key), authenticating: aad)
        guard let data = box.combined else { throw SyncIssue("无法保护同步数据。") }
        try data.write(to: file, options: [.atomic, .completeFileProtection])
    }

    func saveCredentials(_ config: SyncBackend) throws {
        if !config.credentials.isEmpty {
            try SyncKeychain.write(config.credentials, account: account + config.location)
        }
    }

    func forgetCredentials(_ config: SyncBackend) throws {
        try SyncKeychain.delete(account + config.location)
    }

    func pickFolder(_ url: URL, root: URL, draft: SyncBackend) throws -> SyncBackend {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        try Self.checkSeparate(url, root)
        try Self.checkSeparate(url, file.deletingLastPathComponent())
        var result = draft
        result.path = url.path
        result.bookmark = try url.bookmarkData(options: .minimalBookmark, includingResourceValuesForKeys: nil, relativeTo: nil)
        return result
    }

    func openFolder(_ config: SyncBackend, root: URL) throws -> URL? {
        guard config.kind == .folder else { return nil }
        guard let mark = config.bookmark else { throw SyncIssue("请重新选择同步文件夹。") }
        var stale = false
        let url = try URL(resolvingBookmarkData: mark, options: .withoutUI, relativeTo: nil, bookmarkDataIsStale: &stale)
        let scoped = url.startAccessingSecurityScopedResource()
        do {
            guard !stale, url.path == config.path,
                  try url.resourceValues(forKeys: [.isDirectoryKey]).isDirectory == true else {
                throw SyncIssue("文件夹已移动或授权失效，请重新选择。")
            }
            try Self.checkSeparate(url, root)
            try Self.checkSeparate(url, file.deletingLastPathComponent())
            return scoped ? url : nil
        } catch {
            if scoped { url.stopAccessingSecurityScopedResource() }
            throw error
        }
    }
}
