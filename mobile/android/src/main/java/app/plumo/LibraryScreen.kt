package app.plumo

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.composables.icons.lucide.*
import kotlinx.coroutines.launch
import java.time.*
import java.time.format.DateTimeFormatter

private enum class Command(val label: String, val icon: ImageVector) {
    RENAME("重命名文件", Lucide.Pencil), MOVE("移动到", Lucide.FolderInput), DISCARD("移入回收站", Lucide.Trash2),
    DELETE("永久删除", Lucide.Trash2), RESTORE("恢复笔记", Lucide.RotateCcw), CREATE_DIR("新建文件夹", Lucide.FolderPlus),
    REMOVE_DIR("删除空文件夹", Lucide.Trash2);
    val destructive get() = this == DELETE || this == DISCARD || this == REMOVE_DIR
}
private val sortNames = listOf("最近修改", "最早修改", "按标题")
private fun timestamp(millis: Long): String {
    val date = Instant.ofEpochMilli(millis).atZone(ZoneId.systemDefault())
    val now = LocalDate.now()
    val pattern = when {
        date.toLocalDate() == now -> "HH:mm"
        date.year == now.year -> "M 月 d 日"
        else -> "yyyy/M/d"
    }
    return date.format(DateTimeFormatter.ofPattern(pattern))
}

private val Section.title get() = if (this == Section.ALL || this == Section.PINNED) "${label}笔记" else label
private val Section.icon get() = when (this) {
    Section.ALL -> Lucide.Files
    Section.PINNED -> Lucide.Pin
    Section.FOLDERS -> Lucide.Folder
    Section.TRASH -> Lucide.Trash2
}

@Composable private fun Sidebar(book: Notebook, modifier: Modifier, close: () -> Unit) {
    val c = MaterialTheme.colorScheme
    Column(modifier.fillMaxHeight().background(c.surfaceContainerLow).verticalScroll(rememberScrollState()).padding(12.dp)) {
        Row(Modifier.height(52.dp).padding(horizontal = 10.dp), verticalAlignment = Alignment.CenterVertically) {
            Image(painterResource(R.drawable.plumo), null, Modifier.size(26.dp))
            Text("Plumo", Modifier.padding(start = 10.dp), style = MaterialTheme.typography.titleMedium)
        }
        Spacer(Modifier.height(14.dp))
        Section.entries.forEach { section ->
            val selected = book.section == section
            val tone = if (selected) c.primary else c.onSurface
            Row(Modifier.fillMaxWidth().clip(MaterialTheme.shapes.small)
                .background(if (selected) c.primaryContainer else c.surfaceContainerLow)
                .selectable(selected) { book.select(section); close() }.heightIn(min = 46.dp).padding(horizontal = 12.dp),
                verticalAlignment = Alignment.CenterVertically) {
                Icon(section.icon, null, Modifier.size(18.dp), if (selected) tone else c.onSurfaceVariant)
                Text(section.title, Modifier.weight(1f).padding(horizontal = 12.dp), color = tone, style = MaterialTheme.typography.titleSmall)
                val count = when (section) {
                    Section.ALL -> book.data.notes.size
                    Section.PINNED -> remember(book.pins, book.data) { book.data.notes.count { it.rel in book.pins } }
                    Section.FOLDERS -> book.data.folders.size
                    Section.TRASH -> book.data.trash.size
                }
                Text(count.toString(), style = MaterialTheme.typography.labelSmall, color = if (selected) tone else c.onSurfaceVariant)
            }
        }
        HorizontalDivider(Modifier.padding(vertical = 14.dp), thickness = .5.dp)
        listOf(Triple(Lucide.Cloud, "加密同步", Page.SYNC), Triple(Lucide.Settings, "设置", Page.SETTINGS)).forEach { (icon, title, page) ->
            Row(Modifier.fillMaxWidth().clip(MaterialTheme.shapes.small).clickable(!book.busy) { close(); book.page = page }
                .heightIn(min = 46.dp).padding(horizontal = 12.dp), verticalAlignment = Alignment.CenterVertically) {
                Icon(icon, null, Modifier.size(18.dp), c.onSurfaceVariant)
                Text(title, Modifier.padding(start = 12.dp), style = MaterialTheme.typography.titleSmall)
            }
        }
    }
}

@Composable private fun Navigation(book: Notebook, content: @Composable (Boolean, () -> Unit) -> Unit) {
    val focus = LocalFocusManager.current
    BoxWithConstraints(Modifier.fillMaxSize().safeDrawingPadding()) {
        if (maxWidth >= 720.dp) {
            Row {
                Sidebar(book, Modifier.width(232.dp)) { focus.clearFocus() }
                VerticalDivider(thickness = .5.dp)
                Box(Modifier.weight(1f).fillMaxHeight(), contentAlignment = Alignment.TopCenter) { content(true) {} }
            }
        } else {
            val drawer = rememberDrawerState(DrawerValue.Closed)
            val scope = rememberCoroutineScope()
            val width = minOf(296.dp, maxWidth * .84f)
            fun close() { scope.launch { drawer.close() } }
            BackHandler(drawer.isOpen) { close() }
            ModalNavigationDrawer(drawerState = drawer, drawerContent = {
                ModalDrawerSheet(modifier = Modifier.width(width), drawerShape = androidx.compose.ui.graphics.RectangleShape,
                    windowInsets = WindowInsets(0)) { Sidebar(book, Modifier.fillMaxWidth(), ::close) }
            }) { content(false) { focus.clearFocus(); scope.launch { drawer.open() } } }
        }
    }
}

@Composable private fun Highlight(text: String, query: String, title: Boolean) {
    val c = MaterialTheme.colorScheme
    val rich = remember(text, query, c.primary) {
        buildAnnotatedString {
            append(text)
            if (query.isNotBlank()) {
                var start = text.indexOf(query, ignoreCase = true)
                while (start >= 0) {
                    addStyle(SpanStyle(color = c.primary, background = c.primaryContainer), start, start + query.length)
                    start = text.indexOf(query, start + query.length, true)
                }
            }
        }
    }
    Text(rich, maxLines = if (title) 1 else 2, overflow = TextOverflow.Ellipsis,
        style = if (title) MaterialTheme.typography.titleMedium else MaterialTheme.typography.bodyMedium,
        color = if (title) c.onSurface else c.onSurfaceVariant)
}

@Composable private fun FirstNote(create: () -> Unit, importer: () -> Unit) {
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(24.dp),
        verticalArrangement = Arrangement.Center, horizontalAlignment = Alignment.CenterHorizontally) {
        Image(painterResource(R.drawable.plumo), null, Modifier.size(60.dp))
        Text("Plumo", Modifier.padding(top = 12.dp, bottom = 24.dp), style = MaterialTheme.typography.titleLarge)
        val button = Modifier.widthIn(max = 200.dp).fillMaxWidth()
        CommandButton("新建笔记", Lucide.SquarePen, modifier = button, action = create)
        Spacer(Modifier.height(10.dp))
        CommandButton("导入 Markdown", Lucide.FileUp, secondary = true, modifier = button, action = importer)
    }
}

@Composable private fun EmptyLibrary(tab: Section, query: String, clear: () -> Unit, importer: () -> Unit) {
    val c = MaterialTheme.colorScheme
    Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 30.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        Icon(if (query.isNotEmpty()) Lucide.Search else tab.icon,
            null, Modifier.size(34.dp), c.onSurfaceVariant)
        Spacer(Modifier.height(16.dp))
        Text(when {
            query.isNotEmpty() -> "未找到匹配的笔记"
            tab == Section.TRASH -> "回收站为空"
            tab == Section.PINNED -> "暂无置顶笔记"
            tab == Section.FOLDERS -> "文件夹为空"
            else -> "还没有笔记"
        }, style = MaterialTheme.typography.titleMedium)
        if (query.isNotEmpty()) TextButton(clear) { Text("清空搜索") }
        else if (tab == Section.FOLDERS) TextButton(importer) {
            Icon(Lucide.FileUp, null, Modifier.size(16.dp)); Spacer(Modifier.width(6.dp)); Text("导入 Markdown")
        }
    }
}

@Composable internal fun LibraryScreen(book: Notebook, state: LazyListState, importer: () -> Unit) {
    val c = MaterialTheme.colorScheme
    val type = MaterialTheme.typography
    val tab = book.section
    val trash = tab == Section.TRASH
    val parent = book.currentFolder
    val query = book.query.trim()
    val emptyVault = tab == Section.ALL && book.data.notes.isEmpty() && book.query.isEmpty()
    val keyboard = WindowInsets.ime.getBottom(androidx.compose.ui.platform.LocalDensity.current) > 0
    var command by remember { mutableStateOf<Command?>(null) }
    var selected by remember { mutableStateOf<Note?>(null) }
    fun up() { book.folder = parent.substringBeforeLast('/', ""); book.search("") }
    BackHandler(book.query.isNotEmpty() || tab != Section.ALL) {
        when {
            book.query.isNotEmpty() -> book.search("")
            parent.isNotEmpty() -> up()
            else -> book.select(Section.ALL)
        }
    }
    val notes = remember(book.data, tab, parent, query, book.hits, book.pins, book.sort) {
        val source = if (trash) book.data.trash else book.data.notes
        val order = when (book.sort) {
            1 -> compareBy<Note> { it.time }
            2 -> compareBy { it.title.lowercase() }
            else -> compareByDescending { it.time }
        }
        source.filter {
            (tab != Section.PINNED || it.rel in book.pins) && (tab != Section.FOLDERS || it.folder == parent) &&
                (query.isBlank() || it.rel.contains(query, true) || it.title.contains(query, true) || it.rel in book.hits)
        }.sortedWith(compareByDescending<Note> { it.rel in book.pins }.then(order))
    }
    val duplicates = remember(notes) { notes.groupingBy { it.title }.eachCount().filterValues { it > 1 }.keys }
    val dirs = if (tab != Section.FOLDERS) emptyList() else book.data.folders.filter {
        it.substringBeforeLast('/', "") == parent && it.substringAfterLast('/').contains(query, true)
    }
    Navigation(book) { wide, showDrawer ->
        Column(Modifier.widthIn(max = 840.dp).fillMaxSize()) {
            Row(Modifier.fillMaxWidth().padding(start = if (wide) 20.dp else 4.dp, end = 4.dp, top = 4.dp, bottom = 4.dp),
                verticalAlignment = Alignment.CenterVertically) {
                if (!wide) Ghost(Lucide.PanelLeft, "打开侧栏", click = showDrawer)
                if (parent.isNotBlank()) Ghost(Lucide.ChevronLeft, "上级目录", click = ::up)
                Text(parent.substringAfterLast('/').ifEmpty { tab.title }, Modifier.weight(1f), style = type.titleLarge,
                    maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (!emptyVault) ActionMenu(Lucide.ArrowDownWideNarrow, "排序") { close ->
                    sortNames.forEachIndexed { i, label ->
                        MenuLine(label, if (book.sort == i) Lucide.Check else null) { close(); book.sort = i; book.preferences() }
                    }
                }
                ActionMenu(Lucide.Ellipsis, "笔记库选项", !book.busy) { close ->
                    if (!trash) MenuLine("导入笔记", Lucide.FileUp) { close(); importer() }
                    MenuLine("重新扫描", Lucide.RefreshCw) { close(); book.reload() }
                    if (!wide) {
                        HorizontalDivider(thickness = .5.dp)
                        MenuLine("加密同步", Lucide.Cloud) { close(); book.page = Page.SYNC }
                        MenuLine("设置", Lucide.Settings) { close(); book.page = Page.SETTINGS }
                    }
                }
            }
            if (emptyVault) {
                if (!book.busy) FirstNote({ book.open() }, importer)
                return@Column
            }
            Field(book.query, book::search, if (trash) "搜索文件名" else "搜索标题、路径和正文",
                Modifier.fillMaxWidth().padding(horizontal = 16.dp), search = true)
            Spacer(Modifier.height(10.dp))
            if (book.searching) LinearProgressIndicator(Modifier.fillMaxWidth().height(1.dp)) else HorizontalDivider(thickness = .5.dp)
            if (notes.isEmpty() && dirs.isEmpty()) {
                Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
                    if (!book.busy && !book.searching) EmptyLibrary(tab, query, { book.search("") }, importer)
                }
            } else LazyColumn(state = state, modifier = Modifier.weight(1f)) {
                items(dirs, key = { "dir:$it" }) { dir ->
                    Row(Modifier.fillMaxWidth().clickable { book.folder = dir; book.search("") }.padding(start = 20.dp, end = 5.dp),
                        verticalAlignment = Alignment.CenterVertically) {
                        Icon(Lucide.Folder, null, Modifier.size(18.dp), c.onSurfaceVariant)
                        Text(dir.substringAfterLast('/'), Modifier.weight(1f).padding(horizontal = 10.dp), style = type.titleSmall,
                            maxLines = 1, overflow = TextOverflow.Ellipsis)
                        ActionMenu(Lucide.Ellipsis, "文件夹选项", !book.busy) { close ->
                            MenuLine(Command.REMOVE_DIR.label, Lucide.Trash2, true) {
                                close(); selected = Note(dir, dir, "", 0); command = Command.REMOVE_DIR
                            }
                        }
                    }
                    HorizontalDivider(Modifier.padding(horizontal = 20.dp), thickness = .5.dp)
                }
                items(notes, key = { it.rel }) { note ->
                    val pinned = !trash && note.rel in book.pins
                    Row(Modifier.fillMaxWidth().clickable(!book.busy) {
                        if (trash) { selected = note; command = Command.RESTORE } else book.open(note)
                    }.padding(start = 20.dp, end = 5.dp)) {
                        Column(Modifier.weight(1f).padding(vertical = 13.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                if (pinned) Icon(Lucide.Pin, "已置顶", Modifier.padding(end = 6.dp).size(14.dp), c.primary)
                                Highlight(note.title.ifBlank { note.rel.substringAfterLast('/') }, query, true)
                            }
                            val snippet = book.hits[note.rel] ?: note.excerpt
                            if (snippet.isNotBlank()) Highlight(snippet, query, false)
                            val extra = when {
                                trash -> "已删除"
                                note.title in duplicates || (query.isNotBlank() && note.rel.contains(query, true)) -> note.rel
                                else -> ""
                            }
                            Text(timestamp(note.time) + if (extra.isEmpty()) "" else "   ·   $extra", style = type.labelSmall,
                                color = c.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        }
                        ActionMenu(Lucide.Ellipsis, "笔记选项", !book.busy) { close ->
                            if (!trash) MenuLine(if (pinned) "取消置顶" else "置顶", if (pinned) Lucide.PinOff else Lucide.Pin) {
                                close(); book.pin(note.rel)
                            }
                            val options = if (trash) listOf(Command.RESTORE, Command.DELETE) else listOf(Command.RENAME, Command.MOVE, Command.DISCARD)
                            options.forEach { op ->
                                if (op.destructive) HorizontalDivider(thickness = .5.dp)
                                MenuLine(op.label, op.icon, op.destructive) { close(); selected = note; command = op }
                            }
                        }
                    }
                    HorizontalDivider(Modifier.padding(horizontal = 20.dp), thickness = .5.dp)
                }
            }
            if (keyboard) return@Column
            HorizontalDivider(thickness = .5.dp)
            Row(Modifier.fillMaxWidth().background(c.surfaceContainerLow).padding(start = 18.dp, end = 16.dp).heightIn(min = 58.dp),
                verticalAlignment = Alignment.CenterVertically) {
                Text("${notes.size} 篇" + if (query.isEmpty()) "  ·  ${sortNames[book.sort]}" else "匹配", Modifier.weight(1f),
                    style = type.labelMedium, color = c.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (tab == Section.FOLDERS) Ghost(Lucide.FolderPlus, "新建文件夹", !book.busy) { command = Command.CREATE_DIR }
                if (!trash) CommandButton("新建笔记", Lucide.SquarePen, !book.busy) {
                    if (tab == Section.PINNED) book.select(Section.ALL)
                    book.search(""); book.open()
                }
            }
        }
    }
    command?.let { op ->
        val note = selected
        val input = op == Command.RENAME || op == Command.CREATE_DIR
        var name by remember(op) { mutableStateOf(if (op == Command.RENAME) note!!.rel.substringAfterLast('/') else "") }
        AlertDialog({ command = null }, title = { Text(op.label) }, text = {
            when {
                input -> Field(name, { name = it }, "名称", Modifier.fillMaxWidth())
                op == Command.MOVE -> Column(Modifier.heightIn(max = 350.dp).verticalScroll(rememberScrollState())) {
                    (listOf("") + book.data.folders).forEach { dir ->
                        val current = dir == note!!.folder
                        Row(Modifier.fillMaxWidth().clickable(!current && !book.busy) {
                            book.relocate(note, destination = dir); command = null
                        }.heightIn(min = 46.dp), verticalAlignment = Alignment.CenterVertically) {
                            Icon(Lucide.Folder, null, Modifier.size(17.dp))
                            Text(dir.ifEmpty { "根目录" }, Modifier.weight(1f).padding(horizontal = 10.dp))
                            if (current) Icon(Lucide.Check, "当前位置", Modifier.size(16.dp), c.primary)
                        }
                    }
                }
                else -> Text(when (op) {
                    Command.DELETE -> "${note!!.excerpt}\n永久删除后无法恢复。"
                    Command.RESTORE -> "恢复到 ${note!!.excerpt}？"
                    Command.DISCARD -> "${note!!.rel}\n同步后，其他设备也会收到删除操作。"
                    else -> note!!.rel
                })
            }
        }, dismissButton = { TextButton({ command = null }) { Text("取消") } }, confirmButton = {
            if (op != Command.MOVE) TextButton({
                when (op) {
                    Command.RENAME -> book.relocate(note!!, name)
                    Command.DISCARD -> book.discard(note!!)
                    Command.DELETE, Command.RESTORE -> book.change { recover(note!!.rel, op == Command.DELETE) }
                    Command.CREATE_DIR -> book.change { folder(parent, name) }
                    Command.REMOVE_DIR -> book.change { removeFolder(note!!.rel) }
                    else -> Unit
                }
                command = null
            }, enabled = !book.busy && (!input || name.isNotBlank()),
                colors = ButtonDefaults.textButtonColors(contentColor = if (op.destructive) c.error else c.primary)) {
                Text(if (op.destructive) op.label else "确定")
            }
        })
    }
}
