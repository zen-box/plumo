package app.plumo

import android.app.Application
import android.net.Uri
import android.provider.OpenableColumns
import androidx.compose.runtime.*
import androidx.compose.ui.text.input.TextFieldValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.*
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import java.io.File
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream

enum class Page { LIBRARY, SETTINGS, SYNC, EDITOR }
enum class Section(val label: String) { ALL("全部"), PINNED("置顶"), FOLDERS("文件夹"), TRASH("回收站") }

internal class Notebook(app: Application) : AndroidViewModel(app) {
    val vault = Vault(app.filesDir)
    private val prefs = app.getSharedPreferences("library", 0)
    private val resolver = app.contentResolver
    var page by mutableStateOf(Page.LIBRARY)
    var section by mutableStateOf(Section.ALL)
    var folder by mutableStateOf("")
    val currentFolder get() = if (section == Section.FOLDERS) folder else ""
    var data by mutableStateOf(LibraryData())
    var pins by mutableStateOf(prefs.getStringSet("pins", emptySet()).orEmpty().toSet())
    private val fontsDir = File(app.filesDir, "Fonts")
    private val trust = app.getSharedPreferences("plugin-trust", 0)
    private val legacyTheme = listOf("system", "plumo-light", "plumo-dark").getOrNull(prefs.getInt("theme", 0))
    var theme by mutableStateOf(prefs.getString("paper", legacyTheme) ?: "system")
    var themes by mutableStateOf(emptyList<PaperTheme>())
    var plugins by mutableStateOf(emptyList<NotePlugin>())
    var approvals by mutableStateOf(emptyMap<String, String>())
    var fonts by mutableStateOf(builtInFonts)
    var font by mutableStateOf(readFont(fontsDir, "system"))
    var fontSize by mutableIntStateOf(prefs.getInt("size", 17))
    var preview by mutableStateOf(prefs.getBoolean("preview", false))
    var sort by mutableIntStateOf(prefs.getInt("sort", 0))
    var busy by mutableStateOf(false)
    var message by mutableStateOf<String?>(null)
    var query by mutableStateOf("")
    var hits by mutableStateOf(emptyMap<String, String>())
    var searching by mutableStateOf(false)
    var path by mutableStateOf("")
    var body by mutableStateOf(TextFieldValue())
    var status by mutableStateOf("")
    private var saved = ""
    private var timer: Job? = null
    private val writes = Mutex()
    private var closing = false
    private var lookup: Job? = null

    init { reload() }
    fun preferences() {
        prefs.edit().putString("paper", theme).putInt("size", fontSize)
            .putBoolean("preview", preview).putInt("sort", sort).putStringSet("pins", pins).apply()
    }
    fun pin(key: String) {
        pins = if (key in pins) pins - key else pins + key
        preferences()
    }
    fun search(text: String) {
        lookup?.cancel()
        query = text
        hits = emptyMap()
        searching = text.isNotBlank() && section != Section.TRASH
        if (searching) lookup = viewModelScope.launch {
            try {
                delay(250)
                hits = withContext(Dispatchers.IO) { vault.find(text.trim()) }
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) { message = e.message ?: "搜索失败" }
            catch (_: LinkageError) { message = "内核搜索接口不可用" }
            finally { if (isActive) searching = false }
        }
    }
    fun select(tab: Section) {
        section = tab
        folder = ""
        search("")
    }
    private fun action(block: suspend () -> Unit) {
        if (busy) return
        busy = true
        viewModelScope.launch {
            try { block() }
            catch (e: CancellationException) { throw e }
            catch (e: Exception) { message = e.message ?: "操作失败" }
            catch (_: LinkageError) { message = "内核加载失败，请检查 ARM64 动态库和接口版本" }
            finally { busy = false }
        }
    }
    private suspend fun refresh() {
        data = withContext(Dispatchers.IO) { vault.load() }
        if (folder !in data.folders) folder = ""
        search(query)
    }
    fun reload() = action {
        refresh()
        refreshExtensions()
    }
    private suspend fun refreshExtensions() {
        themes = withContext(Dispatchers.IO) { loadThemes(vault.root) }
        if (theme != "system" && themes.none { it.id == theme }) theme = "system"
        plugins = withContext(Dispatchers.IO) { scanPlugins(vault.root) }
        approvals = plugins.filter { trust.getString(it.id, null) == it.fingerprint }
            .associate { it.id to it.fingerprint }
        val stale = trust.all.keys - approvals.keys
        if (stale.isNotEmpty()) {
            trust.edit().also { editor -> stale.forEach { editor.remove(it) } }.apply()
            message = "插件已变更或移除，已撤销原授权"
        }
        fonts = withContext(Dispatchers.IO) {
            builtInFonts + fontsDir.listFiles().orEmpty().filter { it.isFile && !it.name.endsWith(".tmp") }
                .sortedBy { it.name }.associate { it.name to it.nameWithoutExtension }
        }
        val id = prefs.getString("body-font", if (prefs.getBoolean("mono", false)) "mono" else "system") ?: "system"
        if (font.id != id) font = withContext(Dispatchers.IO) {
            runCatching { readFont(fontsDir, id) }.getOrNull()
        } ?: readFont(fontsDir, "system").also { message = "字体加载失败，已使用系统字体" }
    }
    fun selectFont(id: String) = action {
        font = withContext(Dispatchers.IO) { readFont(fontsDir, id) }
        prefs.edit().putString("body-font", id).apply()
    }
    fun authorize(plugin: NotePlugin, enable: Boolean) = action {
        if (enable) {
            check(withContext(Dispatchers.IO) { plugin in scanPlugins(vault.root) }) { "插件内容已变更，请重新扫描" }
            trust.edit().putString(plugin.id, plugin.fingerprint).apply()
            approvals = approvals + (plugin.id to plugin.fingerprint)
        } else {
            trust.edit().remove(plugin.id).apply()
            approvals = approvals - plugin.id
        }
    }
    fun install(kind: ImportKind, uri: Uri? = null, sample: String? = null) = action {
        val id = withContext(Dispatchers.IO) {
            val stream = if (uri != null) resolver.openInputStream(uri) ?: error("无法读取文件") else {
                require(sample in samples.keys && kind == ImportKind.PLUGIN)
                getApplication<Application>().assets.open("$sample/plugin.zip")
            }
            stream.use {
                when (kind) {
                    ImportKind.THEME -> installTheme(vault.root, it)
                    ImportKind.PLUGIN -> installPlugin(vault.root, it).id
                    ImportKind.FONT -> {
                        val name = resolver.query(requireNotNull(uri), arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                            if (c.moveToFirst()) c.getString(0) else null
                        } ?: error("无法读取字体名称")
                        installFont(fontsDir, name, it)
                    }
                }
            }
        }
        when (kind) {
            ImportKind.THEME -> { theme = id; preferences() }
            ImportKind.FONT -> prefs.edit().putString("body-font", id).apply()
            ImportKind.PLUGIN -> { trust.edit().remove(id).apply(); message = "已安装，请确认权限后启用" }
        }
        refreshExtensions()
    }
    fun change(block: Vault.() -> Unit) = action {
        withContext(Dispatchers.IO) { vault.block() }
        refresh()
    }
    fun relocate(note: Note, newName: String? = null, destination: String = "") = action {
        val key = withContext(Dispatchers.IO) {
            if (newName != null) vault.rename(note.rel, newName) else vault.move(note.rel, destination)
        }
        if (note.rel in pins) { pins = pins - note.rel + key; preferences() }
        refresh()
    }
    fun discard(note: Note) = action {
        withContext(Dispatchers.IO) { vault.discard(note.rel) }
        if (note.rel in pins) pin(note.rel)
        refresh()
    }
    fun open(note: Note? = null) = action {
        val parent = currentFolder
        val (key, text) = withContext(Dispatchers.IO) {
            if (note == null) vault.create(parent) to "" else note.rel to vault.read(note.rel)
        }
        lookup?.cancel()
        path = key
        body = TextFieldValue(text)
        saved = text
        status = "已保存"
        page = Page.EDITOR
    }
    fun edit(value: TextFieldValue) {
        if (closing) return
        val changed = value.text != body.text
        body = value
        if (!changed) return
        status = "待保存"
        timer?.cancel()
        timer = viewModelScope.launch { delay(650); flush() }
    }
    // Only debounce the timer. A write already dispatched to Rust must finish before the next one.
    fun flush(close: Boolean = false) {
        if (page != Page.EDITOR || closing) return
        timer?.cancel()
        closing = close
        viewModelScope.launch {
            writes.withLock {
                if (page != Page.EDITOR) return@withLock
                try {
                    val text = body.text
                    if (saved != text) {
                        status = "保存中…"
                        withContext(Dispatchers.IO) { vault.save(path, text) }
                        saved = text
                    }
                    if (body.text == saved) status = "已保存"
                    if (close) {
                        page = Page.LIBRARY
                        body = TextFieldValue()
                        saved = ""
                        reload()
                    }
                } catch (e: CancellationException) { throw e }
                catch (e: Exception) { status = "保存失败"; message = e.message ?: "保存失败，请重试或导出" }
                catch (_: LinkageError) { status = "保存失败"; message = "内核写入接口不可用，请导出正文" }
                finally { if (close) closing = false }
            }
        }
    }
    fun abandonFailedEdit() {
        if (page != Page.EDITOR || busy || closing || writes.isLocked || status != "保存失败") return
        timer?.cancel()
        body = TextFieldValue(saved)
        flush(close = true)
    }
    fun importFiles(uris: List<Uri>) = action {
        val parent = currentFolder
        val errors = withContext(Dispatchers.IO) {
            uris.mapNotNull { uri ->
                try {
                    val name = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
                        if (it.moveToFirst()) it.getString(0) else null
                    } ?: "导入笔记.md"
                    val text = importText(resolver.openInputStream(uri) ?: error("无法读取 $name"))
                    vault.import(parent, name.removeSuffix(".txt"), text)
                    null
                } catch (e: Exception) { e.message ?: "文件读取失败" }
            }
        }
        refresh()
        message = if (errors.isEmpty()) "已导入 ${uris.size} 篇笔记" else "${errors.size} 篇未导入：${errors.first()}"
    }
    fun export(uri: Uri, archive: Boolean) = action {
        val current = body.text
        val notes = data.notes
        withContext(Dispatchers.IO) {
            val out = resolver.openOutputStream(uri, "wt") ?: error("无法写入目标文件")
            if (!archive) out.bufferedWriter().use { it.write(current) }
            else ZipOutputStream(out.buffered()).use { zip ->
                for (note in notes) {
                    zip.putNextEntry(ZipEntry(note.rel).apply { time = note.time })
                    zip.write(vault.read(note.rel).toByteArray())
                    zip.closeEntry()
                }
            }
        }
        message = if (archive) "已导出 ${notes.size} 篇 Markdown 笔记" else "已导出笔记"
    }
}
