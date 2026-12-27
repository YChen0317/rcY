package com.rc.android.update

import com.rc.android.model.SessionPhase
import org.json.JSONArray
import org.json.JSONObject

enum class UpdateChannel { Stable, PreRelease }

data class UpdateSettings(val channel: UpdateChannel, val automatic: Boolean)

internal fun blocksInstall(phase: SessionPhase, transfers: Int): Boolean =
    transfers > 0 || phase == SessionPhase.Connecting || phase == SessionPhase.WaitingConsent ||
        phase == SessionPhase.Connected || phase == SessionPhase.Paused

internal const val RELEASES_API = "https://api.github.com/repos/YChen0317/rcY/releases"
private const val DOWNLOAD = "https://github.com/YChen0317/rcY/releases/download"
private const val LEGACY_APK = "remote-control.apk"
private const val MANIFEST = "latest.json"
private val releaseVersion = Regex("""(\d+)\.(\d+)\.(\d+)(?:-rc\.(\d+))?""")

// Same ordering as Gradle and publish-release.mjs. A final release follows rc.1 … rc.98.
internal fun versionCode(version: String, base: Int): Long? {
    val (major, minor, patch, candidate) = releaseVersion.matchEntire(version)?.destructured ?: return null
    fun component(value: String) = value.toIntOrNull()?.takeIf { it in 0..999 }
    val stage = if (candidate.isEmpty()) 99 else component(candidate)?.takeIf { it in 1..98 } ?: return null
    val core = (component(major) ?: return null) * 1_000_000L +
        (component(minor) ?: return null) * 1_000L + (component(patch) ?: return null)
    return (base + core * 100 + stage).takeIf { it <= Int.MAX_VALUE }
}

internal data class AndroidRelease(
    val tag: String,
    val version: String,
    val code: Long,
    val apkName: String,
    val size: Long,
    val notes: String,
) {
    val manifestUrl get() = "$DOWNLOAD/$tag/$MANIFEST"

    fun bind(manifest: UpdateManifest): UpdateManifest {
        val apk = "$DOWNLOAD/$tag/$apkName"
        check(manifest.version == version && manifest.code == code && manifest.size == size && apk in manifest.urls) {
            "发布版本与 Android 清单不一致"
        }
        return manifest.copy(urls = listOf(apk), notes = manifest.notes.ifBlank { notes })
    }
}

/** The newest eligible APK can be on any page, under a shared or Android-only tag. */
internal fun newestRelease(
    pages: Sequence<JSONArray>,
    channel: UpdateChannel,
    base: Int,
    currentCode: Long,
): AndroidRelease? {
    var best: AndroidRelease? = null
    for (page in pages) for (i in 0 until page.length()) {
        val release = page.getJSONObject(i)
        if (release.optBoolean("draft", true)) continue
        val tag = release.getString("tag_name")
        // Before rcY's independent numbering, these APKs used codes 100400001 and 100400002.
        if (tag == "v1.4.0-rc.1" || tag == "v1.4.0-rc.2") continue
        val version = when {
            tag.startsWith("android-v") -> tag.removePrefix("android-v")
            tag.startsWith("v") -> tag.removePrefix("v")
            else -> continue
        }
        if (channel == UpdateChannel.Stable && (release.optBoolean("prerelease", true) || '-' in version)) continue
        val code = versionCode(version, base) ?: continue
        if (code <= (best?.code ?: currentCode)) continue
        val assets = release.getJSONArray("assets")
        val apk = "rcY-v$version-android-arm64.apk"
        var versionedSize = 0L
        var legacySize = 0L
        var hasManifest = false
        for (j in 0 until assets.length()) {
            val asset = assets.getJSONObject(j)
            if (asset.optString("state") != "uploaded") continue
            when (asset.optString("name")) {
                apk -> versionedSize = asset.optLong("size")
                LEGACY_APK -> legacySize = asset.optLong("size")
                MANIFEST -> hasManifest = true
            }
        }
        val (name, size) = if (versionedSize > 0) apk to versionedSize else LEGACY_APK to legacySize
        if (hasManifest && size > 0) {
            best = AndroidRelease(tag, version, code, name, size, release.optString("body"))
        }
    }
    return best
}

internal fun parseManifest(root: JSONObject): UpdateManifest {
    val j = root.getJSONObject("android")
    val urls = j.getJSONArray("urls").let { a -> List(a.length()) { a.getString(it) } }
        .filter { it.startsWith("https://") || it.startsWith("http://127.0.0.1:") }
    require(urls.isNotEmpty()) { "缺少下载链接" }
    val hash = j.getString("sha256").lowercase()
    require(hash.matches(Regex("[0-9a-f]{64}"))) { "缺少有效的校验值" }
    val size = j.getLong("size")
    require(size > 0) { "安装包大小无效" }
    return UpdateManifest(
        version = j.optString("version").ifEmpty { root.getString("version") }.trim().removePrefix("v"),
        code = j.getLong("code"),
        sha256 = hash,
        size = size,
        notes = j.optString("notes").ifEmpty { root.optString("notes") },
        urls = urls,
    )
}
