package io.nll.launcher.plugin

import android.app.Activity
import android.content.Intent
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.provider.OpenableColumns
import android.provider.Settings
import android.util.Base64
import android.view.View
import android.webkit.WebView
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.ActivityResult
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.FileProvider
import androidx.core.graphics.Insets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.io.BufferedInputStream
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.URL
import java.util.UUID
import java.util.zip.ZipInputStream

@InvokeArg
class StagingArgs {
    var stagingRoot: String? = null
}

@InvokeArg
class PickTextArgs {
    var maxBytes: Long = 134_217_728L
}

@InvokeArg
class SaveTextArgs {
    var fileName: String? = null
    var mimeType: String? = null
    var sourcePath: String? = null
}

@InvokeArg
class PickBinaryArgs {
    var maxBytes: Long = 4_194_304L
}

@InvokeArg
class AndroidUiArgs {
    var enabled: Boolean = false
    var barStyle: String = "dark"
}

@InvokeArg
class FetchTextArgs {
    var url: String? = null
    var maxBytes: Long = 524_288L
}

@InvokeArg
class DownloadFileArgs {
    var url: String? = null
    var destPath: String? = null
    var maxBytes: Long = 268_435_456L
}

@InvokeArg
class InstallApkArgs {
    var apkPath: String? = null
}

@InvokeArg
class FinishAppArgs {
    var moveToBack: Boolean = false
}

@TauriPlugin
class NllAndroidPlugin(private val activity: Activity) : Plugin(activity) {
    private var webViewRef: WebView? = null

    @Volatile
    private var backInterceptEnabled: Boolean = false

    @Volatile
    private var pendingStagingRoot: String? = null

    @Volatile
    private var pendingMaxBytes: Long = 134_217_728L

    @Volatile
    private var pendingSaveSourcePath: String? = null

    private var backCallback: OnBackPressedCallback? = null

    override fun load(webView: WebView) {
        webViewRef = webView
        webView.settings.apply {
            mediaPlaybackRequiresUserGesture = false
            domStorageEnabled = true
            databaseEnabled = true
            allowFileAccess = false
        }
        activity.runOnUiThread {
            applyWebViewInsets()
            applySystemBars("dark")
            if (backCallback == null && activity is AppCompatActivity) {
                val cb = object : OnBackPressedCallback(true) {
                    override fun handleOnBackPressed() {
                        if (backInterceptEnabled) {
                            val wv = webViewRef
                            if (wv != null) {
                                wv.post {
                                    wv.evaluateJavascript(
                                        "window.dispatchEvent(new CustomEvent('nll-android-back'));",
                                        null
                                    )
                                }
                                return
                            }
                        }
                        activity.moveTaskToBack(true)
                    }
                }
                activity.onBackPressedDispatcher.addCallback(activity, cb)
                backCallback = cb
            }
        }
    }

    private val edgeToEdge = Build.VERSION.SDK_INT >= 35

    private fun applyWebViewInsets() {
        // Let the window fit content through Android 14. Only one layer owns the insets.
        WindowCompat.setDecorFitsSystemWindows(activity.window, !edgeToEdge)
        if (!edgeToEdge) return

        // Wry sets the WebView as the activity content. Resize its viewport so
        // fixed controls in both the launcher and the game stay touchable.
        val content = activity.findViewById<View>(android.R.id.content) ?: return
        val types = WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
        ViewCompat.setOnApplyWindowInsetsListener(content) { view, insets ->
            val safe = insets.getInsets(types)
            view.setPadding(safe.left, safe.top, safe.right, safe.bottom)

            // Avoid duplicate safe-area spacing in WebView while passing through IME changes.
            WindowInsetsCompat.Builder(insets)
                .setInsets(types, Insets.NONE)
                .build()
        }
        ViewCompat.requestApplyInsets(content)
    }

    @Suppress("DEPRECATION")
    private fun applySystemBars(style: String) {
        val window = activity.window
        val color = when (style) {
            "light" -> Color.WHITE
            "game" -> Color.BLACK
            else -> Color.rgb(8, 9, 10)
        }
        if (edgeToEdge) {
            // The padded container paints behind transparent edge-to-edge bars.
            activity.findViewById<View>(android.R.id.content)?.setBackgroundColor(color)
        } else {
            window.statusBarColor = color
            window.navigationBarColor = color
        }
        if (Build.VERSION.SDK_INT >= 29) {
            window.isNavigationBarContrastEnforced = false
            window.isStatusBarContrastEnforced = false
        }
        WindowCompat.getInsetsController(window, window.decorView).apply {
            isAppearanceLightStatusBars = style == "light"
            isAppearanceLightNavigationBars = style == "light"
        }
    }

    @Command
    fun setAndroidUi(invoke: Invoke) {
        val args = invoke.parseArgs(AndroidUiArgs::class.java)
        backInterceptEnabled = args.enabled
        activity.runOnUiThread { applySystemBars(args.barStyle) }
        invoke.resolve(JSObject().apply { put("ok", true) })
    }

    @Command
    fun finishApp(invoke: Invoke) {
        val args = invoke.parseArgs(FinishAppArgs::class.java)
        invoke.resolve(JSObject().apply { put("ok", true) })
        activity.runOnUiThread {
            if (args.moveToBack) {
                activity.moveTaskToBack(true)
            } else {
                activity.finishAffinity()
            }
        }
    }

    @Command
    fun pickAndImportGame(invoke: Invoke) {
        try {
            val args = invoke.parseArgs(StagingArgs::class.java)
            val root = args.stagingRoot?.takeIf { it.isNotBlank() }
                ?: File(activity.filesDir, "nll-staging").absolutePath
            pendingStagingRoot = root

            val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = "*/*"
                putExtra(
                    Intent.EXTRA_MIME_TYPES,
                    arrayOf("text/html", "application/xhtml+xml", "application/zip", "application/x-zip-compressed", "application/octet-stream")
                )
            }
            startActivityForResult(invoke, intent, "onPickGameResult")
        } catch (ex: Exception) {
            invoke.reject(ex.message ?: "게임 파일 선택기를 열지 못했습니다.")
        }
    }

    @ActivityCallback
    fun onPickGameResult(invoke: Invoke, result: ActivityResult) {
        if (result.resultCode != Activity.RESULT_OK || result.data?.data == null) {
            invoke.resolve(JSObject().apply { put("cancelled", true) })
            return
        }
        val uri = result.data!!.data!!
        val stagingRoot = pendingStagingRoot ?: File(activity.filesDir, "nll-staging").absolutePath
        Thread {
            var stageDir: File? = null
            try {
                val rawName = queryDisplayName(uri) ?: "game.html"
                val cleanName = rawName.substringAfterLast('/').substringAfterLast('\\').ifBlank { "game.html" }
                val lower = cleanName.lowercase()

                val rootDir = File(stagingRoot)
                rootDir.mkdirs()
                val dir = File(rootDir, "stage-" + UUID.randomUUID().toString())
                dir.mkdirs()
                stageDir = dir

                val isZip = lower.endsWith(".zip") || looksLikeZip(uri)
                val candidates: List<String>
                val kind: String
                if (isZip) {
                    kind = "zip"
                    candidates = extractZipSafely(uri, dir)
                    if (candidates.isEmpty()) {
                        throw IllegalArgumentException("ZIP 파일 안에 실행 가능한 .html 게임 파일이 없습니다.")
                    }
                } else if (lower.endsWith(".html") || lower.endsWith(".htm")) {
                    kind = "html"
                    val destFile = File(dir, cleanName)
                    copyStreamLimited(uri, destFile, 512L * 1024L * 1024L)
                    candidates = listOf(cleanName)
                } else {
                    throw IllegalArgumentException(".html, .htm 또는 게임 폴더 .zip 파일만 지원합니다: $cleanName")
                }

                val suggestedName = cleanName
                    .replace(Regex("\\.(zip|html|htm)$", RegexOption.IGNORE_CASE), "")
                    .ifBlank { "새 게임" }

                val out = JSObject().apply {
                    put("cancelled", false)
                    put("kind", kind)
                    put("stagingDir", dir.absolutePath)
                    put("htmlCandidates", JSArray.from(candidates.toTypedArray()))
                    put("suggestedName", suggestedName)
                }
                invoke.resolve(out)
            } catch (ex: Exception) {
                try {
                    stageDir?.deleteRecursively()
                } catch (_: Exception) {}
                invoke.reject(ex.message ?: "게임 파일 가져오기에 실패했습니다.")
            }
        }.start()
    }

    @Command
    fun pickTextFile(invoke: Invoke) {
        try {
            val args = invoke.parseArgs(PickTextArgs::class.java)
            pendingMaxBytes = args.maxBytes.coerceIn(1024L, 268_435_456L)
            val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = "*/*"
                putExtra(Intent.EXTRA_MIME_TYPES, arrayOf("application/json", "text/plain", "application/octet-stream"))
            }
            startActivityForResult(invoke, intent, "onPickTextResult")
        } catch (ex: Exception) {
            invoke.reject(ex.message ?: "파일 선택기를 열지 못했습니다.")
        }
    }

    @ActivityCallback
    fun onPickTextResult(invoke: Invoke, result: ActivityResult) {
        if (result.resultCode != Activity.RESULT_OK || result.data?.data == null) {
            invoke.resolve(JSObject().apply { put("cancelled", true) })
            return
        }
        val uri = result.data!!.data!!
        val maxBytes = pendingMaxBytes
        Thread {
            try {
                val name = queryDisplayName(uri) ?: "backup.json"
                val bytes = readStreamBytesLimited(uri, maxBytes)
                val out = JSObject().apply {
                    put("cancelled", false)
                    put("name", name)
                    put("text", String(bytes, Charsets.UTF_8))
                }
                invoke.resolve(out)
            } catch (ex: Exception) {
                invoke.reject(ex.message ?: "텍스트 파일을 읽지 못했습니다.")
            }
        }.start()
    }

    @Command
    fun saveTextFile(invoke: Invoke) {
        try {
            val args = invoke.parseArgs(SaveTextArgs::class.java)
            val src = args.sourcePath?.takeIf { it.isNotBlank() }
                ?: throw IllegalArgumentException("저장할 임시 파일 경로가 비어 있습니다.")
            pendingSaveSourcePath = src

            val intent = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = args.mimeType?.takeIf { it.isNotBlank() } ?: "application/json"
                putExtra(Intent.EXTRA_TITLE, args.fileName ?: "nll-backup.json")
            }
            startActivityForResult(invoke, intent, "onSaveTextResult")
        } catch (ex: Exception) {
            invoke.reject(ex.message ?: "파일 저장 창을 열지 못했습니다.")
        }
    }

    @ActivityCallback
    fun onSaveTextResult(invoke: Invoke, result: ActivityResult) {
        val srcPath = pendingSaveSourcePath
        pendingSaveSourcePath = null
        if (result.resultCode != Activity.RESULT_OK || result.data?.data == null) {
            if (srcPath != null) try { File(srcPath).delete() } catch (_: Exception) {}
            invoke.resolve(JSObject().apply { put("cancelled", true) })
            return
        }
        val uri = result.data!!.data!!
        Thread {
            try {
                if (srcPath.isNullOrBlank()) throw IllegalStateException("저장할 원본 파일이 없습니다.")
                val srcFile = File(srcPath)
                activity.contentResolver.openOutputStream(uri)?.use { out ->
                    FileInputStream(srcFile).use { input ->
                        input.copyTo(out, 65_536)
                    }
                    out.flush()
                } ?: throw IllegalStateException("선택한 저장 위치를 열지 못했습니다.")
                val displayName = queryDisplayName(uri) ?: "nll-backup.json"
                try { srcFile.delete() } catch (_: Exception) {}
                invoke.resolve(JSObject().apply {
                    put("cancelled", false)
                    put("name", displayName)
                })
            } catch (ex: Exception) {
                if (srcPath != null) try { File(srcPath).delete() } catch (_: Exception) {}
                invoke.reject(ex.message ?: "백업 파일 저장에 실패했습니다.")
            }
        }.start()
    }

    @Command
    fun pickBinaryFile(invoke: Invoke) {
        try {
            val args = invoke.parseArgs(PickBinaryArgs::class.java)
            pendingMaxBytes = args.maxBytes.coerceIn(1024L, 16_777_216L)
            val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = "image/*"
            }
            startActivityForResult(invoke, intent, "onPickBinaryResult")
        } catch (ex: Exception) {
            invoke.reject(ex.message ?: "이미지 선택기를 열지 못했습니다.")
        }
    }

    @ActivityCallback
    fun onPickBinaryResult(invoke: Invoke, result: ActivityResult) {
        if (result.resultCode != Activity.RESULT_OK || result.data?.data == null) {
            invoke.resolve(JSObject().apply { put("cancelled", true) })
            return
        }
        val uri = result.data!!.data!!
        val maxBytes = pendingMaxBytes
        Thread {
            try {
                val name = queryDisplayName(uri) ?: "icon.png"
                val ext = name.substringAfterLast('.', "png").lowercase()
                val bytes = readStreamBytesLimited(uri, maxBytes)
                invoke.resolve(JSObject().apply {
                    put("cancelled", false)
                    put("name", name)
                    put("ext", ext)
                    put("base64", Base64.encodeToString(bytes, Base64.NO_WRAP))
                })
            } catch (ex: Exception) {
                invoke.reject(ex.message ?: "이미지 파일을 읽지 못했습니다.")
            }
        }.start()
    }

    @Command
    fun fetchText(invoke: Invoke) {
        val args = invoke.parseArgs(FetchTextArgs::class.java)
        val rawUrl = args.url?.takeIf { it.isNotBlank() }
        if (rawUrl == null) {
            invoke.reject("요청 URL이 비어 있습니다.")
            return
        }
        val maxBytes = args.maxBytes.coerceIn(1024L, 2_097_152L)
        Thread {
            try {
                val conn = openAllowedConnection(rawUrl, 8_000, 15_000)
                try {
                    val code = conn.responseCode
                    if (code !in 200..299) {
                        throw IllegalStateException("릴리스 확인 응답 오류 (HTTP $code)")
                    }
                    val bytes = readBoundedBytes(conn.inputStream, maxBytes)
                    invoke.resolve(JSObject().apply { put("text", String(bytes, Charsets.UTF_8)) })
                } finally {
                    conn.disconnect()
                }
            } catch (ex: Exception) {
                invoke.reject(ex.message ?: "릴리스 확인 연결에 실패했습니다.")
            }
        }.start()
    }

    @Command
    fun downloadFile(invoke: Invoke) {
        val args = invoke.parseArgs(DownloadFileArgs::class.java)
        val rawUrl = args.url?.takeIf { it.isNotBlank() }
        val destPath = args.destPath?.takeIf { it.isNotBlank() }
        if (rawUrl == null || destPath == null) {
            invoke.reject("다운로드 URL 또는 저장 경로가 비어 있습니다.")
            return
        }
        val maxBytes = args.maxBytes.coerceIn(1024L, 536_870_912L)
        Thread {
            val destFile = File(destPath)
            destFile.parentFile?.mkdirs()
            if (destFile.exists()) destFile.delete()
            try {
                val conn = openAllowedConnection(rawUrl, 8_000, 180_000)
                try {
                    val code = conn.responseCode
                    if (code !in 200..299) {
                        throw IllegalStateException("업데이트 파일 다운로드 응답 오류 (HTTP $code)")
                    }
                    val total = conn.contentLengthLong.coerceAtLeast(0L)
                    if (total > maxBytes) {
                        throw IllegalStateException("업데이트 파일 크기가 허용 범위를 초과했습니다.")
                    }
                    var downloaded = 0L
                    var lastPercent = -1
                    val buf = ByteArray(65_536)
                    conn.inputStream.use { input ->
                        FileOutputStream(destFile).use { out ->
                            while (true) {
                                val n = input.read(buf)
                                if (n <= 0) break
                                downloaded += n
                                if (downloaded > maxBytes) {
                                    throw IllegalStateException("업데이트 파일 크기가 허용 한도를 초과했습니다.")
                                }
                                out.write(buf, 0, n)
                                val pct = if (total > 0L) ((downloaded * 100L) / total).toInt().coerceIn(0, 100) else 0
                                if (pct != lastPercent) {
                                    lastPercent = pct
                                    emitDownloadProgress(downloaded, total, pct)
                                }
                            }
                            out.fd.sync()
                        }
                    }
                    emitDownloadProgress(downloaded, if (total > 0L) total else downloaded, 100)
                    invoke.resolve(JSObject().apply {
                        put("path", destFile.absolutePath)
                        put("size", downloaded)
                    })
                } finally {
                    conn.disconnect()
                }
            } catch (ex: Exception) {
                try { destFile.delete() } catch (_: Exception) {}
                invoke.reject(ex.message ?: "업데이트 다운로드에 실패했습니다.")
            }
        }.start()
    }

    @Command
    fun ensureInstallPermission(invoke: Invoke) {
        try {
            if (activity.packageManager.canRequestPackageInstalls()) {
                invoke.resolve(JSObject().apply { put("granted", true) })
                return
            }
            val settings = Intent(
                Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                Uri.parse("package:${activity.packageName}")
            )
            startActivityForResult(invoke, settings, "onInstallPermissionResult")
        } catch (ex: Exception) {
            invoke.reject(ex.message ?: "앱 설치 권한 설정을 열지 못했습니다.")
        }
    }

    @ActivityCallback
    fun onInstallPermissionResult(invoke: Invoke, result: ActivityResult) {
        // Settings may return RESULT_CANCELED even when the switch was enabled.
        try {
            val granted = activity.packageManager.canRequestPackageInstalls()
            invoke.resolve(JSObject().apply { put("granted", granted) })
        } catch (ex: Exception) {
            invoke.reject(ex.message ?: "앱 설치 권한을 확인하지 못했습니다.")
        }
    }

    @Command
    fun installApk(invoke: Invoke) {
        val args = invoke.parseArgs(InstallApkArgs::class.java)
        val path = args.apkPath?.takeIf { it.isNotBlank() }
        if (path == null) {
            invoke.reject("설치할 APK 경로가 비어 있습니다.")
            return
        }
        val file = File(path)
        if (!file.isFile) {
            invoke.reject("검증된 APK 파일이 존재하지 않습니다.")
            return
        }
        try {
            // Permission may have been revoked during download.
            if (!activity.packageManager.canRequestPackageInstalls()) {
                invoke.resolve(JSObject().apply {
                    put("started", false)
                    put("needsPermission", true)
                })
                return
            }

            val apkUri = FileProvider.getUriForFile(activity, "${activity.packageName}.nllfileprovider", file)
            val installIntent = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(apkUri, "application/vnd.android.package-archive")
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            activity.startActivity(installIntent)
            invoke.resolve(JSObject().apply {
                put("started", true)
                put("needsPermission", false)
            })
        } catch (ex: Exception) {
            invoke.reject(ex.message ?: "APK 설치 창을 열지 못했습니다.")
        }
    }

    private fun emitDownloadProgress(downloaded: Long, total: Long, percent: Int) {
        val wv = webViewRef ?: return
        wv.post {
            wv.evaluateJavascript(
                "window.dispatchEvent(new CustomEvent('nll-android-download-progress',{detail:{downloaded:$downloaded,total:$total,percent:$percent}}));",
                null
            )
        }
    }

    private fun openAllowedConnection(rawUrl: String, connectTimeoutMs: Int, readTimeoutMs: Int): HttpURLConnection {
        var current = rawUrl.trim()
        for (hop in 0..6) {
            val parsed = URL(current)
            validateAllowedUrl(parsed)
            val conn = (parsed.openConnection() as HttpURLConnection).apply {
                instanceFollowRedirects = false
                connectTimeout = connectTimeoutMs
                readTimeout = readTimeoutMs
                setRequestProperty("User-Agent", "nll-launcher-android")
            }
            val status = conn.responseCode
            if (status in listOf(301, 302, 303, 307, 308)) {
                val location = conn.getHeaderField("Location")
                conn.disconnect()
                if (location.isNullOrBlank()) {
                    throw IllegalStateException("리다이렉트 위치가 비어 있습니다.")
                }
                current = URL(parsed, location).toString()
                continue
            }
            return conn
        }
        throw IllegalStateException("리다이렉트 횟수 제한을 초과했습니다.")
    }

    private fun validateAllowedUrl(url: URL) {
        if (!url.protocol.equals("https", ignoreCase = true)) {
            throw SecurityException("업데이트 URL은 HTTPS만 허용됩니다.")
        }
        val host = url.host.lowercase()
        if (host == "github.com") {
            if (!url.path.startsWith("/mythmiracle/nll/releases/")) {
                throw SecurityException("허용된 저장소의 GitHub Releases 경로가 아닙니다.")
            }
            return
        }
        val allowed = setOf(
            "objects.githubusercontent.com",
            "release-assets.githubusercontent.com",
            "github-releases.githubusercontent.com"
        )
        if (!allowed.contains(host)) {
            throw SecurityException("허용되지 않은 다운로드 호스트입니다: $host")
        }
    }

    private fun queryDisplayName(uri: Uri): String? {
        activity.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
            if (c.moveToFirst()) {
                val idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (idx >= 0) return c.getString(idx)
            }
        }
        return uri.lastPathSegment
    }

    private fun looksLikeZip(uri: Uri): Boolean {
        activity.contentResolver.openInputStream(uri)?.use { input ->
            val hdr = ByteArray(4)
            val n = input.read(hdr)
            return n >= 4 && hdr[0] == 0x50.toByte() && hdr[1] == 0x4B.toByte()
        }
        return false
    }

    private fun copyStreamLimited(uri: Uri, dest: File, maxBytes: Long) {
        val buf = ByteArray(65_536)
        var written = 0L
        activity.contentResolver.openInputStream(uri)?.use { input ->
            FileOutputStream(dest).use { out ->
                while (true) {
                    val n = input.read(buf)
                    if (n <= 0) break
                    written += n
                    if (written > maxBytes) {
                        throw IllegalArgumentException("파일 크기가 최대 허용 용량을 초과했습니다.")
                    }
                    out.write(buf, 0, n)
                }
            }
        } ?: throw IllegalStateException("선택한 파일을 열지 못했습니다.")
    }

    private fun readStreamBytesLimited(uri: Uri, maxBytes: Long): ByteArray {
        activity.contentResolver.openInputStream(uri)?.use { input ->
            return readBoundedBytes(input, maxBytes)
        } ?: throw IllegalStateException("선택한 파일을 열지 못했습니다.")
    }

    private fun readBoundedBytes(input: InputStream, maxBytes: Long): ByteArray {
        val out = ByteArrayOutputStream()
        val buf = ByteArray(32_768)
        var total = 0L
        while (true) {
            val n = input.read(buf)
            if (n <= 0) break
            total += n
            if (total > maxBytes) {
                throw IllegalArgumentException("파일 크기가 최대 허용 크기를 초과했습니다.")
            }
            out.write(buf, 0, n)
        }
        return out.toByteArray()
    }

    private fun extractZipSafely(uri: Uri, destDir: File): List<String> {
        val canonicalRoot = destDir.canonicalPath
        val candidates = mutableListOf<String>()
        var entryCount = 0
        var totalUnzipped = 0L
        val maxEntries = 10_000
        val maxTotalBytes = 1024L * 1024L * 1024L
        val buf = ByteArray(65_536)

        activity.contentResolver.openInputStream(uri)?.use { raw ->
            ZipInputStream(BufferedInputStream(raw)).use { zis ->
                while (true) {
                    val entry = zis.nextEntry ?: break
                    try {
                        val rel = entry.name.replace('\\', '/').trimStart('/')
                        if (rel.isBlank() || rel.startsWith("__MACOSX/") || rel.endsWith("/.DS_Store") || rel == ".DS_Store") {
                            continue
                        }
                        if (entry.isDirectory) {
                            continue
                        }
                        entryCount++
                        if (entryCount > maxEntries) {
                            throw IllegalArgumentException("ZIP 내 파일 수가 최대 허용 개수(10,000개)를 초과했습니다.")
                        }
                        val outFile = File(destDir, rel)
                        val canonicalOut = outFile.canonicalPath
                        if (!canonicalOut.startsWith(canonicalRoot + File.separator)) {
                            throw SecurityException("안전하지 않은 ZIP 경로입니다: $rel")
                        }
                        outFile.parentFile?.mkdirs()
                        FileOutputStream(outFile).use { fos ->
                            while (true) {
                                val n = zis.read(buf)
                                if (n <= 0) break
                                totalUnzipped += n
                                if (totalUnzipped > maxTotalBytes) {
                                    throw IllegalArgumentException("ZIP 압축 해제 용량이 1 GiB 제한을 초과했습니다.")
                                }
                                fos.write(buf, 0, n)
                            }
                        }
                        val lowerRel = rel.lowercase()
                        if (lowerRel.endsWith(".html") || lowerRel.endsWith(".htm")) {
                            candidates.add(rel)
                        }
                    } finally {
                        zis.closeEntry()
                    }
                }
            }
        } ?: throw IllegalStateException("선택한 ZIP 파일을 열지 못했습니다.")

        // ZIP 루트가 단일 래핑 폴더만 포함해도 상대 경로 그대로 유지해 리소스 참조 보존
        return candidates.sortedWith(
            compareBy<String>(
                { !(it.equals("index.html", ignoreCase = true) || it.equals("index.htm", ignoreCase = true)) },
                { !(it.substringAfterLast('/').equals("index.html", ignoreCase = true) || it.substringAfterLast('/').equals("index.htm", ignoreCase = true)) },
                { it.count { ch -> ch == '/' } },
                { it.lowercase() }
            )
        )
    }
}
