import SwiftUI
import UniformTypeIdentifiers
import CoreImage.CIFilterBuiltins

/// Present directly in a sheet. The caller owns the local vault and refreshes it on dismissal.
@MainActor
struct SyncSettings: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var phase
    @State private var worker: SyncWorker
    @State private var state = SyncSnapshot()
    @State private var draft = SyncBackend()
    @State private var editing = false
    @State private var picking = false
    @State private var busy = false
    @State private var confirmation: Confirmation?
    @State private var method = Method.pair
    @State private var secret = ""
    @State private var phrase = ""
    @State private var repeated = ""
    private let vaultName: String

    init(root: URL, vaultID: String, localKeyB64: String?) {
        vaultName = root.lastPathComponent
        _worker = State(initialValue: SyncWorker(root: root, vaultID: vaultID, localKeyB64: localKeyB64))
    }

    private enum Method: String, CaseIterable {
        case pair = "配对", recovery = "恢复密钥", password = "口令"
    }

    private struct Confirmation: Identifiable {
        let id = UUID()
        let title: String
        let detail: String
        let action: SyncCommand
    }

    private func confirm(_ title: String, _ detail: String, _ action: SyncCommand) {
        confirmation = Confirmation(title: title, detail: detail, action: action)
    }

    private func send(_ command: SyncCommand) {
        guard !busy else { return }
        busy = true
        secret = ""
        phrase = ""
        repeated = ""
        Task { @MainActor in
            let next = await worker.submit(command)
            state = next
            if let selection = next.folderSelection { draft = selection }
            if case .configure = command, next.error == nil || next.pendingWrite {
                editing = false
                draft = SyncBackend()
            }
            busy = false
        }
    }

    private var locked: Bool { busy || state.pendingWrite || state.recovery != nil || state.pair != nil }

    var body: some View {
        NavigationStack {
            Form {
                if state.pendingWrite {
                    Button("重试保存到本机") { send(.retryWrite) }
                }
                if let key = state.recovery {
                    backup(key)
                } else if let pair = state.pair {
                    pairing(pair)
                } else if state.deviceID.isEmpty {
                    if !busy { Button("重新读取设置") { send(.load) } }
                } else if !state.pendingWrite {
                    if editing { editor } else { dashboard }
                }
            }
            .disabled(busy)
            .autocorrectionDisabled()
            .textInputAutocapitalization(.never)
            .scrollDismissesKeyboard(.interactively)
            .safeAreaInset(edge: .top, spacing: 0) { feedback }
            .navigationTitle(editing ? "后端设置" : "同步与安全")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                if editing {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("取消") {
                            editing = false
                            draft = SyncBackend()
                            state.error = nil
                            state.notice = nil
                        }.disabled(busy)
                    }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("完成") { dismiss() }.disabled(locked || editing)
                }
            }
            .fileImporter(isPresented: $picking, allowedContentTypes: [.folder]) { result in
                switch result {
                case .success(let url): send(.folder(url, draft))
                case .failure: state.error = "无法读取所选文件夹。"
                }
            }
            .alert(item: $confirmation) { item in
                Alert(title: Text(item.title), message: Text(item.detail), primaryButton: .destructive(Text("确认")) {
                    send(item.action)
                }, secondaryButton: .cancel(Text("取消")))
            }
        }
        .interactiveDismissDisabled(locked || editing)
        .presentationBackgroundInteraction(.disabled)
        .privacySensitive()
        .overlay {
            if phase != .active {
                Color(uiColor: .systemBackground).ignoresSafeArea()
                    .overlay { Label("同步与安全", systemImage: "lock.fill") }
            }
        }
        .task { if state.deviceID.isEmpty { send(.load) } }
        .task(id: state.pair != nil && phase == .active) {
            guard phase == .active else { return }
            while let pair = state.pair, !Task.isCancelled {
                do { try await Task.sleep(for: .seconds(3)) } catch { return }
                guard !busy, confirmation == nil, state.pair != nil else { continue }
                if pair.requester == nil || Date() >= pair.deadline { send(.poll) }
            }
        }
        .onDisappear { worker.close() }
    }

    @ViewBuilder private var feedback: some View {
        if busy || state.error != nil || state.notice != nil {
            VStack(alignment: .leading, spacing: 6) {
                if busy {
                    HStack { ProgressView(); Text(state.pair == nil ? "处理中…" : "正在检查配对和同步状态…") }
                } else if let error = state.error {
                    Label(error, systemImage: "exclamationmark.triangle").foregroundStyle(.red)
                } else if let text = state.notice {
                    Label(text, systemImage: "info.circle")
                }
            }
            .font(.callout)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal).padding(.vertical, 8)
            .background(.bar)
        }
    }

    @ViewBuilder private var dashboard: some View {
        Section {
            LabeledContent("本地笔记库", value: vaultName)
            LabeledContent(state.backend.kind.label, value: state.backend.destination)
            if state.linked {
                if let remote = state.remoteID {
                    Label("端到端加密", systemImage: "lock.shield")
                    Text(remote).font(.caption.monospaced()).foregroundStyle(.secondary)
                } else {
                    Label("明文同步", systemImage: "lock.open").foregroundStyle(.orange)
                }
                LabeledContent("上次同步", value: state.lastSync?.formatted() ?? "尚未同步")
                Button { syncNow() } label: { Label("立即同步", systemImage: "arrow.triangle.2.circlepath") }
                if let permit = state.permit {
                    Button(permit == .massDelete ? "检查大批删除…" : "检查目录变更…", role: .destructive) {
                        if permit == .massDelete {
                            confirm("允许本次大批删除？", "删除可能传播到其他设备。请先检查本地目录是否完整、确认删除符合预期并做好备份。", .run(.massDelete))
                        } else {
                            confirm("重新绑定并合并目录？", "将把「\(vaultName)」与「\(state.backend.destination)」合并，可能产生冲突或上传无关笔记。请先备份。", .run(.rebind))
                        }
                    }
                }
            }
            Button {
                secret = ""; phrase = ""; repeated = ""
                draft = state.backend
                editing = true
                state.error = nil; state.notice = nil
            } label: { Label("配置同步后端", systemImage: "externaldrive") }
        }
        if state.backend.kind != .none {
            if !state.linked { connect }
            else if state.remoteID != nil {
                if state.canManage { management }
                else { Section { Text("本次打开后，请先同步到最新密钥，再管理设备、配对或更改口令。") } }
            }
            Section("本机") {
                LabeledContent("登记名称", value: state.backend.name)
                Text(state.deviceID).font(.caption.monospaced()).textSelection(.enabled)
                Button("移除此连接", role: .destructive) {
                    confirm("移除此连接？", "将删除本机在此位置的凭据、同步进度和库密钥，不会撤销设备或删除笔记。请确认可通过其他设备、口令或恢复密钥重新加入。", .forget)
                }
            }
        }
    }

    private func syncNow() {
        if state.lastSync == nil {
            confirm("开始首次同步？", "将合并本地「\(vaultName)」和「\(state.backend.destination)」的内容。请确认选对了库并已备份。", .run(nil))
        } else { send(.run(nil)) }
    }

    @ViewBuilder private var editor: some View {
        Section {
            TextField("设备名称", text: $draft.name)
            Picker("存储位置", selection: $draft.kind) {
                ForEach(SyncBackend.Kind.allCases, id: \.self) { Text($0.label).tag($0) }
            }
            switch draft.kind {
            case .none: EmptyView()
            case .folder:
                Button { picking = true } label: { Label("选取独立文件夹", systemImage: "folder") }
                if !draft.path.isEmpty { Text(draft.path).font(.footnote).foregroundStyle(.secondary) }
            case .dav:
                TextField("WebDAV 地址（https://）", text: $draft.url).keyboardType(.URL)
                    .onChange(of: draft.url) { draft.password = "" }
                TextField("用户名", text: $draft.username)
                SecureField("密码", text: $draft.password)
            case .s3:
                TextField("服务端点（https://）", text: $draft.endpoint).keyboardType(.URL)
                    .onChange(of: draft.endpoint) { draft.accessKey = ""; draft.secretKey = "" }
                TextField("区域", text: $draft.region)
                TextField("存储桶", text: $draft.bucket)
                TextField("路径前缀（可选）", text: $draft.prefix)
                SecureField("访问密钥 ID", text: $draft.accessKey)
                SecureField("秘密访问密钥", text: $draft.secretKey)
            case .github:
                TextField("仓库所有者", text: $draft.owner)
                TextField("仓库名称", text: $draft.repo)
                TextField("分支", text: $draft.branch)
                SecureField("个人访问令牌", text: $draft.token)
            }
        } footer: {
            Text("设备名称仅在首次登记时使用。网络后端只接受 HTTPS。两台设备须指向同一位置，配对不会传输后端凭据。")
        }
        Section {
            if draft.kind != .none {
                Button("测试读写连接") { send(.test(draft)) }
            }
            Button("保存设置") {
                if state.backend.kind != .none && draft.location != state.backend.location {
                    confirm("切换同步位置？", "原位置的进度和凭据保留在本机。不同位置分别连接，不会迁移或删除远端数据。", .configure(draft))
                } else { send(.configure(draft)) }
            }
        } footer: {
            Text("测试会写入并删除临时对象，不会保存设置。不要把笔记库或其上级、子目录用作同步文件夹。")
        }
    }

    @ViewBuilder private var connect: some View {
        Section("加入已有加密库") {
            Picker("加入方式", selection: $method) {
                ForEach(Method.allCases, id: \.self) { Text($0.rawValue).tag($0) }
            }.pickerStyle(.segmented).onChange(of: method) { secret = "" }
            if method == .pair { ScanPairButton(secret: $secret) }
            SecureField(method == .pair ? "六位配对码或 plumo://pair 链接" : method.rawValue, text: $secret)
            Button(method == .pair ? "请求配对" : "解锁并登记本机") {
                switch method {
                case .pair:
                    confirm("请求加入并同步？", "主机批准后将立即合并「\(vaultName)」与远端内容，请先备份并核对后端。", .join(secret))
                case .recovery: send(.recovery(secret))
                case .password: send(.unlock(secret))
                }
            }.disabled(secret.isEmpty)
        }
        Section {
            Button { confirm("创建新加密库？", "仅限首台设备在空位置创建。已有库请改用配对或解锁。创建后必须离线备份恢复密钥。", .create) } label: {
                Label("创建端到端加密库", systemImage: "lock.shield")
            }
            Button("使用明文同步", role: .destructive) {
                confirm("允许明文同步？", "即使本地笔记已加密，远端仍将以明文保存内容，存储服务和有权限的人均可读取。不能用来解锁加密库。", .plaintext)
            }
        } header: { Text("首台设备或明文库") }
    }

    @ViewBuilder private var management: some View {
        Section("设备管理") {
            Button { send(.host) } label: { Label("配对新设备", systemImage: "qrcode") }
            Button { send(.devices) } label: { Label("刷新设备列表", systemImage: "laptopcomputer.and.iphone") }
            if let devices = state.devices {
                if devices.isEmpty { Text("暂无已登记设备") }
                ForEach(devices) { device in
                    VStack(alignment: .leading, spacing: 5) {
                        Text(device.name).font(.headline)
                        Text(device.id).font(.caption.monospaced())
                        Text("加入：\(device.added.formatted()) · 第 \(device.generation) 代密钥")
                        Text("同步：\(device.lastSync?.formatted() ?? "暂无记录")")
                        if device.revoked { Text("已撤销").foregroundStyle(.red) }
                        else if device.id == state.deviceID { Text("本机").foregroundStyle(.secondary) }
                        else {
                            Button("撤销并轮换密钥", role: .destructive) {
                                confirm("撤销设备？", "设备 ID：\(device.id)\n设备仍可读取旧历史。将轮换密钥，旧恢复密钥和口令失效。请备份新密钥，按需重新设置口令。", .revoke(device.id))
                            }.buttonStyle(.borderless)
                        }
                    }.font(.footnote)
                }
            }
        }
        Section("密钥管理") {
            SecureField("新解锁口令（至少 12 个字符）", text: $phrase)
            SecureField("再次输入口令", text: $repeated)
            if !repeated.isEmpty && !samePhrase { Text("两次口令不一致").foregroundStyle(.red) }
            Button("设置或更改口令") {
                confirm("更新解锁口令？", "将替换远端已有口令。请安全保管新口令。", .setPassphrase(phrase))
            }.disabled(phrase.count < 12 || !samePhrase)
            Button("重新生成恢复密钥", role: .destructive) {
                confirm("替换恢复密钥？", "旧恢复密钥将失效，请立即离线备份新密钥。", .regenerate)
            }
        }
        Section {
            Button("清理远端存储", role: .destructive) {
                confirm("永久清理远端数据？", "将删除可回收的数据包、对象和过期会话。请先让其他设备完成同步并做好备份。", .gc)
            }
        }
    }

    private var samePhrase: Bool { phrase.utf8.elementsEqual(repeated.utf8) }

    private func backup(_ key: String) -> some View {
        Section("离线备份恢复密钥") {
            Text("请抄写并核对完整密钥，保存在安全的离线位置。不要存到同步笔记、截图或聊天记录中。")
            Text(verbatim: key).font(.body.monospaced()).fixedSize(horizontal: false, vertical: true)
            Button("我已离线备份") {
                confirm("已完整记录？", "确认后本机不再显示此密钥。轮换后如需口令解锁，请重新设置口令。", .acknowledge)
            }.disabled(state.pendingWrite)
        }
    }

    private func pairing(_ pair: SyncPair) -> some View {
        Section("设备配对") {
            if let id = pair.requester {
                Text("请求设备：\(pair.name ?? "")")
                Text(verbatim: id).font(.body.monospaced())
                Button("核对并批准") {
                    confirm("授权新设备读取整个库？", "请在对方设备上核对完整 ID：\n\(id)\n不要仅根据名称批准。", .approve(id))
                }.disabled(Date() >= pair.deadline)
            } else if let code = pair.code {
                Text("仅向可信设备出示此配对码。")
                Text(verbatim: code).font(.largeTitle.monospacedDigit().bold())
                if let uri = pair.uri, let qr = qrCode(uri) {
                    Image(decorative: qr, scale: 1).interpolation(.none).resizable().scaledToFit()
                        .frame(maxWidth: 190).padding(14).background(.white)
                }
            } else {
                Text("等待主机批准。请核对本机 ID，批准后自动同步。")
                Text(state.deviceID).font(.body.monospaced())
                Text("停止等待不会撤回已发送的申请，请同时在主机上拒绝。")
                    .font(.footnote).foregroundStyle(.secondary)
            }
            LabeledContent("截止时间", value: pair.deadline.formatted(date: .omitted, time: .standard))
            if state.error != nil { Button("重试检查") { send(.poll) } }
            Button(pair.requester != nil ? "拒绝申请" : "结束配对", role: .destructive) { send(.cancel) }
        }
    }

    private func qrCode(_ uri: String) -> CGImage? {
        let generator = CIFilter.qrCodeGenerator()
        generator.message = Data(uri.utf8)
        guard let output = generator.outputImage else { return nil }
        return CIContext().createCGImage(output, from: output.extent)
    }
}
