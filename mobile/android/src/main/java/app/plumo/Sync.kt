package app.plumo

import android.app.Application
import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import java.io.File
import java.net.URI
import java.security.KeyStore
import java.security.MessageDigest
import java.util.UUID
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import org.json.JSONObject

internal enum class JoinMode(val label: String) {
    RECOVERY("恢复密钥"), PASSWORD("主密码"), PAIR("配对码"), CREATE("新建")
}

internal enum class SyncGuard(val option: String) {
    DELETE("allowMassDelete"), REBIND("rebind")
}

internal enum class Provider(val kind: String, val label: String, val fields: Map<String, String>) {
    DAV("web-dav", "WebDAV", linkedMapOf("url" to "HTTPS 目录地址", "username" to "用户名", "password" to "应用密码")),
    S3("s3", "S3", linkedMapOf("endpoint" to "HTTPS 端点", "region" to "区域", "bucket" to "存储桶",
        "prefix" to "目录前缀（可选）", "access_key" to "Access Key ID", "secret_key" to "Secret Access Key")),
    GITHUB("git-hub", "GitHub", linkedMapOf("owner" to "所有者", "repo" to "仓库名", "branch" to "分支", "token" to "访问令牌"));

    fun initial() = when (this) {
        DAV -> emptyMap()
        S3 -> mapOf("region" to "us-east-1")
        GITHUB -> mapOf("branch" to "main")
    }

    fun config(values: Map<String, String>): String {
        val json = JSONObject().put("kind", kind)
        for ((key, label) in fields) {
            val raw = values[key].orEmpty()
            val value = if (key == "password" || key == "secret_key") raw else raw.trim()
            if ((key != "prefix" && value.isBlank()) || value.any { it.isISOControl() }) throw SyncFailure("请检查$label。")
            when (key) {
                "url", "endpoint" -> {
                    val uri = runCatching { URI(value) }.getOrNull()
                    if (uri == null || uri.scheme != "https" || uri.host.isNullOrBlank() || uri.userInfo != null ||
                        uri.query != null || uri.fragment != null || uri.port == 0 || uri.port > 65535 ||
                        (key == "endpoint" && uri.path.trim('/').isNotEmpty())) throw SyncFailure("请输入有效的$label。")
                }
                "username" -> if (':' in value) throw SyncFailure("用户名不能包含冒号。")
                "bucket", "owner", "repo", "region" -> if (!value.matches(Regex("[A-Za-z0-9_.-]+")) || value.all { it == '.' })
                    throw SyncFailure("请检查$label。")
                "prefix" -> if (value.split('/').any { it == "." || it == ".." }) throw SyncFailure("目录前缀无效。")
            }
            json.put(key, value)
        }
        return json.toString()
    }
}

internal fun syncLocation(config: String): String = with(JSONObject(config)) {
    when (getString("kind")) {
        Provider.DAV.kind -> "WebDAV · ${getString("url")}"
        Provider.S3.kind -> "S3 · ${getString("endpoint").trimEnd('/')}/${getString("bucket")}/${optString("prefix").trim('/')}"
        Provider.GITHUB.kind -> "GitHub · ${getString("owner")}/${getString("repo")} · ${getString("branch")}"
        else -> "未知存储服务"
    }
}

// Credentials and the opaque Rust checkpoint are persisted as one encrypted record.
internal data class SyncProfile(
    val backend: String,
    val checkpoint: String,
    val vault: String,
    val recovery: String = "",
    val lastSync: Long = 0,
    val summary: String = ""
) {
    override fun toString() = "SyncProfile(redacted)"

    fun encode(): ByteArray = JSONObject().put("backend", backend).put("checkpoint", checkpoint)
        .put("vault", vault).put("recovery", recovery).put("lastSync", lastSync)
        .put("summary", summary).toString().toByteArray()
}

private class SyncStorage(app: Application, root: String) {
    private val vault = File(root).canonicalFile
    private val alias = "plumo.sync.v1." + MessageDigest.getInstance("SHA-256")
        .digest(vault.path.toByteArray()).joinToString("") { "%02x".format(it) }
    private val file = File(app.noBackupFilesDir, alias).canonicalFile
    private val atomic = AtomicFile(file)
    private val keys = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

    init {
        check(!file.toPath().startsWith(vault.toPath()) && file.parentFile == app.noBackupFilesDir.canonicalFile)
    }

    private fun existingKey() = keys.getKey(alias, null) as SecretKey?

    fun prepare(): SecretKey = existingKey() ?: KeyGenerator.getInstance(
        KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore"
    ).run {
        init(KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256).build())
        generateKey()
    }

    fun read(): SyncProfile? {
        if (!file.exists() && !File("$file.bak").exists()) return null
        val bytes = atomic.readFully()
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, checkNotNull(existingKey()), GCMParameterSpec(128, bytes, 0, 12))
        cipher.updateAAD(alias.toByteArray())
        val json = JSONObject(String(cipher.doFinal(bytes, 12, bytes.size - 12), Charsets.UTF_8))
        return SyncProfile(json.getString("backend"), json.getString("checkpoint"), json.getString("vault"),
            json.getString("recovery"), json.getLong("lastSync"), json.getString("summary"))
    }

    fun write(profile: SyncProfile) {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, prepare())
        cipher.updateAAD(alias.toByteArray())
        val iv = cipher.iv
        check(iv.size == 12)
        val payload = cipher.doFinal(profile.encode())
        val output = atomic.startWrite()
        try {
            output.write(iv)
            output.write(payload)
            output.fd.sync()
        } catch (e: Exception) {
            atomic.failWrite(output)
            throw e
        }
        atomic.finishWrite(output)
        // AtomicFile may only log a failed rename. Never advance on a silent failure.
        check(read() == profile)
    }

    fun clear() {
        atomic.delete()
        check(!file.exists() && !File("$file.bak").exists() && !File("$file.new").exists())
        keys.deleteEntry(alias)
    }
}

private val syncLock = Mutex()
private class SyncFailure(val reason: String) : Exception()

// Errors and warnings from a remote server may include URLs, paths or other private data.
private fun failure(reply: JSONObject): String {
    val error = reply.optString("error")
    return when {
        reply.optBoolean("massDelete") -> "检测到大量删除，同步已暂停。请先检查本地笔记和备份。"
        reply.optBoolean("vaultMismatch") -> "本地目录与上次同步不符。请核对笔记库，避免误合并。"
        "401" in error || "403" in error -> "远端拒绝访问，请检查凭据和读写权限。"
        "已经有 Plumo" in error -> "远端已有加密库，请选择加入方式。"
        "主密码错误" in error -> "主密码不正确。"
        "没有设置主密码" in error -> "远端未设置主密码，请使用恢复密钥或配对码。"
        "恢复密钥" in error -> "无法使用此恢复密钥，请检查密钥和远端目录。"
        "配对" in error -> "配对失败，请核对目录并获取新的配对码。"
        "撤销" in error -> "设备可能已被撤销，请在已授权的设备上检查。"
        "404" in error || "清单" in error || "manifest" in error -> "未找到加密库，请检查存储位置和访问权限。"
        "TLS" in error || "证书" in error -> "无法建立安全连接，请检查服务器证书。"
        else -> "操作失败，请检查网络、存储位置和访问权限后重试。"
    }
}

private suspend fun call(name: String, vararg args: String): JSONObject = withContext(Dispatchers.IO) {
    val result = Core.raw(name, *args)
    if (!result.getBoolean("ok")) throw SyncFailure(failure(result))
    result.getJSONObject("data")
}

private fun summary(data: JSONObject) = buildString {
    append("上传 ${data.optInt("uploaded")}    下载 ${data.optInt("downloaded")}    删除 ${data.optInt("deleted")}")
    append("\n冲突 ${data.optInt("conflicts")}    跳过 ${data.optInt("skipped")}    警告 ${data.optJSONArray("warnings")?.length() ?: 0}")
    if (data.optBoolean("keysChanged")) append("\n加密密钥已更新")
}

internal class SyncViewModel(app: Application) : AndroidViewModel(app) {
    private lateinit var root: String
    private lateinit var storage: SyncStorage
    private var persisted: SyncProfile? = null
    private var stopPairing = false
    var profile by mutableStateOf<SyncProfile?>(null)
        private set
    var ready by mutableStateOf(false)
        private set
    var unsaved by mutableStateOf(false)
        private set
    var busy by mutableStateOf("")
        private set
    var message by mutableStateOf("")
        private set
    var error by mutableStateOf("")
        private set
    var guard by mutableStateOf<SyncGuard?>(null)
        private set
    var pairingId by mutableStateOf("")
        private set
    var provider by mutableStateOf(Provider.DAV)
        private set
    var fields by mutableStateOf(provider.initial())
        private set
    fun select(service: Provider) {
        if (busy.isNotEmpty() || service == provider || profile != null) return
        provider = service
        fields = service.initial()
        secret = ""
        message = ""
        error = ""
    }
    fun update(key: String, value: String) {
        if (busy.isEmpty() && key in provider.fields) {
            fields = fields + (key to value)
            message = ""
            error = ""
        }
    }
    var deviceName by mutableStateOf(Build.MODEL.orEmpty().ifBlank { "Android" })
    var mode by mutableStateOf(JoinMode.RECOVERY)
    var secret by mutableStateOf("")
    val canLeave get() = busy.isEmpty() && !unsaved && profile?.recovery.isNullOrEmpty()

    private fun resetForm() {
        provider = Provider.DAV
        fields = provider.initial()
        secret = ""
        mode = JoinMode.RECOVERY
    }

    fun leave(onBack: () -> Unit) {
        if (!canLeave) return
        resetForm()
        ready = false
        profile = null
        persisted = null
        guard = null
        error = ""
        message = ""
        onBack()
    }

    fun open(path: String) {
        if (ready || busy.isNotEmpty()) return
        root = path
        operate("读取同步设置…", verify = false) {
            withContext(Dispatchers.IO) {
                storage = SyncStorage(getApplication(), path)
                persisted = storage.read()
            }
            profile = persisted
            ready = true
        }
    }

    private fun operate(label: String, verify: Boolean = true, block: suspend () -> Unit) {
        if (busy.isNotEmpty()) return
        busy = label
        message = ""
        error = ""
        viewModelScope.launch {
            try {
                syncLock.withLock {
                    // A blocking native call can commit remotely even if the Activity is destroyed.
                    // Finish persisting its result before another screen can start an operation.
                    withContext(NonCancellable) {
                        if (verify) {
                            val latest = withContext(Dispatchers.IO) { storage.read() }
                            if (latest != persisted && !(unsaved && latest == profile)) {
                                throw SyncFailure("同步设置已在其他窗口更改，请重新进入此页面。")
                            }
                        }
                        block()
                    }
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: SyncFailure) {
                error = e.reason
            } catch (_: LinkageError) {
                error = "无法加载同步模块，请检查应用版本。"
            } catch (_: Exception) {
                error = when {
                    unsaved -> "无法保存最新进度，请检查设备存储和系统密钥后重试。"
                    !ready -> "无法读取本机同步设置，请检查系统密钥后重试。"
                    else -> "操作未完成，请检查设备存储、网络和同步设置。"
                }
            } finally {
                busy = ""
                pairingId = ""
            }
        }
    }

    private suspend fun save(next: SyncProfile) {
        profile = next
        unsaved = true
        withContext(Dispatchers.IO) { storage.write(next) }
        persisted = next
        unsaved = false
    }

    fun retrySave() {
        if (unsaved) operate("保存同步进度…") { save(checkNotNull(profile)) }
    }

    private fun backend() = provider.config(fields)

    fun test() = operate("测试远端读写…") {
        val data = call("plumo_sync_test", profile?.backend ?: backend())
        message = "连接成功，读写耗时 ${data.getLong("latencyMs")} 毫秒。"
    }

    fun connect() {
        if (!ready || profile != null) return
        operate(if (mode == JoinMode.CREATE) "创建加密库…" else "加入加密库…") {
            val config = backend()
            val name = deviceName.trim()
            if (name.isEmpty()) throw SyncFailure("请填写设备名称。")
            if (mode != JoinMode.CREATE && secret.isEmpty()) throw SyncFailure("请输入${mode.label}。")
            if ('\u0000' in secret || '\u0000' in name) throw SyncFailure("输入包含无效字符。")
            withContext(Dispatchers.IO) { storage.prepare() }
            val id = UUID.randomUUID().toString()
            val device = call("plumo_device_generate", id).toString()
            val data = when (mode) {
                JoinMode.CREATE -> call("plumo_sync_init_e2ee_v2", config, device, name)
                JoinMode.RECOVERY -> call("plumo_sync_unlock_recovery_v2", config, device, name, secret.trim())
                JoinMode.PASSWORD -> call("plumo_sync_unlock_passphrase_v2", config, device, name, secret)
                JoinMode.PAIR -> pair(config, device, name, id)
            }
            val recovery = if (mode == JoinMode.CREATE) data.getString("recoveryKey") else ""
            val next = SyncProfile(config, data.getString("checkpointJson"), data.getString("vaultId"), recovery)
            resetForm()
            save(next)
        }
    }

    private suspend fun pair(config: String, device: String, name: String, id: String): JSONObject {
        val session = call("plumo_pair_join_v2", config, secret.trim(), device, name)
        val guest = session.getString("guestJson")
        val expires = session.getLong("expiresAtMs")
        stopPairing = false
        pairingId = id
        busy = "等待另一台设备确认…"
        while (!stopPairing && System.currentTimeMillis() < expires) {
            delay(2500)
            if (stopPairing) break
            val result = call("plumo_pair_guest_poll_v2", config, guest)
            when (result.getString("status")) {
                "accepted" -> return result
                "waiting" -> continue
                "rejected" -> throw SyncFailure("配对请求已被拒绝。")
                else -> break
            }
        }
        throw SyncFailure(if (stopPairing) "已停止等待，请在另一台设备上取消配对。" else "配对已过期，请重新获取配对码。")
    }

    fun stopWaiting() { stopPairing = true }

    fun acknowledge() {
        val current = profile ?: return
        if (!unsaved) operate("保存设置…") { save(current.copy(recovery = "")) }
    }

    fun sync(confirmed: SyncGuard? = null) {
        val current = profile ?: return
        if (unsaved || current.recovery.isNotEmpty() || (confirmed != null && confirmed != guard)) return
        operate("正在同步笔记和附件…") {
            guard = null
            val options = JSONObject()
            if (confirmed != null) options.put(confirmed.option, true)
            val reply = withContext(Dispatchers.IO) {
                Core.raw("plumo_sync_run_v2", root, current.backend, current.checkpoint, options.toString())
            }
            if (reply.getBoolean("ok")) {
                val data = reply.getJSONObject("data")
                save(current.copy(checkpoint = data.getString("checkpointJson"),
                    lastSync = System.currentTimeMillis(), summary = summary(data)))
                message = "同步完成。"
            } else {
                // Failure can still advance the keyring or progress. Never discard that checkpoint.
                (reply.opt("checkpointJson") as? String)?.takeIf { it.isNotEmpty() }?.let {
                    save(current.copy(checkpoint = it))
                }
                guard = when {
                    reply.optBoolean("massDelete") -> SyncGuard.DELETE
                    reply.optBoolean("vaultMismatch") -> SyncGuard.REBIND
                    else -> null
                }
                throw SyncFailure(failure(reply))
            }
        }
    }

    fun disconnect() {
        if (!canLeave || !::storage.isInitialized) return
        operate("断开连接…", verify = ready) {
            withContext(Dispatchers.IO) { storage.clear() }
            profile = null
            persisted = null
            guard = null
            ready = true
            resetForm()
            message = "已移除本机同步设置，笔记未删除。"
        }
    }
}
