package app.plumo

import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import org.junit.Assert.*
import org.junit.Test

class EditorTest {
    @Test fun inlinePreservesSelectedWord() {
        val result = insertFormat(TextFieldValue("前中文后", TextRange(3, 1)), "**", "**")
        assertEquals("前**中文**后", result.text)
        assertEquals(TextRange(3, 5), result.selection)
    }

    @Test fun emptySelectionLeavesCursorInside() {
        val result = insertFormat(TextFieldValue("甲乙", TextRange(1)), "`", "`")
        assertEquals("甲``乙", result.text)
        assertEquals(TextRange(2), result.selection)
    }

    @Test fun prefixOnlySelectedLines() {
        val value = TextFieldValue("第一行\n二\n三", TextRange(1, 6))
        assertEquals("> 第一行\n> 二\n三", insertFormat(value, "> ", "", true).text)
        val last = value.copy(selection = TextRange(6))
        assertEquals("第一行\n二\n- [ ] 三", insertFormat(last, "- [ ] ", "", true).text)
    }

    @Test fun findWrapsAndIgnoresCase() {
        val text = "A中a中"
        assertEquals(TextRange(2, 4), nextMatch(text, "a中", 2))
        assertEquals(TextRange(0, 2), nextMatch(text, "a中", 4))
        assertNull(nextMatch(text, "", 0))
        assertNull(nextMatch(text, "无", 0))
    }

    @Test fun headingUsesUtf16AndOriginalNewlines() {
        val text = "🌱\r\n中文\n## 标题"
        assertEquals(0, headingOffset(text, 0))
        assertEquals(text.indexOf('#'), headingOffset(text, 2))
        assertEquals(text.length, headingOffset(text, 50))
    }
}
