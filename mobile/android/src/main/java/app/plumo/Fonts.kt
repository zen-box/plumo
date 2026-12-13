package app.plumo

import android.graphics.Typeface
import androidx.compose.ui.text.font.FontFamily
import java.io.File
import java.io.InputStream
import java.nio.file.Files

internal val builtInFonts = mapOf("system" to "系统默认", "serif" to "衬线", "mono" to "等宽")
internal val samples = mapOf("word-goal" to "字数目标", "writing-stats" to "写作统计")
internal enum class ImportKind { THEME, FONT, PLUGIN }

internal class BodyFont(val id: String, val face: Typeface) {
    val family = FontFamily(face)
}

internal fun fontName(name: String): String = entryName(name).also {
    require(it.substringAfterLast('.', "").lowercase() in setOf("ttf", "otf", "ttc")) { "请选择 TTF、OTF 或 TTC 字体" }
}

internal fun readFont(dir: File, id: String) = BodyFont(id, when (id) {
    "system" -> Typeface.DEFAULT
    "serif" -> Typeface.SERIF
    "mono" -> Typeface.MONOSPACE
    else -> Typeface.Builder(File(dir, fontName(id))).build() ?: error("设备不支持此字体")
})

internal fun installFont(dir: File, name: String, stream: InputStream): String {
    val id = fontName(name)
    dir.mkdirs()
    val dest = File(dir, id)
    require(!dest.exists()) { "已存在同名字体" }
    val temp = File.createTempFile("font-", ".tmp", dir)
    try {
        temp.outputStream().buffered().use { out ->
            val buffer = ByteArray(32 * 1024)
            var size = 0
            while (true) {
                val n = stream.read(buffer)
                if (n < 0) break
                size += n
                require(size <= 48 * 1024 * 1024) { "字体不能超过 48 MiB" }
                out.write(buffer, 0, n)
            }
        }
        val header = java.io.DataInputStream(temp.inputStream()).use { it.readInt() }
        require(header in setOf(0x00010000, 0x4f54544f, 0x74746366, 0x74727565)) { "字体文件格式错误" }
        requireNotNull(Typeface.Builder(temp).build()) { "设备无法加载此字体" }
        Files.move(temp.toPath(), dest.toPath())
        return id
    } finally { temp.delete() }
}
