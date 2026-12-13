import CryptoKit
import SwiftUI

struct LocalProtection: Codable {
    let salt: Data?
    let payload: Data
    var password: Bool { salt != nil }
    static func account(_ id: String) -> String { "local.key." + id }
    static func fetch(_ id: String) throws -> Self? { try SyncKeychain.read(account(id)) }
    private static func derive(_ password: String, salt: Data) async throws -> SymmetricKey {
        let encoded: String = try await Task.detached {
            try MobileAPI.request("derive", ["password": password, "salt": salt.base64EncodedString()]) as String
        }.value
        guard let key = Data(base64Encoded: encoded), key.count == 32 else { throw PlumoError.core("密钥派生失败") }
        return SymmetricKey(data: key)
    }
    static func wrap(_ key: Data, password: String?) async throws -> Self {
        guard let password else { return Self(salt: nil, payload: key) }
        let salt = SymmetricKey(size: .bits128).withUnsafeBytes { Data($0) }
        let wrapping = try await derive(password, salt: salt)
        guard let box = try AES.GCM.seal(key, using: wrapping).combined else { throw PlumoError.core("密钥封装失败") }
        return Self(salt: salt, payload: box)
    }
    func key(_ input: String) async throws -> String {
        var raw = payload
        if let salt {
            let wrapping = try await Self.derive(input, salt: salt)
            do { raw = try AES.GCM.open(AES.GCM.SealedBox(combined: payload), using: wrapping) }
            catch { throw PlumoError.core("密码错误或钥匙串数据损坏") }
        }
        guard raw.count == 32 else { throw PlumoError.core("密钥长度错误") }
        return raw.base64EncodedString()
    }
}

struct UnlockVault: View {
    let space: Workspace
    @State private var password = ""
    var body: some View {
        VStack(spacing: 20) {
            Image(systemName: "lock.shield").font(.largeTitle).foregroundStyle(.tint)
            if space.passwordLocked {
                SecureField("文件库密码", text: $password).textFieldStyle(.roundedBorder).onSubmit(unlock)
                Button("解锁", action: unlock).buttonStyle(.borderedProminent).disabled(password.isEmpty)
            } else if !space.busy { Button("重新打开文件库") { space.run { try await space.select(space.vault) } } }
        }.frame(maxWidth: 340).padding().id(space.vault.id)
    }
    private func unlock() {
        let input = password; password = ""
        space.run {
            guard let protection = try LocalProtection.fetch(space.vault.id) else { throw PlumoError.core("未找到本机密钥") }
            try await space.unlock(try await protection.key(input))
        }
    }
}

struct ProtectionSettings: View {
    private enum Mode: String, CaseIterable { case plain = "明文", device = "自动解锁", password = "密码锁" }
    let space: Workspace
    @Environment(\.dismiss) private var dismiss
    @State private var mode = Mode.plain
    @State private var previous = ""
    @State private var password = ""
    @State private var repeated = ""
    @State private var confirm = false
    @State private var working = false
    @State private var issue: String?
    private var current: Mode { space.passwordLocked ? .password : (space.key == nil ? .plain : .device) }
    var body: some View {
        NavigationStack {
            Form {
                Section("\(space.vault.name) · 当前\(current.rawValue)") {
                    Picker("保护方式", selection: $mode) {
                        ForEach(Mode.allCases, id: \.self) { Text($0.rawValue).tag($0) }
                    }.pickerStyle(.segmented)
                    if space.passwordLocked { SecureField("当前密码", text: $previous) }
                    if mode == .password {
                        SecureField("新密码（至少 8 位）", text: $password)
                        SecureField("再次输入", text: $repeated)
                    }
                }
                Section {
                    Text("仅保护 Markdown 正文和库内回收站的笔记。文件名、附件、插件和同步配置不在此范围。")
                    Text("本地密钥仅存于此设备，密码不能在其他设备上单独恢复笔记。卸载、更换设备或重新签名前，请先解密或完成可恢复的备份。")
                }.font(.footnote).foregroundStyle(.secondary)
                if let issue { Text(issue).foregroundStyle(.red) }
                if working { ProgressView("正在处理笔记…") }
                else {
                    Button("应用保护方式") { confirm = true }.disabled(mode == .plain && current == .plain)
                    if space.key != nil {
                        Button("继续加密未转换的笔记") { apply(resume: true) }
                    }
                }
            }.disabled(working).navigationTitle("本地保护").navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("关闭") { dismiss() }.disabled(working) }
            .onAppear { mode = current }
            .confirmationDialog("已备份并确认切换到\(mode.rawValue)？", isPresented: $confirm, titleVisibility: .visible) {
                Button("确认切换") { apply(resume: false) }
            }
        }.interactiveDismissDisabled(working)
    }
    private func apply(resume: Bool) {
        working = true; issue = nil
        Task {
            defer { working = false; previous = ""; password = ""; repeated = "" }
            do {
                let id = space.vault.id
                try await space.flush()
                if resume { try await space.io.convert(encrypt: true) }
                else {
                    if space.passwordLocked {
                        guard let protection = try LocalProtection.fetch(id), try await protection.key(previous) == space.key else { throw PlumoError.core("当前密码不正确") }
                    }
                    if mode == .plain {
                        try await space.io.convert(encrypt: false)
                        try SyncKeychain.delete(LocalProtection.account(id))
                        space.io = VaultIO(space.root); space.passwordLocked = false
                    } else {
                        guard mode != .password || (password.count >= 8 && password.utf8.elementsEqual(repeated.utf8)) else { throw PlumoError.core("密码长度不足或两次输入不一致") }
                        let creating = space.key == nil
                        let raw: Data
                        if let key = space.key {
                            guard let bytes = Data(base64Encoded: key), bytes.count == 32 else { throw PlumoError.core("原密钥无效") }
                            raw = bytes
                        } else { raw = SymmetricKey(size: .bits256).withUnsafeBytes { Data($0) } }
                        let protection = try await LocalProtection.wrap(raw, password: mode == .password ? password : nil)
                        try SyncKeychain.write(protection, account: LocalProtection.account(id))
                        space.io = VaultIO(space.root, key: raw.base64EncodedString()); space.passwordLocked = protection.password
                        if creating { try await space.io.convert(encrypt: true) }
                    }
                }
                try await space.refresh(); dismiss()
            } catch { issue = error.localizedDescription + "。未完成的转换可重试，请保留本机密钥。" }
        }
    }
}
