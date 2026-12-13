# Plumo Android

独立的 Kotlin + Jetpack Compose 工程，Android 8.0（API 26）以上，当前打包 `arm64-v8a`。运行时通过 JNA 调用 Rust C ABI v2。Gradle 从当前工作区编译 `plumo-ffi`，不使用旧 Dart 绑定旁的动态库。

## 构建与安装

需要 JDK 17、SDK 35、NDK 27.2.12479018、Rust、`cargo-ndk` 和 Rust 目标 `aarch64-linux-android`。本机在 PowerShell 中运行：

```powershell
Set-Location E:\markdown\mobile\android
$env:JAVA_HOME='E:\android-env\jdk17'
$env:ANDROID_HOME='E:\android-env\sdk'
$env:ANDROID_USER_HOME='E:\android-env\android-home'
$env:GRADLE_USER_HOME='E:\android-env\gradle-home'
$env:ANDROID_NDK_HOME="$env:ANDROID_HOME\ndk\27.2.12479018"
.\gradlew.bat assembleDebug testDebugUnitTest lintDebug --console=plain
& "$env:ANDROID_HOME\platform-tools\adb.exe" devices
& "$env:ANDROID_HOME\platform-tools\adb.exe" install -r .\build\outputs\apk\debug\Plumo-debug.apk
```

安装需要已授权的 ARM64 设备。当前产物为调试签名，不能用作正式分发包。不要为了处理签名冲突直接卸载有数据的旧版。

## 数据与操作

- 首页可按标题、路径和正文搜索，正文由当前 Rust 接口最多返回 80 条匹配行。文件夹页内新建或导入到当前目录。笔记菜单支持置顶、改名、移动和移入回收站；同名导入和恢复不会覆盖已有笔记。
- 编辑后约 650 ms 自动保存，切到后台时触发写入，返回列表前等待保存。保存失败时可重试或通过更多菜单导出当前正文。放弃修改会丢弃未保存内容。
- 本机正文是应用私有目录 `files/Notes` 下的明文 Markdown，回收站位于 `files/Deleted`。系统文件选择器支持批量导入 UTF-8 文本，单篇不超过 8 MiB。设置里导出的 ZIP 是明文，只包含正常笔记，不含附件、回收站或同步配置。卸载或清除数据前请备份。
- 同步页可选 HTTPS WebDAV、S3 兼容对象存储或 GitHub，建议使用专用目录、桶前缀或私有仓库。已连接时显示当前服务；切换前先备份并确认能恢复原加密库。Android 尚未接入本地目录后端。首台设备创建加密库并离线保管恢复密钥，其他设备使用恢复密钥、已设置的主密码或已有设备提供的配对码加入。加入后点击“立即同步”，首次合并前先做好备份。同步为手动触发。凭据与进度使用 Android Keystore 加密，断开仅清除本机连接，不在远端撤销设备。

## 主题、字体与插件

- 设置 → 主题：跟随系统、默认浅色、默认深色、樱、北欧夜，或导入 Plumo 主题 JSON（最多 256 KiB）。使用内核解析的背景、正文、次要文字、边框、强调色和侧栏色。字号、字体单独设置。
- 设置 → 正文字体：点右侧箭头切换系统默认、衬线、等宽或已导入的 TTF、OTF、TTC（最多 48 MiB）。预览、源码和阅读共用字体。文件只保存在应用私有的 `files/Fonts` 目录。
- 设置 → 插件：安装「字数目标」「写作统计」或导入单个插件 ZIP（最多 64 项、解压总计 2 MiB）。安装后点“启用”，核对权限后本机授权，点编辑器底部状态栏打开面板。停用或清单、入口内容变更后原授权失效。
- 仅支持 Android API v1 声明式插件，ZIP 内须有一份 `manifest.json` 和入口 JS，仅允许 `notes:read` 权限或无额外权限。内核解析 `plumo.statusBar` 和 `plumo.panel`，不运行通用 JavaScript。Markdown 节点显示为纯文本，不执行按钮动作。构建取用 `notes/.plumo/plugins` 下两个示例的清单和入口文件。
- `ExtensionsTest` 通过宿主机 Rust 验证三种云端配置可创建后端，在读取无效进度时停止，不联网。还覆盖主题导入、插件状态栏与面板、授权变更和文件校验。设备验收需另测三种真实服务、Keystore、重启后的偏好、字体加载、主题和插件显示。

## Rust 更新后的回归

1. 检查 `crates/plumo-ffi/include/plumo_ffi.h`、`src/lib.rs` 和 `src/sync_v2.rs` 的导出及 JSON 契约。Android 的调用集中在 `Vault.kt`、`Sync.kt` 和 `Editor.kt` 的目录统计处。保留失败响应中的 `checkpointJson`。
2. 重跑上述 Gradle 命令。`CoreIntegrationTest` 使用宿主机动态库和临时目录验证笔记、加密双端同步及配对，不需要真实账号。`EditorTest` 和 `VaultTest` 覆盖选区、换行、搜索、导入校验与恢复冲突。
3. 设备验收：冷启动后新建中文笔记，输入后立即返回、切后台、旋转和重新打开；核对列表与阅读、目录、文件选择器、ZIP 内容和恢复冲突。使用测试 WebDAV 目录验证连接、加入、双向修改、断网重试、应用重启后的凭据读取及断开。宿主机测试不能替代这些步骤。
