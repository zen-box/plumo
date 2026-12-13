package app.plumo

import androidx.compose.ui.graphics.Color
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.InputStream
import java.nio.file.Files
import java.security.MessageDigest
import java.util.zip.ZipInputStream

internal data class PaperTheme(val id: String, val name: String, val dark: Boolean, val paper: Color,
    val ink: Color, val muted: Color, val edge: Color, val accent: Color, val sidebar: Color)

private fun JSONObject.rgba(key: String): Color = getJSONArray(key).run {
    Color(getInt(0), getInt(1), getInt(2), getInt(3))
}

internal fun loadThemes(root: File): List<PaperTheme> {
    val rows = Core.call("plumo_themes_load", root.path) as JSONArray
    return List(rows.length()) { i -> rows.getJSONObject(i).run {
        PaperTheme(getString("id"), getString("name"), getString("appearance") == "dark",
            rgba("background"), rgba("foreground"), rgba("muted"), rgba("border"), rgba("accent"), rgba("sidebar"))
    } }.distinctBy { it.id }
}

private fun extensionId(id: String) = id.also {
    require(it.matches(Regex("[a-zA-Z0-9_-][a-zA-Z0-9_.-]{0,95}")) && !it.endsWith('.')) { "扩展标识无效" }
}

internal fun InputStream.bounded(limit: Int): ByteArray {
    val out = ByteArrayOutputStream()
    val buf = ByteArray(8192)
    while (true) {
        val n = read(buf)
        if (n < 0) return out.toByteArray()
        require(out.size() + n <= limit) { "文件超过大小限制" }
        out.write(buf, 0, n)
    }
}

internal fun installTheme(root: File, input: InputStream): String {
    val json = JSONObject(input.bounded(256 * 1024).decodeToString(throwOnInvalidSequence = true).removePrefix("\uFEFF"))
    val id = extensionId(json.getString("id"))
    require(id != "system" && loadThemes(root).none { it.id == id }) { "已存在同名主题" }
    val colors = json.getJSONObject("colors")
    for (key in colors.keys()) require(colors.isNull(key) || colors.getString(key).matches(Regex("#[0-9a-fA-F]{6}([0-9a-fA-F]{2})?"))) { "主题颜色格式错误" }
    val file = File(root, ".plumo/themes/$id.json")
    file.parentFile!!.mkdirs()
    check(file.createNewFile()) { "主题文件已存在" }
    try {
        file.writeText(json.toString())
        require(loadThemes(root).any { it.id == id }) { "内核不支持该主题" }
    } catch (e: Throwable) { file.delete(); throw e }
    return id
}

internal data class NotePlugin(val id: String, val name: String, val version: String, val hash: String,
    val manifestHash: String, val permissions: String) {
    val fingerprint get() = "$hash:$manifestHash"
}

private fun digest(bytes: ByteArray) = MessageDigest.getInstance("SHA-256").digest(bytes)
    .joinToString("") { "%02x".format(it) }

private fun pluginInfo(raw: ByteArray, source: (String) -> ByteArray): NotePlugin {
    val manifest = JSONObject(raw.decodeToString(throwOnInvalidSequence = true))
    val id = extensionId(manifest.getString("id"))
    val main = manifest.optString("main", "main.js")
    require(main.split('/').all { extensionId(it).isNotEmpty() } && main.endsWith(".js")) { "插件入口无效" }
    val platforms = manifest.optJSONArray("platforms")
    require(manifest.optInt("apiVersion", 1) == 1 && (platforms == null || platforms.length() == 0 ||
        (0 until platforms.length()).any { platforms.getString(it) == "android" })) { "插件不支持 Android API v1" }
    val permissions = manifest.optJSONArray("permissions") ?: JSONArray()
    require((0 until permissions.length()).all { permissions.getString(it) == "notes:read" }) { "插件请求了不支持的权限" }
    val bytes = source(main)
    val script = bytes.decodeToString(throwOnInvalidSequence = true)
    val contributes = manifest.getJSONObject("contributes")
    require((contributes.optBoolean("statusBar") && "plumo.statusBar(" in script) ||
        ((contributes.optJSONArray("views")?.length() ?: 0) > 0 && "plumo.panel(" in script)) { "未找到声明式状态栏或面板" }
    return NotePlugin(id, manifest.getString("name"), manifest.getString("version"), digest(bytes), digest(raw),
        if (permissions.length() > 0) "notes:read" else "无额外权限")
}

internal fun scanPlugins(root: File): List<NotePlugin> = File(root.canonicalFile, ".plumo/plugins").listFiles().orEmpty().mapNotNull { dir ->
    runCatching {
        require(dir.isDirectory && dir.canonicalFile == dir.absoluteFile)
        val manifest = File(dir, "manifest.json")
        require(manifest.canonicalFile == manifest.absoluteFile)
        val raw = manifest.inputStream().use { it.bounded(128 * 1024) }
        pluginInfo(raw) { main ->
            val file = File(dir, main)
            require(file.canonicalFile == file.absoluteFile)
            file.inputStream().use { it.bounded(1024 * 1024) }
        }.also { require(it.id == dir.name) }
    }.getOrNull()
}.sortedBy { it.id }

internal fun installPlugin(root: File, input: InputStream): NotePlugin {
    val files = mutableMapOf<String, ByteArray>()
    var remaining = 2 * 1024 * 1024
    ZipInputStream(input).use { zip ->
        var count = 0
        while (true) {
            val entry = zip.nextEntry ?: break
            require(++count <= 64) { "插件包文件过多" }
            val path = entry.name.trimEnd('/')
            require(path.split('/').none { it.isEmpty() || it == ".." || it == "." || '\\' in it || ':' in it } && path !in files) { "插件包路径无效" }
            val bytes = zip.bounded(remaining)
            remaining -= bytes.size
            if (!entry.isDirectory) files[path] = bytes
        }
    }
    val manifest = files.keys.singleOrNull { it.substringAfterLast('/') == "manifest.json" } ?: error("请选择单个 Plumo 插件 ZIP")
    val raw = files.getValue(manifest)
    require(raw.size <= 128 * 1024)
    val prefix = manifest.removeSuffix("manifest.json")
    var entry = ""
    val plugin = pluginInfo(raw) { main ->
        entry = main
        checkNotNull(files[prefix + main]) { "缺少插件入口" }.also { require(it.size <= 1024 * 1024) }
    }
    val parent = File(root, ".plumo/plugins").apply { mkdirs() }
    val dest = File(parent, plugin.id)
    check(!dest.exists()) { "同名插件已存在" }
    val temp = Files.createTempDirectory(parent.toPath(), ".install-").toFile()
    try {
        File(temp, entry).apply { parentFile!!.mkdirs(); writeBytes(files.getValue(prefix + entry)) }
        File(temp, "manifest.json").writeBytes(raw)
        Files.move(temp.toPath(), dest.toPath())
    } finally { temp.deleteRecursively() }
    return plugin
}

internal fun evaluatePlugins(root: File, approvals: Map<String, String>, path: String, text: String, stats: JSONObject, dirty: Boolean): JSONArray {
    if (approvals.isEmpty()) return JSONArray()
    val plugins = scanPlugins(root)
    // Rust keys trust by manifest ID, not by directory. Never pass trust if an unverified
    // directory could contribute a second manifest with the same ID.
    val dirs = File(root, ".plumo/plugins").listFiles().orEmpty().filter { it.isDirectory }
    require(dirs.map { it.name }.toSet() == plugins.map { it.id }.toSet()) { "存在无效插件，请检查插件目录" }
    val trusted = plugins.filter { approvals[it.id] == it.fingerprint }.associate { it.id to it.hash }
    if (trusted.isEmpty()) return JSONArray()
    val words = stats.getInt("words")
    val ctx = JSONObject().put("path", path).put("title", stats.optJSONArray("headings")?.optJSONObject(0)?.optString("text")
        ?.takeIf { it.isNotBlank() } ?: path.substringAfterLast('/').substringBeforeLast('.'))
        .put("words", words).put("chars", text.codePointCount(0, text.length)).put("lines", text.count { it == '\n' } + 1)
        .put("headings", stats.getJSONArray("headings").length()).put("reading_minutes", ((words + 299) / 300).coerceAtLeast(1))
        .put("is_dirty", dirty)
    return Core.call("plumo_plugins_eval", root.path, JSONObject(trusted).toString(), ctx.toString()) as JSONArray
}
