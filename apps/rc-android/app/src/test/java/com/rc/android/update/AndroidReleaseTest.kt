package com.rc.android.update

import com.rc.android.model.SessionPhase
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.file.Files
import java.security.MessageDigest
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream

class AndroidReleaseTest {
    private val base = 100400000

    private fun release(tag: String, pre: Boolean = false, draft: Boolean = false) = JSONObject(
        """{
            "tag_name":"$tag","prerelease":$pre,"draft":$draft,"body":"Release notes",
            "assets":[
                {"name":"remote-control.apk","state":"uploaded","size":123},
                {"name":"latest.json","state":"uploaded","size":456}
            ]
        }""",
    )

    @Test
    fun picksByVersionAcrossPagesAndIgnoresOtherTargetsAndLegacyReleases() {
        val page1 = JSONArray().put(release("v1.4.0-rc.2", pre = true))
            .put(release("v1.4.0-rc.1", pre = true)).put(release("v0.1.9"))
            .put(release("v0.2.0", draft = true)).put(release("pc-v1.0.0"))
            .put(release("v0.2.2").put("assets", JSONArray()))
        val page2 = JSONArray().put(release("v0.1.10"))
            .put(release("android-v0.1.11-rc.10", pre = true))
            .put(release("v0.1.11-rc.2", pre = true))
        val pages = sequenceOf(page1, page2)
        assertEquals("v0.1.10", newestRelease(pages, UpdateChannel.Stable, base, 0)?.tag)
        assertEquals("android-v0.1.11-rc.10", newestRelease(pages, UpdateChannel.PreRelease, base, 0)?.tag)
        page2.put(release("v0.1.11"))
        assertEquals("v0.1.11", newestRelease(pages, UpdateChannel.PreRelease, base, 0)?.tag)
    }

    @Test
    fun stableExcludesEitherPreReleaseSignalAndNeverInstallsAnOlderBuild() {
        val page = JSONArray().put(release("v0.1.2")).put(release("v0.1.3-rc.1"))
            .put(release("v0.1.3", pre = true))
        assertEquals(100500299L, newestRelease(sequenceOf(page), UpdateChannel.Stable, base, 0)?.code)
        assertNull(newestRelease(sequenceOf(page), UpdateChannel.Stable, base, 100500299))
        assertNull(newestRelease(sequenceOf(page), UpdateChannel.Stable, base, 100500301))
        assertEquals(100500399L, newestRelease(sequenceOf(page), UpdateChannel.PreRelease, base, 100500301)?.code)
    }

    @Test
    fun rejectsIncompleteAssetsAndUnsupportedVersionFormats() {
        val missing = release("v0.3.0")
        missing.getJSONArray("assets").remove(1)
        val unready = release("v0.4.0")
        unready.getJSONArray("assets").getJSONObject(0).put("state", "starter")
        val invalid = JSONArray().put(missing).put(unready).put(release("v1.2.3-rc.99"))
            .put(release("v1.2.3-rc.0")).put(release("v9.2")).put(release("v2.0.1-rc.a"))
        assertNull(newestRelease(sequenceOf(invalid), UpdateChannel.PreRelease, base, 0))
    }

    @Test
    fun manifestIsBoundToExactTagPackageAndSize() {
        val release = newestRelease(sequenceOf(JSONArray().put(release("v0.1.2"))), UpdateChannel.Stable, base, 0)!!
        val url = "https://github.com/YChen0317/rcY/releases/download/v0.1.2/remote-control.apk"
        val json = JSONObject(
            """{"android":{"version":"0.1.2","code":100500299,"size":123,"sha256":"${"a".repeat(64)}",
                "urls":["https://example.org/remote-control.apk","$url"]}}""",
        )
        val m = parseManifest(json)
        assertEquals("Release notes", release.bind(m).notes)
        assertEquals(listOf(url), release.bind(m).urls)
        for (bad in listOf(
            m.copy(size = 100), m.copy(version = "0.1.3"), m.copy(code = 100500399),
            m.copy(urls = listOf(url.replace("v0.1.2", "v0.1.3"))),
        )) {
            assertThrows(IllegalStateException::class.java) { release.bind(bad) }
        }
        json.getJSONObject("android").put("sha256", "123")
        assertThrows(IllegalArgumentException::class.java) { parseManifest(json) }
    }

    @Test
    fun versionedApkUsesFullVersionAndOriginalTagAndDoesNotFallBackToAnotherAsset() {
        for (tag in listOf("v0.2.0", "android-v0.2.0-rc.1")) {
            val version = tag.substringAfter('v')
            val name = "rcY-v$version-android-arm64.apk"
            val url = "https://github.com/YChen0317/rcY/releases/download/$tag/$name"
            val current = release(tag)
            current.getJSONArray("assets").getJSONObject(0).put("name", name)
            val newer = release("v0.3.0")
            newer.getJSONArray("assets").getJSONObject(0).put("name", name)
            val pages = sequenceOf(JSONArray().put(current).put(newer))
            val selected = checkNotNull(newestRelease(pages, UpdateChannel.PreRelease, base, 0))
            assertEquals(tag, selected.tag)
            val manifest = UpdateManifest(version, selected.code, "a".repeat(64), 123, "", listOf(url))
            assertEquals(listOf(url), selected.bind(manifest).urls)
            assertThrows(IllegalStateException::class.java) {
                selected.bind(manifest.copy(urls = listOf(url.replace(name, "remote-control.apk"))))
            }
        }
    }

    @Test
    fun rejectsWrongAbiTruncationAndCorruptionBeforeHandingOffTheApk() {
        val apk = Files.createTempFile("update", ".apk").toFile()
        try {
            fun payload(abi: String): UpdateManifest {
                ZipOutputStream(apk.outputStream()).use {
                    it.putNextEntry(ZipEntry("lib/$abi/librc_android.so"))
                    it.write(byteArrayOf(1, 2, 3))
                }
                val hash = MessageDigest.getInstance("SHA-256").digest(apk.readBytes())
                    .joinToString("") { "%02x".format(it) }
                return UpdateManifest("0.1.3", 100500399, hash, apk.length(), "", emptyList())
            }
            val wrongAbi = payload("x86_64")
            assertThrows(IllegalStateException::class.java) { wrongAbi.verifyPayload(apk) }
            val good = payload("arm64-v8a")
            good.verifyPayload(apk)
            assertThrows(IllegalStateException::class.java) { good.verifyPayload(apk, "0".repeat(64)) }
            apk.writeBytes(apk.readBytes().also { it[0] = 0 })
            assertThrows(IllegalStateException::class.java) { good.verifyPayload(apk) }
            apk.writeBytes(byteArrayOf(1))
            assertThrows(IllegalStateException::class.java) { good.verifyPayload(apk, good.sha256) }
        } finally {
            apk.delete()
        }
    }

    @Test
    fun installationWaitsThroughConsentPauseAndLastFileReceipt() {
        for (phase in listOf(SessionPhase.Connecting, SessionPhase.WaitingConsent, SessionPhase.Connected, SessionPhase.Paused)) {
            assertTrue(blocksInstall(phase, 0))
        }
        for (phase in listOf(SessionPhase.Idle, SessionPhase.Error, SessionPhase.Disconnected)) {
            assertTrue(blocksInstall(phase, 1))
            assertFalse(blocksInstall(phase, 0))
        }
    }
}
