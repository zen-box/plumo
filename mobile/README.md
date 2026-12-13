# Plumo 移动端接入指南（iOS SwiftUI / Android Flutter）

`crates/plumo-ffi` 通过 C ABI 和 UTF-8 JSON 暴露笔记、搜索、主题、插件与同步功能。`plumo_core_version()` 的 `data.apiVersion` 为 **2**。同步和配对的新签名使用 `_v2` 符号，`plumo_device_generate`、`plumo_sync_test` 和非同步符号保持原签名。请同时更新头文件、包装器和各架构的原生库，不要复用旧 `.a` / `.so`。Dart 打开库时会检查 API 版本。

## 1. iOS（SwiftUI，在 macOS / Xcode 下构建）

```bash
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
# 真机静态库
cargo build --release -p plumo-ffi --target aarch64-apple-ios
# Apple Silicon 模拟器静态库
cargo build --release -p plumo-ffi --target aarch64-apple-ios-sim
```

在 Xcode 中新建 SwiftUI App 后：
1. 拖入对应的 `target/<target>/release/libplumo_ffi.a` 到 **Link Binary With Libraries**；
2. 在 **Objective-C Bridging Header** 里 `#import "plumo_ffi.h"`（头文件位于 `crates/plumo-ffi/include/plumo_ffi.h`）；
3. 加入 `mobile/ios/PlumoCore.swift`，通过 `PlumoCore.shared` 调用。`mobile/ios/PlumoApp.swift` 是笔记读写示例，不含同步 UI。

## 2. Android（Flutter `dart:ffi`）

在仓库根目录执行，按实际 Flutter 项目位置调整 `-o`：

```bash
cargo install cargo-ndk
rustup target add aarch64-linux-android armv7-linux-androideabi
cargo ndk -t arm64-v8a -t armeabi-v7a -o android/app/src/main/jniLibs build --release -p plumo-ffi
```

在 Flutter 项目的 `pubspec.yaml` 添加 `ffi: ^2.1.0`，引入 `mobile/android/plumo_core.dart`，调用 `PlumoCoreFfi.open()`。两端的调用都是阻塞式的，网络、磁盘和密钥操作请放到后台线程或 isolate，同一库串行处理。

## 3. 初始化与持久化

- `backendJson` 是 `SyncBackendConfig` 的 JSON 字符串。例如临时测试后端 `{"kind":"local-folder","path":"/tmp/plumo-demo/remote"}`。两台设备各用独立笔记目录，不能与同步目录重叠。可先用 `testBackend` 检查连接。
- 每台设备首次使用时调用 `generateDevice`，使用唯一且稳定的 ID（推荐 UUID；1 至 64 个 ASCII 字母、数字、`-` 或 `_`）。私密保存返回的 `deviceJson`。不要每次启动重新生成，也不要在两台设备间复制。直接使用 C 时，将 `plumo_device_generate` 的 `data` 对象编码为 JSON 字符串。
- 新加密库只由第一台设备调用 `initE2EE(backendJson, deviceJson, name)`，保存 `checkpointJson`，提示用户离线保管 `recoveryKey`。已有加密库使用下方配对流程或 `unlockRecovery` / `unlockPassphrase`，不要重复初始化。只有用户明确选择明文同步时才调用 `initPlaintext(deviceJson)`，不能在解锁失败时回退到明文。
- `checkpointJson` 是不透明字符串，包含设备私钥、加密模式、**所有代**密钥的 `Keyring` 和 `LocalSyncState`。应用负责按设备、库和后端原子保存整串，并在重启后继续使用最新值。不要只提取当前代密钥。建议用 Keychain / Android Keystore 保护的密钥加密应用私有文件。设备、检查点、配对状态和后端凭据不得写入笔记目录、同步目录或日志。

## 4. 配对（必须由主机确认）

两端先各自配置同一后端。配对码或 URI 不包含存储凭据，不能代替后端配置。

1. 已解锁主机调用 `startPairing(backendJson, checkpointJson)`，保存 `sessionId`，显示六位 `code` 或 `uri` 二维码及 `expiresAtMs`。每个进程只保留一个主机会话，不跨进程重启恢复。
2. 新设备调用 `joinPairing(backendJson, codeOrUri, deviceJson, name)`，私下暂存 `guestJson` 和返回的截止时间。此时还没有库密钥。
3. 主机定时调用 `pollHost(sessionId)`。`waiting` 时继续等待，`request` 时展示 `deviceId`、`name` 供用户核对。**只有用户确认后**才调用 `approvePairing(sessionId, checkpointJson)`。拒绝或退出时调用 `cancelPairing(sessionId)`。`failed` / `expired` 为终态，重新发起配对。
4. 新设备定时调用 `pollGuest(backendJson, guestJson)`。`waiting` 时继续等待；仅 `accepted` 时保存 `vaultId` 和 `checkpointJson` 并开始同步。`rejected` / `expired` 不得继续。终态后丢弃 `guestJson`。邀请码有效期为 5 分钟，等待确认的截止时间再延长 5 分钟，以各自的 `expiresAtMs` 为准。

## 5. 同步、错误与密钥轮换

Swift 使用 `runSync`，Dart 使用 `syncRun`。C 入口为 `plumo_sync_run_v2(vault_root, backend_json, checkpoint_json, options_json)`。默认选项为 `{}`。本地笔记已加密时传 `localKeyB64`（32 字节本地密钥的 Base64），它不是远端库密钥。

每次同步和 `gc` 后都要保存返回的 `checkpointJson`，即使 `keysChanged` 为假。失败时也可能已刷新密钥或推进进度。以下 Dart 示例中的 `saveSecurely` 由应用实现：

```dart
try {
  final report = core.syncRun(
    vaultRoot: root, backendJson: backend, checkpointJson: latest,
  );
  await saveSecurely(report['checkpointJson'] as String);
} on PlumoSyncError catch (e) {
  await saveSecurely(e.checkpointJson);
  rethrow;
}
```

Swift 同样捕获 `PlumoSyncError`。只有用户确认大批删除（`massDelete`）或将另一笔记目录与远端合并（`vaultMismatch`）后，才可在下一次调用分别传 `allowMassDelete: true` 或 `rebind: true`。参数校验等错误可能不带检查点，此时保留原值。

管理加密库前先同步到最新代。通过 `devices` 查看设备，`revokeDevice` 撤销设备并轮换密钥，必须保存新检查点并离线备份新恢复密钥。旧设备仍能读取已有历史；轮换后如需口令解锁，请重新 `setPassphrase`。单独调用 `regenerateRecovery` 时也要替换旧恢复密钥。

直接调用 C 时，所有 `_v2` 参数均为非空指针、以 NUL 结尾的 UTF-8 字符串。成功读取 `{"ok":true,"data":...}`，失败读取 `{"ok":false,"error":"..."}`；同步或 GC 失败时检查顶层 `checkpointJson`、`massDelete`、`vaultMismatch`。每个返回字符串都要调用一次 `plumo_free_string`；Swift 和 Dart 包装器已代为释放。

本地验证：`cargo test --offline --locked -p plumo-ffi`。测试使用临时目录模拟两台设备及共享后端，不需要云服务。
