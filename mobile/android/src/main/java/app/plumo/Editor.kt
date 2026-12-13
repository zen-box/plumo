package app.plumo

import android.graphics.Typeface
import android.widget.TextView
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.BasicTextField
import com.composables.icons.lucide.*
import io.noties.markwon.AbstractMarkwonPlugin
import io.noties.markwon.core.MarkwonTheme
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.TextRange
import org.json.JSONArray
import java.io.File
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import io.noties.markwon.Markwon
import io.noties.markwon.ext.strikethrough.StrikethroughPlugin
import io.noties.markwon.ext.tables.TablePlugin
import io.noties.markwon.ext.tasklist.TaskListPlugin
import kotlinx.coroutines.*
import org.json.JSONObject

internal fun insertFormat(value: TextFieldValue, before: String, after: String, line: Boolean = false): TextFieldValue {
    val limit = value.selection.max
    val end = if (line && !value.selection.collapsed && value.text[limit - 1] == '\n') limit - 1 else limit
    val start = if (line) value.text.lastIndexOf('\n', value.selection.min - 1) + 1 else value.selection.min
    val selected = value.text.substring(start, end)
    val replacement = before + (if (line) selected.replace("\n", "\n$before") else selected) + after
    val newEnd = start + replacement.length - after.length
    return TextFieldValue(value.text.replaceRange(start, end, replacement), TextRange(if (line) newEnd else start + before.length, newEnd))
}

// Rust counts LF delimiters; Compose selection offsets count UTF-16 code units.
internal fun headingOffset(text: String, line: Int): Int {
    var offset = 0
    repeat(line.coerceAtLeast(0)) {
        val newline = text.indexOf('\n', offset)
        if (newline < 0) return text.length
        offset = newline + 1
    }
    return offset
}

internal fun nextMatch(text: String, query: String, offset: Int): TextRange? {
    if (query.isEmpty()) return null
    val index = text.indexOf(query, offset, true).let { if (it < 0) text.indexOf(query, 0, true) else it }
    return if (index < 0) null else TextRange(index, index + query.length)
}

private class History {
    val undo = mutableStateListOf<TextFieldValue>()
    val redo = mutableStateListOf<TextFieldValue>()
    private var last = 0L
    fun record(old: TextFieldValue, next: TextFieldValue) {
        if (old.text == next.text) return
        val now = System.nanoTime()
        if (undo.isEmpty() || redo.isNotEmpty() || now - last > 500_000_000 || kotlin.math.abs(next.text.length - old.text.length) != 1) {
            undo.add(old.copy(composition = null))
            while (undo.size > 1 && (undo.size > 70 || undo.sumOf { it.text.length } > 2_000_000)) undo.removeAt(0)
        }
        redo.clear()
        last = now
    }
}

@Composable private fun Reader(source: String, size: Int, face: Typeface, modifier: Modifier) {
    val context = LocalContext.current
    val colors = MaterialTheme.colorScheme
    val markwon = remember(context, colors) { Markwon.builder(context).usePlugin(TablePlugin.create(context))
        .usePlugin(StrikethroughPlugin.create()).usePlugin(TaskListPlugin.create(context))
        .usePlugin(object : AbstractMarkwonPlugin() {
            override fun configureTheme(builder: MarkwonTheme.Builder) {
                builder.linkColor(colors.primary.toArgb()).blockQuoteColor(colors.outline.toArgb())
                    .codeBackgroundColor(colors.surfaceVariant.toArgb()).codeBlockBackgroundColor(colors.surfaceVariant.toArgb())
                    .headingTextSizeMultipliers(floatArrayOf(1.65f, 1.4f, 1.22f, 1.12f, 1f, 1f))
                    .headingBreakHeight(0)
            }
        }).build() }
    var content by remember(source) { mutableStateOf<android.text.Spanned?>(null) }
    var failed by remember(source) { mutableStateOf(false) }
    LaunchedEffect(source, markwon) {
        try { content = withContext(Dispatchers.Default) { markwon.toMarkdown(source) } }
        catch (e: CancellationException) { throw e }
        catch (_: Exception) { failed = true }
    }
    val rendered = content
    Column(modifier.verticalScroll(rememberScrollState()).padding(horizontal = 22.dp, vertical = 20.dp)) {
        when {
            failed -> Text("预览失败，请切回源码查看。", color = colors.error)
            source.isBlank() -> Text("空白笔记", color = colors.onSurfaceVariant)
            rendered == null -> LinearProgressIndicator(Modifier.fillMaxWidth())
            else -> AndroidView(factory = { ctx -> TextView(ctx).apply {
                setTextIsSelectable(true)
                setLineSpacing(0f, 1.42f)
            } }, modifier = Modifier.fillMaxWidth(), update = { view ->
                view.typeface = face
                view.textSize = size.toFloat()
                view.setTextColor(colors.onSurface.toArgb())
                view.setLinkTextColor(colors.primary.toArgb())
                if (view.tag !== rendered) {
                    markwon.setParsedMarkdown(view, rendered)
                    view.tag = rendered
                }
            })
        }
    }
}

@Composable private fun ToolDivider() {
    VerticalDivider(Modifier.height(19.dp).padding(horizontal = 4.dp), thickness = 1.dp)
}

@Composable internal fun EditorScreen(
    path: String, value: TextFieldValue, onChange: (TextFieldValue) -> Unit, status: String,
    fontSize: Int, font: BodyFont, root: File, approvals: Map<String, String>,
    startPreview: Boolean, onBack: () -> Unit, onSave: () -> Unit,
    onShare: () -> Unit, onExport: () -> Unit
) {
    var reading by rememberSaveable(path) { mutableStateOf(startPreview) }
    var find by rememberSaveable(path) { mutableStateOf(false) }
    var query by rememberSaveable(path) { mutableStateOf("") }
    var replace by rememberSaveable(path) { mutableStateOf("") }
    var replacing by rememberSaveable(path) { mutableStateOf(false) }
    var outline by remember { mutableStateOf(false) }
    val focus = remember { FocusRequester() }
    val history = remember(path) { History() }
    val colors = MaterialTheme.colorScheme
    val text = value.text
    var stats by remember(path) { mutableStateOf<JSONObject?>(null) }
    var statsFailure by remember(path) { mutableStateOf(false) }
    var output by remember(path, approvals) { mutableStateOf(JSONArray()) }
    var pluginFailure by remember(path, approvals) { mutableStateOf(false) }
    val dirty by rememberUpdatedState(status != "已保存")
    LaunchedEffect(text, outline, approvals) {
        if (!outline) delay(420)
        try {
            val result = withContext(Dispatchers.Default) { Core.call("plumo_note_outline_and_stats", text) as JSONObject }
            stats = result
            if (approvals.isNotEmpty()) {
                val evaluation = withContext(Dispatchers.IO) {
                    runCatching { evaluatePlugins(root, approvals, path, text, result, dirty) }
                }
                output = evaluation.getOrNull() ?: JSONArray()
                pluginFailure = output.length() != approvals.size
            }
            statsFailure = false
        } catch (e: CancellationException) { throw e }
        catch (_: Exception) { stats = null; statsFailure = true }
        catch (_: LinkageError) { stats = null; statsFailure = true }
    }
    fun edit(next: TextFieldValue) { history.record(value, next); onChange(next) }
    fun format(left: String, right: String = "", line: Boolean = false) {
        edit(insertFormat(value, left, right, line)); focus.requestFocus()
    }
    fun jump(range: TextRange) {
        reading = false
        onChange(value.copy(selection = range, composition = null))
    }
    var requestFocus by remember { mutableStateOf(!reading && text.isEmpty()) }
    LaunchedEffect(requestFocus, reading) {
        if (requestFocus && !reading) { focus.requestFocus(); requestFocus = false }
    }
    BackHandler(find) { find = false }
    Column(Modifier.fillMaxSize().safeDrawingPadding().imePadding(), horizontalAlignment = Alignment.CenterHorizontally) {
        Row(Modifier.fillMaxWidth().padding(horizontal = 4.dp, vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Ghost(Lucide.ChevronLeft, "返回", click = onBack)
            Column(Modifier.weight(1f)) {
                Text(path.substringAfterLast('/').removeSuffix(".md"), style = MaterialTheme.typography.titleSmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(status + if (statsFailure) " · 统计失败" else stats?.let { " · ${it.optInt("words")} 字" }.orEmpty(),
                    style = MaterialTheme.typography.labelSmall, color = if (status.contains("失败")) colors.error else colors.onSurfaceVariant)
            }
            Ghost(Lucide.ListTree, "目录", active = outline) { outline = true }
            Ghost(if (reading) Lucide.PenLine else Lucide.BookOpen, if (reading) "编辑" else "阅读", active = reading) {
                reading = !reading; find = false; requestFocus = !reading
            }
            ActionMenu(Lucide.Ellipsis, "更多") { close ->
                MenuLine("查找与替换", Lucide.Search) { close(); find = true; reading = false }
                MenuLine("立即保存", Lucide.Save) { close(); onSave() }
                HorizontalDivider(thickness = .5.dp)
                MenuLine("导出 Markdown", Lucide.FileDown) { close(); onExport() }
                MenuLine("分享正文", Lucide.Share2) { close(); onShare() }
            }
        }
        HorizontalDivider(thickness = .5.dp)
        if (find) {
            val match = remember(text, query, value.selection.max) { nextMatch(text, query, value.selection.max) }
            val searchFocus = remember { FocusRequester() }
            LaunchedEffect(Unit) { searchFocus.requestFocus() }
            Row(Modifier.widthIn(max = 800.dp).padding(start = 12.dp, end = 4.dp, top = 5.dp), verticalAlignment = Alignment.CenterVertically) {
                Field(query, { query = it }, "查找", Modifier.weight(1f).focusRequester(searchFocus), search = true)
                Ghost(Lucide.ArrowDown, "下一处", match != null) { jump(match!!); requestFocus = true }
                Ghost(Lucide.Replace, "替换", active = replacing) { replacing = !replacing }
                Ghost(Lucide.X, "关闭查找") { find = false }
            }
            if (query.isNotEmpty() && match == null) Text("无匹配", style = MaterialTheme.typography.bodySmall, color = colors.error)
            if (replacing) Row(Modifier.widthIn(max = 800.dp).padding(horizontal = 12.dp, vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                Field(replace, { replace = it }, "替换为", Modifier.weight(1f))
                TextButton({
                    val sel = value.selection
                    val range = if (text.substring(sel.min, sel.max).equals(query, true)) sel else match!!
                    edit(TextFieldValue(text.replaceRange(range.min, range.max, replace), TextRange(range.min + replace.length)))
                    requestFocus = true
                }, enabled = match != null) { Text("替换") }
                TextButton({ edit(TextFieldValue(text.replace(query, replace, true))) }, enabled = match != null) { Text("全部替换") }
            }
        }
        val document = Modifier.weight(1f).widthIn(max = 800.dp).fillMaxWidth()
        if (reading) Reader(text, fontSize, font.face, document)
        else {
            BasicTextField(value, ::edit, modifier = document.padding(horizontal = 22.dp, vertical = 16.dp).focusRequester(focus),
                textStyle = MaterialTheme.typography.bodyLarge.copy(color = colors.onSurface,
                    fontSize = fontSize.sp, lineHeight = (fontSize * 1.65f).sp,
                    fontFamily = font.family),
                cursorBrush = SolidColor(colors.primary), decorationBox = { field ->
                    Box { if (text.isEmpty()) Text("开始书写…", color = colors.onSurfaceVariant, fontSize = fontSize.sp); field() }
                })
            if (!find) {
                HorizontalDivider(thickness = .5.dp)
                Row(Modifier.fillMaxWidth().background(colors.surfaceContainerLow).horizontalScroll(rememberScrollState()).padding(horizontal = 5.dp),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.Center) {
                Ghost(Lucide.Undo2, "撤销", history.undo.isNotEmpty()) {
                    history.redo.add(value.copy(composition = null)); onChange(history.undo.removeAt(history.undo.lastIndex))
                }
                Ghost(Lucide.Redo2, "重做", history.redo.isNotEmpty()) {
                    history.undo.add(value.copy(composition = null)); onChange(history.redo.removeAt(history.redo.lastIndex))
                }
                ToolDivider()
                Ghost(Lucide.Heading2, "标题") { format("## ", line = true) }
                Ghost(Lucide.Bold, "粗体") { format("**", "**") }
                Ghost(Lucide.Italic, "斜体") { format("*", "*") }
                Ghost(Lucide.Strikethrough, "删除线") { format("~~", "~~") }
                ToolDivider()
                Ghost(Lucide.SquareCheck, "任务") { format("- [ ] ", line = true) }
                Ghost(Lucide.List, "列表") { format("- ", line = true) }
                Ghost(Lucide.Quote, "引用") { format("> ", line = true) }
                ToolDivider()
                Ghost(Lucide.Link, "链接") { format("[", "](https://)") }
                Ghost(Lucide.Code, "行内代码") { format("`", "`") }
                Ghost(Lucide.CodeXml, "代码块") { format("\n```\n", "\n```\n") }
                Ghost(Lucide.Table, "表格") { format("\n| 标题 | 标题 |\n| --- | --- |\n| ", " |  |\n") }
                }
            }
        }
        if (!find && approvals.isNotEmpty()) PluginStrip(output, pluginFailure)
    }
    if (outline) AlertDialog({ outline = false }, title = { Text("目录") }, text = {
        val headings = stats?.optJSONArray("headings")
        if (headings == null || headings.length() == 0) Text(if (statsFailure) "无法读取目录" else "暂无标题")
        else LazyColumn(Modifier.heightIn(max = 410.dp)) {
            items(headings.length()) { index ->
                val h = headings.getJSONObject(index)
                val level = h.optInt("level", 1).coerceIn(1, 6)
                Row(Modifier.fillMaxWidth().clickable {
                    val pos = headingOffset(text, h.getInt("line"))
                    jump(TextRange(pos)); requestFocus = true; outline = false; find = false
                }.heightIn(min = 46.dp).padding(start = ((level - 1) * 10).dp), verticalAlignment = Alignment.CenterVertically) {
                    Text("H$level", color = colors.onSurfaceVariant, style = MaterialTheme.typography.labelSmall)
                    Text(h.getString("text"), Modifier.padding(start = 10.dp), color = colors.onSurface,
                        style = if (level < 3) MaterialTheme.typography.titleSmall else MaterialTheme.typography.bodyMedium,
                        maxLines = 2, overflow = TextOverflow.Ellipsis)
                }
            }
        }
    }, confirmButton = { TextButton({ outline = false }) { Text("关闭") } })
}

@Composable private fun PluginStrip(output: JSONArray, failed: Boolean) {
    if (!failed && output.length() == 0) return
    var expanded by remember { mutableStateOf(false) }
    val colors = MaterialTheme.colorScheme
    HorizontalDivider(thickness = .5.dp)
    Row(Modifier.fillMaxWidth().heightIn(min = 40.dp, max = 52.dp).clickable { expanded = true }
        .padding(horizontal = 14.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(Lucide.Puzzle, "插件面板", Modifier.size(16.dp), colors.onSurfaceVariant)
        Row(Modifier.weight(1f).horizontalScroll(rememberScrollState()).padding(horizontal = 10.dp),
            horizontalArrangement = Arrangement.spacedBy(14.dp), verticalAlignment = Alignment.CenterVertically) {
            if (failed) Text("部分插件未加载", color = colors.error, style = MaterialTheme.typography.labelSmall)
            repeat(output.length()) { i ->
                val plugin = output.getJSONObject(i)
                val status = plugin.optJSONObject("statusBar")
                if (status != null) PluginNode(status) else Text(plugin.getString("pluginName"), style = MaterialTheme.typography.labelSmall)
            }
        }
        Icon(Lucide.ChevronRight, null, Modifier.size(16.dp), colors.onSurfaceVariant)
    }
    if (expanded) AlertDialog({ expanded = false }, title = { Text("插件面板") }, text = {
        Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            if (failed) Text("部分插件已变更或无法解析，请重新扫描并检查授权。", color = colors.error)
            repeat(output.length()) { i ->
                val plugin = output.getJSONObject(i)
                Text(plugin.getString("pluginName"), style = MaterialTheme.typography.titleSmall)
                plugin.optJSONObject("statusBar")?.let { PluginNode(it) }
                plugin.optJSONObject("panel")?.let { PluginNode(it) }
            }
        }
    }, confirmButton = { TextButton({ expanded = false }) { Text("关闭") } })
}

@Composable private fun PluginNode(node: JSONObject, depth: Int = 0) {
    if (depth > 8) return
    val colors = MaterialTheme.colorScheme
    val small = MaterialTheme.typography.labelSmall
    val type = node.optString("type")
    val gap = node.optInt("gap", 6).coerceIn(0, 24).dp
    when (type) {
        "row", "column", "list" -> {
            val children = node.optJSONArray(if (type == "list") "items" else "children") ?: return
            val body: @Composable () -> Unit = {
                repeat(children.length().coerceAtMost(40)) { PluginNode(children.getJSONObject(it), depth + 1) }
            }
            if (type == "row") Row(Modifier.widthIn(max = 1200.dp),
                horizontalArrangement = Arrangement.spacedBy(gap), verticalAlignment = Alignment.CenterVertically) { body() }
            else Column(verticalArrangement = Arrangement.spacedBy(gap)) { body() }
        }
        "badge" -> Text(node.optString("text"), Modifier.background(colors.primaryContainer, MaterialTheme.shapes.small)
            .padding(horizontal = 6.dp, vertical = 3.dp), style = small, color = when (node.optString("tone")) {
                "danger", "error" -> colors.error
                "info", "success" -> colors.primary
                else -> colors.onSurface
            })
        "progress" -> Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            val fraction = node.optDouble("value", 0.0).toFloat().coerceIn(0f, 1f)
            LinearProgressIndicator(progress = { fraction }, modifier = Modifier.width(68.dp))
            if (!node.isNull("label")) Text(node.optString("label"), style = small)
        }
        "text" -> Text(node.optString("text"), style = small,
            color = if (node.optString("style") == "muted") colors.onSurfaceVariant else colors.onSurface)
        "divider" -> HorizontalDivider(Modifier.width(140.dp))
        "markdown" -> Text(node.optString("content"), style = small)
        "button" -> Text(node.optString("label") + "（暂不支持操作）", style = small, color = colors.onSurfaceVariant)
    }
}
