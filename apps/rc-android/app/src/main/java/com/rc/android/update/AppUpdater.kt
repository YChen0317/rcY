package com.rc.android.update

import android.content.Context
import android.content.Intent
import android.content.pm.PackageInfo
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.util.Log
import androidx.core.content.FileProvider
import com.rc.android.BuildConfig
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.job
import kotlinx.coroutines.launch
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import java.util.concurrent.Callable
import java.util.concurrent.ExecutorCompletionService
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.zip.ZipFile

/** One published APK, read from `latest.json`. */
data class UpdateManifest(
    val version: String,
    val code: Long,
    val sha256: String,
    val size: Long,
    val notes: String,
    val urls: List<String>,
)

sealed interface UpdatePhase {
    data object Idle : UpdatePhase
    data object Checking : UpdatePhase
    data object UpToDate : UpdatePhase
    data class Available(val m: UpdateManifest, val prompt: Boolean = false, val snoozed: Boolean = false) : UpdatePhase
    data class Downloading(val m: UpdateManifest, val done: Long, val total: Long, val automatic: Boolean) : UpdatePhase
    data class Ready(val m: UpdateManifest, val file: File, val automatic: Boolean, val pending: Boolean = true) : UpdatePhase
    data class Failed(val message: String, val m: UpdateManifest?) : UpdatePhase
}

/**
 * Checks the release manifest, downloads the APK, and hands it to the system installer.
 *
 * Integrity: the manifest is not signed, so the downloaded APK must (1) match the manifest
 * sha256 and (2) be signed with the same certificate as the running app. Android refuses an
 * update signed by anyone else anyway; checking first gives a clear message instead.
 */
class AppUpdater(
    context: Context,
    private val scope: CoroutineScope,
    private val isBusy: () -> Boolean,
) {
    private val ctx = context.applicationContext
    private val io = Executors.newSingleThreadExecutor { r ->
        Thread(r, "rc-update").apply { isDaemon = true }
    }.asCoroutineDispatcher()
    private val dir = File(ctx.cacheDir, "update")

    private val _phase = MutableStateFlow<UpdatePhase>(UpdatePhase.Idle)
    val phase: StateFlow<UpdatePhase> = _phase.asStateFlow()

    private val installed = installedPackageInfo(ctx)
    val currentVersion: String = installed?.versionName ?: BuildConfig.VERSION_NAME
    val currentCode: Long = installed?.longVersionCode ?: BuildConfig.VERSION_CODE.toLong()

    private val prefs = ctx.getSharedPreferences("rc_updates", Context.MODE_PRIVATE)
    private val _settings = MutableStateFlow(
        UpdateSettings(
            if (prefs.getBoolean("prerelease", false)) UpdateChannel.PreRelease else UpdateChannel.Stable,
            prefs.getBoolean("automatic", false),
        ),
    )
    val settings = _settings.asStateFlow()

    private var resumed = false
    private var awaitingPermission = false
    private var task: Job? = null
    private var reminder: Job? = null

    @Volatile
    private var activeConn: HttpURLConnection? = null

    fun setChannel(channel: UpdateChannel) {
        if (channel == settings.value.channel) return
        prefs.edit().putBoolean("prerelease", channel == UpdateChannel.PreRelease).apply()
        _settings.value = settings.value.copy(channel = channel)
        check()
    }

    fun setAutomatic(enabled: Boolean) {
        if (enabled == settings.value.automatic) return
        prefs.edit().putBoolean("automatic", enabled).apply()
        _settings.value = settings.value.copy(automatic = enabled)
        when (val phase = phase.value) {
            is UpdatePhase.Available -> if (enabled) prepareInstall(phase.m, automatic = true)
            is UpdatePhase.Downloading -> if (!enabled && phase.automatic) cancel()
            is UpdatePhase.Ready -> if (phase.automatic) {
                if (enabled) {
                    install()
                } else {
                    awaitingPermission = false
                    _phase.value = phase.copy(pending = false)
                }
            }
            else -> Unit
        }
    }

    // Only the main thread publishes results or starts an installer. Changing channels
    // cancels both queued jobs and completed results waiting for the main thread.
    private fun cancelTask() {
        task?.cancel()
        reminder?.cancel()
        awaitingPermission = false
        activeConn?.let { conn ->
            Thread({ runCatching { conn.disconnect() } }, "rc-update-cancel").apply { isDaemon = true }.start()
        }
    }

    fun close() {
        cancelTask()
        io.close()
    }

    fun check() = checkForUpdates(prompt = false)

    private fun checkForUpdates(prompt: Boolean) {
        cancelTask()
        val channel = settings.value.channel
        _phase.value = UpdatePhase.Checking
        task = scope.launch {
            val m = try {
                withContext(io) {
                    cleanupOld()
                    fetchManifest(channel, coroutineContext.job)
                }
            } catch (e: Exception) {
                ensureActive()
                Log.w(TAG, "update check failed", e)
                _phase.value = UpdatePhase.Failed(
                    if (e is IllegalStateException) e.message ?: "无法获取版本信息" else "无法获取版本信息，请重试",
                    null,
                )
                return@launch
            }
            if (m == null || m.code <= currentCode) {
                _phase.value = UpdatePhase.UpToDate
                return@launch
            }
            val remaining = if (prefs.getLong("later_code", 0L) == m.code) {
                prefs.getLong("later_until", 0L) - System.currentTimeMillis()
            } else 0L
            if (remaining > 0) {
                snooze(m, remaining)
            } else if (settings.value.automatic) {
                prepareInstall(m, automatic = true)
            } else {
                _phase.value = UpdatePhase.Available(m, prompt)
            }
        }
    }

    fun later() {
        val m = when (val phase = phase.value) {
            is UpdatePhase.Available -> phase.m
            is UpdatePhase.Ready -> phase.m
            else -> return
        }
        val duration = TimeUnit.DAYS.toMillis(1)
        prefs.edit().putLong("later_code", m.code)
            .putLong("later_until", System.currentTimeMillis() + duration).apply()
        snooze(m, duration)
    }

    private fun snooze(m: UpdateManifest, duration: Long) {
        awaitingPermission = false
        _phase.value = UpdatePhase.Available(m, snoozed = true)
        reminder?.cancel()
        reminder = scope.launch {
            delay(duration)
            checkForUpdates(prompt = true)
        }
    }

    fun update() {
        val m = (phase.value as? UpdatePhase.Available)?.m ?: return
        prepareInstall(m, automatic = false)
    }

    private fun prepareInstall(m: UpdateManifest, automatic: Boolean, deferredFile: File? = null) {
        reminder?.cancel()
        val done = if (deferredFile != null) m.size else 0L
        _phase.value = UpdatePhase.Downloading(m, done, m.size, automatic)
        task = scope.launch {
            val file = try {
                withContext(io) {
                    deferredFile?.also { verifyApk(it, m) } ?: readyFileFor(m)
                        ?: downloadAndVerify(m, coroutineContext.job, automatic)
                }
            } catch (e: Exception) {
                ensureActive()
                Log.w(TAG, "update download failed", e)
                _phase.value = UpdatePhase.Failed(e.message ?: "下载失败", m)
                return@launch
            }
            ensureActive()
            handoff(UpdatePhase.Ready(m, file, automatic))
        }
    }

    fun cancel() {
        val cur = phase.value as? UpdatePhase.Downloading ?: return
        cancelTask()
        _phase.value = UpdatePhase.Available(cur.m)
    }

    fun retry() {
        val m = (phase.value as? UpdatePhase.Failed)?.m
        if (m == null) check() else prepareInstall(m, automatic = false)
    }

    fun installWhenIdle() {
        if ((phase.value as? UpdatePhase.Ready)?.pending == true) install()
    }

    /** A wait for permission, the foreground or a transfer can outlive a verified cache entry. */
    fun install() {
        val p = phase.value as? UpdatePhase.Ready ?: return
        if (!resumed || isBusy()) {
            _phase.value = p.copy(pending = true)
            return
        }
        prepareInstall(p.m, p.automatic, deferredFile = p.file)
    }

    /** The user can start another session while the worker verifies the APK. */
    private fun handoff(p: UpdatePhase.Ready) {
        if (!resumed || isBusy()) {
            _phase.value = p
            return
        }
        _phase.value = p.copy(pending = false)
        try {
            if (!ctx.packageManager.canRequestPackageInstalls()) {
                awaitingPermission = true
                val intent = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${ctx.packageName}"))
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                ctx.startActivity(intent)
                return
            }
            check(p.file.isFile && p.file.length() == p.m.size)
            ReleaseNotesStore.recordPendingUpdate(
                context = ctx,
                targetVersion = p.m.version,
                targetCode = p.m.code,
                notes = p.m.notes,
                currentCode = currentCode,
            )
            val uri = FileProvider.getUriForFile(ctx, "${ctx.packageName}.update", p.file)
            val intent = Intent(Intent.ACTION_VIEW)
                .setDataAndType(uri, "application/vnd.android.package-archive")
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
            ctx.startActivity(intent)
        } catch (e: Exception) {
            awaitingPermission = false
            Log.w(TAG, "installer failed", e)
            _phase.value = UpdatePhase.Failed("无法打开系统安装程序", p.m)
        }
    }

    fun onResume() {
        resumed = true
        val current = phase.value
        if (current == UpdatePhase.Idle || (current is UpdatePhase.Available && current.snoozed &&
                prefs.getLong("later_until", 0L) <= System.currentTimeMillis())) {
            checkForUpdates(prompt = true)
        }
        if (awaitingPermission) {
            awaitingPermission = false
            if (ctx.packageManager.canRequestPackageInstalls()) install()
        } else {
            installWhenIdle()
        }
    }

    fun onPause() {
        resumed = false
    }

    private fun readJson(url: String, job: Job): String {
        val conn = open(url, 10_000)
        activeConn = conn
        try {
            job.ensureActive()
            check(conn.responseCode == 200) { "HTTP ${conn.responseCode}" }
            return conn.inputStream.bufferedReader().use { it.readText() }
        } finally {
            activeConn = null
            conn.disconnect()
        }
    }

    private fun fetchManifest(channel: UpdateChannel, job: Job): UpdateManifest? {
        check("arm64-v8a" in Build.SUPPORTED_ABIS) { "需要 ARM64 设备" }
        if (BuildConfig.UPDATE_MANIFEST_URLS.isNotBlank()) {
            val custom = checkNotNull(fetchOverride(channel)) { "无法获取版本信息" }
            check(custom.code == versionCode(custom.version, BuildConfig.RCY_VERSION_CODE_BASE)) { "版本码不匹配" }
            return custom
        }
        val pages = sequence {
            var page = 1
            do {
                val releases = JSONArray(readJson("$RELEASES_API?per_page=100&page=${page++}", job))
                yield(releases)
            } while (releases.length() == 100)
        }
        val release = newestRelease(pages, channel, BuildConfig.RCY_VERSION_CODE_BASE, currentCode) ?: return null
        return release.bind(parseManifest(JSONObject(readJson(release.manifestUrl, job))))
    }

    private fun fetchOverride(channel: UpdateChannel): UpdateManifest? {
        val mirrors = BuildConfig.UPDATE_MANIFEST_URLS.split(',').map { it.trim() }.filter { it.isNotEmpty() }.distinct()
        val connections = mirrors.mapNotNull { url ->
            try {
                open(url, 8_000)
            } catch (e: Exception) {
                Log.w(TAG, "manifest $url: ${e.message}")
                null
            }
        }
        return try {
            queryUpdateMirrors(currentCode, connections.map { conn ->
                Callable { readManifest(conn)?.takeIf { channel == UpdateChannel.PreRelease || '-' !in it.version } }
            })
        } finally {
            connections.forEach { it.disconnect() }
        }
    }

    private fun readManifest(conn: HttpURLConnection): UpdateManifest? =
        try {
            if (conn.responseCode !in 200..299) throw IllegalStateException("HTTP ${conn.responseCode}")
            val text = conn.inputStream.bufferedReader().use { it.readText() }
            parseManifest(JSONObject(text))
        } catch (e: Exception) {
            Log.w(TAG, "manifest ${conn.url}: ${e.message}")
            null
        }

    private fun downloadAndVerify(m: UpdateManifest, job: Job, automatic: Boolean): File {
        dir.mkdirs()
        val part = File(dir, "download.part")
        var lastError: Exception? = null
        for (url in m.urls) {
            try {
                val digest = MessageDigest.getInstance("SHA-256")
                val conn = open(url, 15_000)
                activeConn = conn
                try {
                    job.ensureActive()
                    if (conn.responseCode !in 200..299) throw IllegalStateException("HTTP ${conn.responseCode}")
                    val total = m.size
                    var got = 0L
                    var lastEmit = 0L
                    conn.inputStream.use { input ->
                        part.outputStream().use { out ->
                            val buf = ByteArray(64 * 1024)
                            while (true) {
                                job.ensureActive()
                                val n = input.read(buf)
                                if (n < 0) break
                                check(got + n <= total) { "安装包超出清单大小" }
                                out.write(buf, 0, n)
                                digest.update(buf, 0, n)
                                got += n
                                if (got - lastEmit > 256 * 1024) {
                                    lastEmit = got
                                    val progress = UpdatePhase.Downloading(m, got, total, automatic)
                                    scope.launch { if (job.isActive) _phase.value = progress }
                                }
                            }
                        }
                    }
                } finally {
                    activeConn = null
                    conn.disconnect()
                }
                job.ensureActive()
                val hex = digest.digest().joinToString("") { "%02x".format(it) }
                verifyApk(part, m, precomputedSha256 = hex)
                val apk = apkFile(m)
                apk.delete()
                if (!part.renameTo(apk)) throw IllegalStateException("保存安装包失败")
                return apk
            } catch (e: Exception) {
                part.delete()
                job.ensureActive()
                lastError = e
                Log.w(TAG, "download $url: ${e.message}")
            }
        }
        throw lastError ?: IllegalStateException("没有可用的下载地址")
    }

    private fun verifyApk(apk: File, m: UpdateManifest, precomputedSha256: String? = null) {
        m.verifyPayload(apk, precomputedSha256)
        val pm = ctx.packageManager
        val theirs = pm.getPackageArchiveInfo(apk.path, PackageManager.GET_SIGNING_CERTIFICATES)
            ?: throw IllegalStateException("安装包已损坏")
        if (theirs.packageName != ctx.packageName) throw IllegalStateException("安装包不是本应用")
        if (theirs.longVersionCode <= currentCode) {
            throw IllegalStateException("安装包版本不高于当前版本，已拒绝安装")
        }
        if (theirs.longVersionCode != m.code || theirs.versionName != m.version) {
            throw IllegalStateException("安装包版本号与清单不一致，已拒绝安装")
        }
        val mine = packageInfo(PackageManager.GET_SIGNING_CERTIFICATES)
            ?: throw IllegalStateException("读取本机签名失败")
        val installedSigners = signers(mine)
        if (installedSigners.isEmpty() || signers(theirs) != installedSigners) {
            throw IllegalStateException("安装包签名不一致，已拒绝安装")
        }
    }

    private fun signers(info: PackageInfo): Set<String> {
        val si = info.signingInfo ?: return emptySet()
        val certs = if (si.hasMultipleSigners()) si.apkContentsSigners else si.signingCertificateHistory?.takeLast(1)?.toTypedArray()
        val md = MessageDigest.getInstance("SHA-256")
        return certs.orEmpty().map { s -> md.digest(s.toByteArray()).joinToString("") { "%02x".format(it) } }.toSet()
    }

    private fun apkFile(m: UpdateManifest) = File(dir, "remote-control-${m.code}.apk")

    private fun readyFileFor(m: UpdateManifest): File? {
        val f = apkFile(m)
        if (!f.isFile) return null
        return try {
            verifyApk(f, m)
            f
        } catch (e: Exception) {
            Log.w(TAG, "cached apk rejected: ${e.message}")
            f.delete()
            null
        }
    }

    /** Drop downloaded APKs that are already installed (or older). */
    private fun cleanupOld() {
        dir.listFiles()?.forEach { f ->
            val code = f.name.removePrefix("remote-control-").removeSuffix(".apk").toLongOrNull()
            if (f.name == "download.part" || (code != null && code <= currentCode)) f.delete()
        }
    }

    private fun open(url: String, timeoutMs: Int): HttpURLConnection =
        (URL(url).openConnection() as HttpURLConnection).apply {
            connectTimeout = timeoutMs
            readTimeout = timeoutMs
            instanceFollowRedirects = true
            setRequestProperty("User-Agent", "remote-control-android/$currentVersion")
            setRequestProperty("Cache-Control", "no-cache")
        }

    @Suppress("DEPRECATION")
    private fun packageInfo(flags: Int): PackageInfo? = runCatching {
        ctx.packageManager.getPackageInfo(ctx.packageName, flags)
    }.getOrNull()

    companion object {
        private const val TAG = "AppUpdater"
    }
}

/** Applies to both a freshly downloaded APK and a cached copy from an earlier launch. */
internal fun UpdateManifest.verifyPayload(apk: File, precomputedSha256: String? = null) {
    check(apk.length() == size) { "安装包大小与清单不符" }
    check((precomputedSha256 ?: sha256Of(apk)) == sha256) { "安装包校验失败，请重试" }
    ZipFile(apk).use { zip ->
        check(zip.getEntry("lib/arm64-v8a/librc_android.so") != null) { "安装包缺少 ARM64 组件" }
    }
}

private fun sha256Of(file: File): String {
    val digest = MessageDigest.getInstance("SHA-256")
    file.inputStream().use { input ->
        val buf = ByteArray(64 * 1024)
        while (true) {
            val n = input.read(buf)
            if (n < 0) break
            digest.update(buf, 0, n)
        }
    }
    return digest.digest().joinToString("") { "%02x".format(it) }
}

/** Wait for both mirrors up to one deadline; a usable update only waits briefly for a newer peer. */
internal fun queryUpdateMirrors(installedCode: Long, mirrors: List<Callable<UpdateManifest?>>): UpdateManifest? {
    val pool = Executors.newFixedThreadPool(2)
    val completed = ExecutorCompletionService<UpdateManifest?>(pool)
    var deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(8)
    val replies = mutableListOf<UpdateManifest>()
    try {
        mirrors.forEach { completed.submit(it) }
        for (i in mirrors.indices) {
            val result = completed.poll(deadline - System.nanoTime(), TimeUnit.NANOSECONDS) ?: break
            val m = result.get() ?: continue
            replies += m
            if (m.code > installedCode) {
                deadline = minOf(deadline, System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(500))
            }
        }
    } finally {
        pool.shutdownNow()
    }
    val latest = replies.maxByOrNull { it.code } ?: return null
    check(replies.none { it.code == latest.code && it.sha256 != latest.sha256 }) { "更新源的同一版本校验值不一致，请稍后重试" }
    return latest
}
