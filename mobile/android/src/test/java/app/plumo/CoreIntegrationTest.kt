package app.plumo

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.util.UUID

class CoreIntegrationTest {
    @get:Rule val temp = TemporaryFolder()
    private fun result(fn: String, vararg args: String) = Core.call(fn, *args) as JSONObject
    private fun device() = result("plumo_device_generate", UUID.randomUUID().toString()).toString()
    private fun remote() = JSONObject().put("kind", "local-folder")
        .put("path", temp.newFolder("remote").absolutePath).toString()

    @Test fun notebookRoundTrip() {
        assertEquals(2, result("plumo_core_version").getInt("apiVersion"))
        val vault = Vault(temp.root)
        assertTrue(vault.load().notes.isEmpty())
        vault.folder("", "项目")
        val path = vault.create("项目")
        val text = "# 标题\r\n🌱 中文正文\r\n## 小节\r\n"
        vault.save(path, text)
        val key = vault.rename(path, "测试")
        assertEquals("项目/测试.md", key)
        assertEquals(text, vault.read(key))
        val data = vault.load()
        assertEquals(listOf("项目"), data.folders)
        assertEquals(key, data.notes.single().rel)
        assertEquals("🌱 中文正文", vault.find("中文")[key])
        assertThrows(IllegalStateException::class.java) { vault.import("项目", "测试.md", "duplicate") }
        assertEquals(text, vault.read(key))
        val stats = result("plumo_note_outline_and_stats", text)
        assertTrue(stats.getInt("words") > 0)
        val heading = stats.getJSONArray("headings").getJSONObject(1)
        assertEquals("小节", heading.getString("text"))
        assertEquals(2, heading.getInt("line"))
        assertEquals(2, heading.getInt("level"))
    }

    @Test fun encryptedSyncRoundTrip() {
        val config = remote()
        assertTrue(result("plumo_sync_test", config).has("latencyMs"))
        val a = Vault(temp.newFolder("a"))
        val b = Vault(temp.newFolder("b"))
        a.load()
        b.load()
        val key = a.import("", "记录.md", "原始内容")
        val initial = result("plumo_sync_init_e2ee_v2", config, device(), "本机")
        fun sync(vault: Vault, state: JSONObject) = result("plumo_sync_run_v2", vault.root.path,
            config, state.getString("checkpointJson"), "{}")
        val first = sync(a, initial)
        assertEquals(1, first.getInt("uploaded"))
        val join = result("plumo_sync_unlock_recovery_v2", config, device(), "另一台", initial.getString("recoveryKey"))
        assertEquals(initial.getString("vaultId"), join.getString("vaultId"))
        val second = sync(b, join)
        assertEquals("原始内容", b.read(key))
        b.save(key, "第二台编辑")
        sync(b, second)
        val latest = sync(a, first)
        assertEquals("第二台编辑", a.read(key))
        val mismatch = Core.raw("plumo_sync_run_v2", temp.newFolder("other").path, config,
            latest.getString("checkpointJson"), "{}")
        assertFalse(mismatch.getBoolean("ok"))
        assertTrue(mismatch.getBoolean("vaultMismatch"))
        assertTrue(mismatch.getString("checkpointJson").isNotEmpty())
    }

    @Test fun approvedGuestGetsCheckpoint() {
        val config = remote()
        val initial = result("plumo_sync_init_e2ee_v2", config, device(), "主机")
        val saved = initial.getString("checkpointJson")
        val host = result("plumo_pair_host_start_v2", config, saved)
        val id = host.getString("sessionId")
        try {
            val guest = result("plumo_pair_join_v2", config, host.getString("code"), device(), "手机")
            val session = guest.getString("guestJson")
            assertTrue(guest.getLong("expiresAtMs") > System.currentTimeMillis())
            assertEquals("request", result("plumo_pair_host_poll_v2", id).getString("status"))
            assertEquals("waiting", result("plumo_pair_guest_poll_v2", config, session).getString("status"))
            Core.call("plumo_pair_host_approve_v2", id, saved)
            val joined = result("plumo_pair_guest_poll_v2", config, session)
            assertEquals("accepted", joined.getString("status"))
            assertEquals(initial.getString("vaultId"), joined.getString("vaultId"))
            assertTrue(joined.getString("checkpointJson").isNotEmpty())
        } finally { Core.raw("plumo_pair_host_cancel_v2", id) }
    }
}
