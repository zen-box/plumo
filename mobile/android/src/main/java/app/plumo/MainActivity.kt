package app.plumo

import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.*
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts.*
import androidx.activity.viewModels
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.core.view.WindowCompat
import com.composables.icons.lucide.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import java.time.LocalDate

class MainActivity : ComponentActivity() {
    private val book by viewModels<Notebook>()
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            val systemDark = isSystemInDarkTheme()
            val id = if (book.theme != "system") book.theme else if (systemDark) "plumo-dark" else "plumo-light"
            val paper = book.themes.firstOrNull { it.id == id }
            val dark = paper?.dark ?: (id == "plumo-dark")
            LaunchedEffect(dark) {
                WindowCompat.getInsetsController(window, window.decorView).apply {
                    isAppearanceLightStatusBars = !dark
                    isAppearanceLightNavigationBars = !dark
                }
            }
            PlumoTheme(dark, paper) { Plumo(book) }
        }
    }
    override fun onPause() {
        book.flush()
        super.onPause()
    }
}

@Composable private fun Plumo(book: Notebook) {
    val context = LocalContext.current
    val state = rememberLazyListState()
    val snack = remember { SnackbarHostState() }
    val importer = rememberLauncherForActivityResult(OpenMultipleDocuments()) { if (it.isNotEmpty()) book.importFiles(it) }
    val exporter = rememberLauncherForActivityResult(CreateDocument("text/markdown")) {
        if (it != null && book.page == Page.EDITOR) book.export(it, false)
    }
    val archive = rememberLauncherForActivityResult(CreateDocument("application/zip")) {
        if (it != null) book.export(it, true)
    }
    LaunchedEffect(book.message) {
        book.message?.let { snack.showSnackbar(it); book.message = null }
    }
    LaunchedEffect(book.section, book.folder, book.query, book.sort) { state.scrollToItem(0) }
    var confirmDiscard by remember { mutableStateOf(false) }
    fun leaveEditor() {
        if (book.busy) return
        if (book.status == "保存失败") confirmDiscard = true else book.flush(true)
    }
    BackHandler(book.page == Page.EDITOR) { leaveEditor() }
    if (confirmDiscard && book.page == Page.EDITOR) {
        AlertDialog({ confirmDiscard = false }, title = { Text("修改尚未保存") },
            text = { Text("可返回编辑器导出 Markdown。放弃后将丢失上次保存以来的修改。") },
            confirmButton = { TextButton({ confirmDiscard = false; book.flush(true) }) { Text("重试保存") } },
            dismissButton = {
                TextButton({ confirmDiscard = false }) { Text("继续编辑") }
                TextButton({ confirmDiscard = false; book.abandonFailedEdit() }) {
                    Text("放弃修改", color = MaterialTheme.colorScheme.error)
                }
            })
    }
    BackHandler(book.page == Page.SETTINGS) { book.page = Page.LIBRARY }
    Box(Modifier.fillMaxSize()) {
        when (book.page) {
            Page.LIBRARY -> LibraryScreen(book, state) { importer.launch(arrayOf("text/*", "application/octet-stream", "application/markdown")) }
            Page.EDITOR -> EditorScreen(book.path, book.body, book::edit, book.status, book.fontSize, book.font,
                book.vault.root, book.approvals,
                book.preview && book.body.text.isNotEmpty(), ::leaveEditor, { book.flush() }, {
                    if (book.body.text.toByteArray().size > 256000) book.message = "正文较大，请使用导出文件"
                    else runCatching {
                        val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, book.body.text)
                        context.startActivity(Intent.createChooser(send, "分享笔记"))
                    }.onFailure { book.message = "无法分享，请导出文件" }
                }, { exporter.launch(book.path.substringAfterLast('/')) })
            Page.SETTINGS -> Settings(book) { archive.launch("Plumo-${LocalDate.now()}.zip") }
            Page.SYNC -> SyncScreen(book.vault.root.path) { book.page = Page.LIBRARY; book.reload() }
        }
        if (book.busy) LinearProgressIndicator(Modifier.statusBarsPadding().fillMaxWidth().height(2.dp))
        SnackbarHost(snack, Modifier.align(Alignment.BottomCenter).navigationBarsPadding().imePadding()
            .padding(bottom = if (book.page == Page.LIBRARY || book.page == Page.EDITOR) 56.dp else 0.dp))
    }
}

@Composable private fun SettingRow(icon: ImageVector, title: String, modifier: Modifier = Modifier,
    detail: String? = null, controls: @Composable RowScope.() -> Unit) {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    Row(modifier.fillMaxWidth().heightIn(min = 52.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(icon, null, Modifier.size(18.dp), tint = muted)
        Column(Modifier.weight(1f).padding(horizontal = 12.dp, vertical = 10.dp)) {
            Text(title, style = MaterialTheme.typography.bodyMedium)
            if (detail != null) Text(detail, color = muted, style = MaterialTheme.typography.bodySmall)
        }
        controls()
    }
}

@Composable private fun Settings(book: Notebook, archive: () -> Unit) {
    val c = MaterialTheme.colorScheme
    val type = MaterialTheme.typography
    val themeFile = rememberLauncherForActivityResult(OpenDocument()) { it?.let { uri -> book.install(ImportKind.THEME, uri) } }
    val fontFile = rememberLauncherForActivityResult(OpenDocument()) { it?.let { uri -> book.install(ImportKind.FONT, uri) } }
    val pluginFile = rememberLauncherForActivityResult(OpenDocument()) { it?.let { uri -> book.install(ImportKind.PLUGIN, uri) } }
    var pending by remember { mutableStateOf<NotePlugin?>(null) }
    pending?.let { plugin ->
        AlertDialog({ pending = null }, title = { Text("在本机启用插件？") }, text = {
            Text("${plugin.name} · ${plugin.version}\n${plugin.id}\n\n权限：${plugin.permissions}\n可读取当前笔记的标题、路径与统计信息。仅信任你了解的来源。\n\n入口 SHA-256：${plugin.hash.take(16)}…")
        }, confirmButton = { TextButton({ pending = null; book.authorize(plugin, true) }) { Text("信任并启用") } },
            dismissButton = { TextButton({ pending = null }) { Text("取消") } })
    }
    Column(Modifier.fillMaxSize().safeDrawingPadding(), horizontalAlignment = Alignment.CenterHorizontally) {
        PageHeader("设置") { book.page = Page.LIBRARY }
        Column(Modifier.widthIn(max = 620.dp).fillMaxWidth().verticalScroll(rememberScrollState()).padding(20.dp)) {
            SettingRow(Lucide.Palette, "主题") {
                TextButton({ themeFile.launch(arrayOf("*/*")) }, enabled = !book.busy) { Text("导入 JSON") }
            }
            Column(Modifier.selectableGroup()) {
                val options = listOf<Pair<String, PaperTheme?>>("system" to null) + book.themes.map { it.id to it }
                options.forEach { (id, paper) ->
                    val selected = book.theme == id
                    Row(Modifier.fillMaxWidth().selectable(selected, !book.busy, Role.RadioButton) {
                        book.theme = id; book.preferences()
                    }.heightIn(min = 44.dp), verticalAlignment = Alignment.CenterVertically) {
                        if (paper == null) Icon(Lucide.Monitor, null, Modifier.size(20.dp), c.onSurfaceVariant)
                        else Box(Modifier.size(20.dp).background(paper.paper, MaterialTheme.shapes.small)
                            .border(1.dp, c.outlineVariant, MaterialTheme.shapes.small), contentAlignment = Alignment.Center) {
                            Box(Modifier.size(10.dp).background(paper.accent, MaterialTheme.shapes.small))
                        }
                        Text(paper?.name ?: "跟随系统", Modifier.weight(1f).padding(horizontal = 12.dp), style = type.bodyMedium)
                        if (selected) Icon(Lucide.Check, null, Modifier.size(18.dp), c.primary)
                    }
                }
            }
            Spacer(Modifier.height(24.dp))
            Text("编辑与阅读", style = type.titleMedium)
            Text("Plumo  笔记预览", Modifier.padding(top = 12.dp).fillMaxWidth().background(c.surfaceContainerLow, MaterialTheme.shapes.medium)
                .border(1.dp, c.outlineVariant, MaterialTheme.shapes.medium).padding(16.dp), fontSize = book.fontSize.sp,
                lineHeight = (book.fontSize * 1.65f).sp, fontFamily = book.font.family)
            SettingRow(Lucide.Type, "正文字号") {
                Ghost(Lucide.Minus, "减小字号", book.fontSize > 13) { book.fontSize--; book.preferences() }
                Text(book.fontSize.toString(), style = type.titleSmall)
                Ghost(Lucide.Plus, "增大字号", book.fontSize < 25) { book.fontSize++; book.preferences() }
            }
            HorizontalDivider(thickness = .5.dp)
            SettingRow(Lucide.Type, "正文字体", detail = book.fonts[book.font.id]) {
                TextButton({ fontFile.launch(arrayOf("*/*")) }, enabled = !book.busy) { Text("导入字体") }
                ActionMenu(Lucide.ChevronDown, "选择字体", !book.busy) { close ->
                    book.fonts.forEach { (id, name) ->
                        MenuLine(name, if (id == book.font.id) Lucide.Check else Lucide.Type) { close(); book.selectFont(id) }
                    }
                }
            }
            HorizontalDivider(thickness = .5.dp)
            SettingRow(Lucide.BookOpen, "默认以阅读模式打开", Modifier.toggleable(book.preview, role = Role.Checkbox) {
                book.preview = it; book.preferences()
            }) { Checkbox(book.preview, null, Modifier.padding(horizontal = 12.dp)) }
            Spacer(Modifier.height(24.dp))
            SettingRow(Lucide.Puzzle, "插件", detail = "${book.approvals.size} 个已启用") {
                TextButton({ pluginFile.launch(arrayOf("*/*")) }, enabled = !book.busy) { Text("导入 ZIP") }
            }
            book.plugins.forEach { plugin ->
                val active = plugin.id in book.approvals
                SettingRow(Lucide.Puzzle, plugin.name.substringBefore(" / "), detail = "${plugin.version} · ${plugin.permissions}") {
                    TextButton({ if (active) book.authorize(plugin, false) else pending = plugin }, enabled = !book.busy) {
                        Text(if (active) "停用" else "启用")
                    }
                }
            }
            samples.forEach { (id, label) ->
                if (book.plugins.none { it.id == id }) SettingRow(Lucide.Puzzle, label, detail = "Plumo 内置") {
                    TextButton({ book.install(ImportKind.PLUGIN, sample = id) }, enabled = !book.busy) { Text("安装") }
                }
            }
            Spacer(Modifier.height(24.dp))
            Text("笔记与数据", style = type.titleMedium)
            SettingRow(Lucide.Cloud, "加密同步", Modifier.clickable(!book.busy) { book.page = Page.SYNC }, "WebDAV · S3 · GitHub") {
                Icon(Lucide.ChevronRight, null, Modifier.size(17.dp), c.onSurfaceVariant)
            }
            HorizontalDivider(thickness = .5.dp)
            SettingRow(Lucide.FileArchive, "导出全部 Markdown", Modifier.clickable(!book.busy && book.data.notes.isNotEmpty(), onClick = archive),
                "${book.data.notes.size} 篇 · 明文 ZIP，不含附件和回收站") {
                Icon(Lucide.FileDown, null, Modifier.size(17.dp), c.onSurfaceVariant)
            }
            Text("笔记保存在应用私有目录。卸载或清除数据前，请先导出或同步。", Modifier.padding(vertical = 16.dp),
                style = type.bodySmall, color = c.onSurfaceVariant)
        }
    }
}
