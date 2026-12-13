package app.plumo

import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File

class VaultTest {
    @get:Rule val temp = TemporaryFolder()

    @Test fun validateNames() {
        assertEquals("中文笔记.md", markdownName(" 中文笔记 "))
        assertEquals("A.MARKDOWN", markdownName("A.MARKDOWN"))
        for (name in listOf("../escape", "a\\b", ".plumo", "  ", "a:b", "a\u0000b")) {
            assertThrows(IllegalArgumentException::class.java) { markdownName(name) }
        }
    }
    @Test fun utf8Import() {
        assertEquals("你好\n", importText("\uFEFF你好\n".byteInputStream()))
        assertThrows(IllegalArgumentException::class.java) { importText("x\u0000y".byteInputStream()) }
        assertThrows(java.nio.charset.CharacterCodingException::class.java) { importText(byteArrayOf(-1).inputStream()) }
    }
    @Test fun restorePreservesPathAndDoesNotOverwrite() {
        val vault = Vault(temp.root)
        vault.root.mkdir()
        vault.folder("", "旅行")
        val file = File(vault.root, "旅行/随笔.md")
        file.writeText("山川")
        vault.discard("旅行/随笔.md")
        assertFalse(file.exists())
        val key = vault.deleted().single().rel
        file.writeText("海洋")
        assertThrows(IllegalStateException::class.java) { vault.recover(key, false) }
        assertEquals("海洋", file.readText())
        assertEquals("随笔.md", vault.move("旅行/随笔.md", ""))
        vault.removeFolder("旅行")
        vault.recover(key, false)
        assertEquals("山川", file.readText())
        assertTrue(vault.deleted().isEmpty())
    }
    @Test fun repeatedDeletionKeepsDistinctVersions() {
        val vault = Vault(temp.root)
        vault.root.mkdir()
        repeat(2) {
            File(vault.root, "笔记.md").writeText("v$it")
            vault.discard("笔记.md")
        }
        assertEquals(2, vault.deleted().size)
        vault.recover(vault.deleted().first().rel, true)
        assertEquals(1, vault.deleted().size)
        assertThrows(IllegalArgumentException::class.java) { vault.folder("..", "outside") }
    }
}
