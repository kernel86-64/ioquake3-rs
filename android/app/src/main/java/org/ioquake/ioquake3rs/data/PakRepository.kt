package org.ioquake.ioquake3rs.data

import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import androidx.documentfile.provider.DocumentFile
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File
import java.util.Locale

data class PakFileInfo(
    val name: String,
    val sizeBytes: Long,
    val present: Boolean,
)

data class ModInfo(
    val name: String,
    val pk3Count: Int,
    val totalSizeBytes: Long,
)

data class GameAssetsSnapshot(
    val gameRootPath: String,
    val baseq3Path: String,
    val corePaks: List<PakFileInfo>,
    val extraPaks: List<PakFileInfo>,
    val mods: List<ModInfo>,
    val totalPk3Count: Int,
    val totalSizeBytes: Long,
    val hasPak0: Boolean,
)

data class ImportResult(
    val importedCount: Int,
    val skippedCount: Int,
    val failedNames: List<String>,
)

class PakRepository(context: Context) {
    private val appContext = context.applicationContext

    val gameRootDir: File
        get() {
            val root = appContext.getExternalFilesDir(null) ?: appContext.filesDir
            if (!root.exists()) root.mkdirs()
            return root
        }

    val baseq3Dir: File
        get() {
            val dir = File(gameRootDir, "baseq3")
            if (!dir.exists()) dir.mkdirs()
            return dir
        }

    suspend fun scanAssets(): GameAssetsSnapshot = withContext(Dispatchers.IO) {
        val root = gameRootDir
        val baseDir = baseq3Dir
        val pk3Files = baseDir.listFiles()
            ?.filter { it.isFile && it.name.endsWith(".pk3", ignoreCase = true) }
            ?.sortedBy { it.name.lowercase(Locale.US) }
            .orEmpty()

        val byLowerName = pk3Files.associateBy { it.name.lowercase(Locale.US) }
        val coreNames = (0..8).map { "pak$it.pk3" }

        val corePaks = coreNames.map { pakName ->
            val match = byLowerName[pakName]
            PakFileInfo(
                name = pakName,
                sizeBytes = match?.length() ?: 0L,
                present = match != null && match.length() > 0L,
            )
        }

        val coreSet = coreNames.toSet()
        val extraPaks = pk3Files
            .filter { it.name.lowercase(Locale.US) !in coreSet }
            .map { file ->
                PakFileInfo(
                    name = file.name,
                    sizeBytes = file.length(),
                    present = true,
                )
            }

        val mods = root.listFiles()
            ?.filter { it.isDirectory && !it.name.equals("baseq3", ignoreCase = true) }
            ?.mapNotNull { modDir ->
                val modPk3s = modDir.listFiles()
                    ?.filter { it.isFile && it.name.endsWith(".pk3", ignoreCase = true) }
                    .orEmpty()
                if (modPk3s.isEmpty()) {
                    null
                } else {
                    ModInfo(
                        name = modDir.name,
                        pk3Count = modPk3s.size,
                        totalSizeBytes = modPk3s.sumOf { it.length() },
                    )
                }
            }
            ?.sortedBy { it.name.lowercase(Locale.US) }
            .orEmpty()

        GameAssetsSnapshot(
            gameRootPath = root.absolutePath,
            baseq3Path = baseDir.absolutePath,
            corePaks = corePaks,
            extraPaks = extraPaks,
            mods = mods,
            totalPk3Count = pk3Files.size,
            totalSizeBytes = pk3Files.sumOf { it.length() },
            hasPak0 = corePaks.firstOrNull()?.present == true,
        )
    }

    suspend fun importPk3Uris(context: Context, uris: List<Uri>): ImportResult =
        withContext(Dispatchers.IO) {
            val destDir = baseq3Dir
            var imported = 0
            var skipped = 0
            val failed = mutableListOf<String>()

            for (uri in uris) {
                val displayName = resolveDisplayName(context, uri)
                if (displayName == null || !displayName.endsWith(".pk3", ignoreCase = true)) {
                    skipped++
                    continue
                }
                val safeName = File(displayName).name
                val targetFile = File(destDir, safeName)
                val ok = copyUriToFile(context, uri, targetFile)
                if (ok) {
                    imported++
                } else {
                    failed += safeName
                }
            }

            ImportResult(
                importedCount = imported,
                skippedCount = skipped,
                failedNames = failed,
            )
        }

    suspend fun importFolderTree(context: Context, treeUri: Uri): ImportResult =
        withContext(Dispatchers.IO) {
            val rootDoc = DocumentFile.fromTreeUri(context, treeUri)
                ?: return@withContext ImportResult(0, 0, listOf("Selected folder inaccessible"))

            val destDir = baseq3Dir
            var imported = 0
            var skipped = 0
            val failed = mutableListOf<String>()

            val directPk3s = rootDoc.listFiles().filter {
                it.isFile && (it.name?.endsWith(".pk3", ignoreCase = true) == true)
            }
            val nestedBaseq3 = rootDoc.listFiles().firstOrNull {
                it.isDirectory && it.name.equals("baseq3", ignoreCase = true)
            }
            val sourceDocs = if (directPk3s.isNotEmpty()) {
                directPk3s
            } else {
                nestedBaseq3?.listFiles()?.filter {
                    it.isFile && (it.name?.endsWith(".pk3", ignoreCase = true) == true)
                }.orEmpty()
            }

            if (sourceDocs.isEmpty()) {
                return@withContext ImportResult(0, 0, emptyList())
            }

            for (doc in sourceDocs) {
                val name = doc.name
                if (name == null || !name.endsWith(".pk3", ignoreCase = true)) {
                    skipped++
                    continue
                }
                val safeName = File(name).name
                val targetFile = File(destDir, safeName)
                val ok = copyUriToFile(context, doc.uri, targetFile)
                if (ok) {
                    imported++
                } else {
                    failed += safeName
                }
            }

            ImportResult(
                importedCount = imported,
                skippedCount = skipped,
                failedNames = failed,
            )
        }

    suspend fun readConfig(fileName: String): String = withContext(Dispatchers.IO) {
        val file = File(baseq3Dir, sanitizeConfigFileName(fileName))
        if (!file.exists()) {
            ""
        } else {
            runCatching { file.readText() }.getOrDefault("")
        }
    }

    suspend fun writeConfig(fileName: String, content: String): Boolean =
        withContext(Dispatchers.IO) {
            val file = File(baseq3Dir, sanitizeConfigFileName(fileName))
            runCatching {
                file.parentFile?.mkdirs()
                file.writeText(content)
                true
            }.getOrDefault(false)
        }

    private fun sanitizeConfigFileName(fileName: String): String =
        when (fileName) {
            "autoexec.cfg" -> "autoexec.cfg"
            else -> "q3config.cfg"
        }

    private fun resolveDisplayName(context: Context, uri: Uri): String? {
        context.contentResolver.query(
            uri,
            arrayOf(OpenableColumns.DISPLAY_NAME),
            null,
            null,
            null,
        )?.use { cursor ->
            if (cursor.moveToFirst()) {
                val index = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (index >= 0) {
                    return cursor.getString(index)
                }
            }
        }
        return uri.lastPathSegment?.substringAfterLast('/')
    }

    private fun copyUriToFile(context: Context, uri: Uri, target: File): Boolean {
        val tempFile = File(target.parentFile, "${target.name}.tmp")
        return runCatching {
            context.contentResolver.openInputStream(uri)?.use { input ->
                tempFile.outputStream().use { output ->
                    input.copyTo(output, bufferSize = 64 * 1024)
                }
            } ?: return false

            if (target.exists()) {
                target.delete()
            }
            if (!tempFile.renameTo(target)) {
                tempFile.copyTo(target, overwrite = true)
                tempFile.delete()
            }
            true
        }.getOrElse {
            tempFile.delete()
            false
        }
    }
}

fun formatByteSize(bytes: Long): String {
    if (bytes <= 0L) return "0 B"
    val kb = 1024.0
    val mb = kb * 1024.0
    val gb = mb * 1024.0
    return when {
        bytes >= gb -> String.format(Locale.US, "%.2f GB", bytes / gb)
        bytes >= mb -> String.format(Locale.US, "%.1f MB", bytes / mb)
        bytes >= kb -> String.format(Locale.US, "%.0f KB", bytes / kb)
        else -> "$bytes B"
    }
}
