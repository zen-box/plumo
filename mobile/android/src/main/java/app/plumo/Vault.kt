package app.plumo

import com.sun.jna.Library
import com.sun.jna.NativeLibrary
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.InputStream
import java.nio.file.Files
import java.util.UUID

/** Only UTF-8 string arguments cross this boundary, including null optional keys. */
object Core {
    private val lib by lazy { NativeLibrary.getInstance("plumo_ffi", mapOf(Library.OPTION_STRING_ENCODING to "UTF-8")) }
    fun raw(name: String, vararg args: String?): JSONObject {
        require(args.none { it?.contains('\u0000') == true }) { "不支持含空字符的正文" }
        val ptr = lib.getFunction(name).invokePointer(arrayOf<Any?>(*args)) ?: error("内核未返回结果")
        return try { JSONObject(ptr.getString(0, "UTF-8")) }
        finally { lib.getFunction("plumo_free_string").invokeVoid(arrayOf(ptr)) }
    }
    fun call(name: String, vararg args: String?): Any {
        val result = raw(name, *args)
        check(result.getBoolean("ok")) { result.optString("error", "内核操作失败") }
        return result.get("data")
    }
}

data class Note(val rel: String, val title: String, val excerpt: String, val time: Long) {
    val folder get() = rel.substringBeforeLast('/', "")
}
data class LibraryData(val notes: List<Note> = emptyList(), val folders: List<String> = emptyList(), val trash: List<Note> = emptyList())

internal fun entryName(raw: String): String {
    val name = raw.trim()
    require(name.isNotBlank() && !name.startsWith('.') && !name.endsWith('.') &&
        name.none { it in "/\\:*?\"<>|" || it.isISOControl() } && name.toByteArray().size <= 240) { "名称无效或过长" }
    return name
}

internal fun markdownName(raw: String): String = entryName(raw).let {
    if (it.endsWith(".md", true) || it.endsWith(".markdown", true)) it else "$it.md"
}

internal fun importText(input: InputStream): String = input.use {
    val bytes = java.io.ByteArrayOutputStream()
    val buf = ByteArray(8192)
    while (true) {
        val count = it.read(buf)
        if (count < 0) break
        require(bytes.size() + count <= 8 * 1024 * 1024) { "单篇导入上限为 8 MB" }
        bytes.write(buf, 0, count)
    }
    val text = bytes.toByteArray().decodeToString(throwOnInvalidSequence = true).removePrefix("\uFEFF")
    require('\u0000' !in text) { "请选择 UTF-8 文本文件" }
    text
}

internal class Vault(private val base: File) {
    val root = File(base, "Notes")
    private val trash = File(base, "Deleted")
    private fun inside(parent: File, rel: String): File {
        val file = File(parent, rel)
        require(file.canonicalFile.toPath().startsWith(parent.canonicalFile.toPath()) &&
            rel.split('/').none { it == ".." || it == "." }) { "无效的文件路径" }
        return file
    }
    private fun path(rel: String) = inside(root, rel).absolutePath
    private fun relative(path: String) = File(path).relativeTo(root).invariantSeparatorsPath
    private fun moveFile(from: File, to: File) {
        check(from.isFile && !to.exists()) { "原文件不存在或目标已存在" }
        Files.createDirectories(to.parentFile!!.toPath())
        Files.move(from.toPath(), to.toPath())
    }
    fun load(): LibraryData {
        Files.createDirectories(root.toPath())
        val data = Core.call("plumo_vault_list", root.path, null) as JSONObject
        val list = data.getJSONArray("notes")
        val folders = data.getJSONArray("folders")
        return LibraryData(List(list.length()) { i ->
            val item = list.getJSONObject(i)
            Note(item.getString("rel"), item.getString("title"), item.getString("excerpt"), item.getLong("modifiedMs"))
        }, List(folders.length()) { folders.getString(it) }.sorted(), deleted())
    }
    fun find(query: String): Map<String, String> {
        val matches = Core.call("plumo_vault_search", root.path, query, null) as JSONArray
        return buildMap {
            for (i in 0 until matches.length()) {
                val row = matches.getJSONObject(i)
                val key = relative(row.getString("path"))
                if (!containsKey(key)) put(key, row.getString("snippet"))
            }
        }
    }
    fun read(rel: String) = Core.call("plumo_note_read", path(rel), null) as String
    fun save(rel: String, text: String) { Core.call("plumo_note_write", path(rel), text, null) }
    fun create(folder: String): String {
        path(folder)
        return relative(Core.call("plumo_note_create", root.path, folder.ifEmpty { null }) as String)
    }
    fun import(folder: String, name: String, text: String): String {
        val destination = File(inside(root, folder), markdownName(name))
        check(!destination.exists()) { "已存在 ${destination.name}，未覆盖原笔记" }
        val rel = relative(destination.path)
        save(rel, text)
        return rel
    }
    fun rename(rel: String, name: String) = relative(Core.call("plumo_note_rename", root.path, path(rel), markdownName(name)) as String)
    fun folder(parent: String, name: String) {
        check(File(inside(root, parent), entryName(name)).mkdir()) { "文件夹已存在或无法创建" }
    }
    fun removeFolder(rel: String) {
        val dir = inside(root, rel)
        check(rel.isNotBlank() && dir.isDirectory && dir.delete()) { "只能删除空文件夹" }
    }
    fun move(rel: String, folder: String): String {
        val to = File(inside(root, folder), File(rel).name)
        moveFile(inside(root, rel), to)
        return relative(to.path)
    }
    // The first component is a unique deletion event. Keep the original path beneath it.
    fun discard(rel: String) {
        moveFile(inside(root, rel), inside(trash, "${System.currentTimeMillis()}-${UUID.randomUUID()}/$rel"))
    }
    fun deleted(): List<Note> = trash.walkTopDown().filter { it.isFile }.map {
        val key = it.relativeTo(trash).invariantSeparatorsPath
        Note(key, it.nameWithoutExtension, key.substringAfter('/'), key.substringBefore('-').toLongOrNull() ?: 0L)
    }.sortedByDescending { it.time }.toList()
    fun recover(key: String, permanentlyDelete: Boolean) {
        val file = inside(trash, key)
        require(file.isFile && '/' in key)
        if (permanentlyDelete) Files.delete(file.toPath())
        else moveFile(file, inside(root, key.substringAfter('/')))
        var dir = file.parentFile
        while (dir != null && dir != trash && dir.delete()) dir = dir.parentFile
    }
}
