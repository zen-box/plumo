package app.plumo

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.ByteArrayOutputStream
import java.io.File
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream

class ExtensionsTest {
    @get:Rule val temp = TemporaryFolder()
    private val root get() = temp.root

    @Test fun backendConfigsReachCheckpointValidationOffline() {
        val configs = listOf(
            Provider.DAV.config(mapOf("url" to "https://dav.example.org/notes", "username" to "user", "password" to " pass-123 ")),
            Provider.S3.config(Provider.S3.initial() + mapOf("endpoint" to "https://s3.example.org", "bucket" to "notes",
                "access_key" to "key-123", "secret_key" to "pass-123", "prefix" to "notes/sub")),
            Provider.GITHUB.config(Provider.GITHUB.initial() + mapOf("owner" to "alice", "repo" to "notes", "token" to "pass-123"))
        )
        fun checkpointError(config: String): String {
            // Core builds the configured backend, then rejects this invalid checkpoint before any remote operation.
            val result = Core.raw("plumo_sync_run_v2", root.path, config, "{}", "{}")
            assertFalse(result.getBoolean("ok"))
            return result.getString("error")
        }
        val expected = checkpointError(JSONObject().put("kind", "local-folder").put("path", temp.newFolder().path).toString())
        assertNotEquals(expected, checkpointError("{}"))
        assertEquals(" pass-123 ", JSONObject(configs[0]).getString("password"))
        assertEquals("us-east-1", JSONObject(configs[1]).getString("region"))
        assertEquals("main", JSONObject(configs[2]).getString("branch"))
        configs.forEachIndexed { index, config ->
            assertEquals(Provider.entries[index].kind, JSONObject(config).getString("kind"))
            assertEquals(expected, checkpointError(config))
            assertFalse(syncLocation(config).contains("pass-123"))
            assertFalse(syncLocation(config).contains("key-123"))
        }
    }

    @Test fun rejectInvalidLocationsAndFontNames() {
        val dav = mapOf("username" to "name", "password" to "pass")
        for (url in listOf("http://dav.example.org", "https://u@dav.example.org", "https://dav.example.org/?token=x")) {
            assertTrue(runCatching { Provider.DAV.config(dav + ("url" to url)) }.isFailure)
        }
        assertEquals("书写.OTF", fontName("书写.OTF"))
        for (name in listOf("../x.ttf", "wrong.zip", ".ttc")) assertTrue(runCatching { fontName(name) }.isFailure)
        assertThrows(IllegalArgumentException::class.java) { installFont(root, "invalid.ttf", "nope".byteInputStream()) }
        assertTrue(root.listFiles().orEmpty().isEmpty())
    }

    @Test fun customThemeRoundTrip() {
        val original = loadThemes(root)
        assertTrue(original.any { it.id == "sakura" && !it.dark })
        assertTrue(original.count { it.dark } >= 2)
        val json = """{"id":"night-test","name":"夜色","appearance":"dark","base":"plumo-dark","colors":{"accent":"#12345680"}}"""
        val id = installTheme(root, json.byteInputStream())
        val theme = loadThemes(root).single { it.id == id }
        assertEquals("夜色", theme.name)
        assertTrue(theme.dark)
        assertEquals(128f / 255, theme.accent.alpha, .001f)
        assertEquals(original.single { it.id == "plumo-dark" }.paper, theme.paper)
        assertThrows(IllegalArgumentException::class.java) { installTheme(root, json.byteInputStream()) }
        assertThrows(IllegalArgumentException::class.java) { installTheme(root, json.replace("night-test", "../x").byteInputStream()) }
        assertEquals(original.size + 1, loadThemes(root).size)
    }

    private fun eval(plugins: List<NotePlugin>): List<JSONObject> {
        val text = "# 标题\nHello world 🌱"
        val stats = Core.call("plumo_note_outline_and_stats", text) as JSONObject
        val output = evaluatePlugins(root, plugins.associate { it.id to it.fingerprint }, "笔记.md", text, stats, true)
        return List(output.length()) { output.getJSONObject(it) }
    }

    @Test fun shippedPluginsRequireExactLocalApproval() {
        val installed = samples.keys.map { id ->
            File("build/pluginAssets/$id/plugin.zip").inputStream().use { installPlugin(root, it) }
        }
        assertEquals(installed, scanPlugins(root))
        assertTrue(eval(emptyList()).isEmpty())
        val rows = eval(installed)
        assertEquals(2, rows.size)
        val progress = rows.first().getJSONObject("statusBar").getJSONArray("children").getJSONObject(0)
        assertTrue(progress.getDouble("value") > 0)
        assertTrue(progress.getString("label").contains("/500"))
        assertTrue(rows.last().toString().contains("1 节 · 2 行"))
        val goal = File(root, ".plumo/plugins/word-goal")
        File(goal, "manifest.json").appendText("\n")
        assertEquals("writing-stats", eval(installed).single().getString("pluginId"))
        val approved = scanPlugins(root)
        assertEquals(2, eval(approved).size)
        File(goal, "main.js").appendText("\n")
        assertEquals(1, eval(approved).size)
        assertTrue(eval(listOf(approved.first())).isEmpty())
    }

    private fun zip(vararg files: Pair<String, String>) = ByteArrayOutputStream().apply {
        ZipOutputStream(this).use { out ->
            files.forEach { (path, data) ->
                out.putNextEntry(ZipEntry(path))
                out.write(data.toByteArray())
                out.closeEntry()
            }
        }
    }.toByteArray().inputStream()

    @Test fun panelAndImportRestrictions() {
        val manifest = """{"id":"panel","name":"状态","version":"1","permissions":["notes:read"],"contributes":{"views":[{"id":"p","title":"状态"}]}}"""
        val entry = "plugin/main.js" to """plumo.panel({"type":"text","text":"{{title}} · {{lines}}"})"""
        fun install(json: String) = installPlugin(root, zip("plugin/manifest.json" to json, entry))
        assertThrows(IllegalArgumentException::class.java) { install(manifest.replace("notes:read", "notes:write")) }
        assertThrows(IllegalArgumentException::class.java) { installPlugin(root, zip("../main.js" to "x")) }
        val plugin = install(manifest)
        assertEquals("标题 · 2", eval(listOf(plugin)).single().getJSONObject("panel").getString("text"))
        assertThrows(IllegalStateException::class.java) { install(manifest) }
    }
}
