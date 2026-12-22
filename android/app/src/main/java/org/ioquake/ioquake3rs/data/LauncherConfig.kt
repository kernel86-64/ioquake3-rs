package org.ioquake.ioquake3rs.data

import android.content.Context
import java.util.Locale

data class ResolutionPreset(
    val label: String,
    val width: Int,
    val height: Int,
    val stretch43: Boolean = false,
)

data class LauncherConfig(
    val launchArgs: String = "",
    val resIndex: Int = 0,
    val maxFps: Int = 60,
    val fov: Int = 95,
    val gamma: Float = 1.15f,
    val picmip: Int = 0,
    val simpleItems: Boolean = false,
    val vertexLight: Boolean = false,
    val dynamicLight: Boolean = true,
    val fastSky: Boolean = false,
    val marks: Boolean = true,
    val drawFps: Boolean = true,
    val perfOverlay: Boolean = false,
    val fsGame: String = "",
) {
    fun buildEngineArgs(baseDirPath: String): Array<String> {
        val args = mutableListOf<String>()

        args += "--basedir"
        args += baseDirPath

        val trimmedMod = fsGame.trim()
        if (trimmedMod.isNotEmpty() && !trimmedMod.equals("baseq3", ignoreCase = true)) {
            args += listOf("+set", "fs_game", trimmedMod)
        }

        args += listOf("+set", "cg_fov", fov.coerceIn(65, 125).toString())
        args += listOf("+set", "com_maxfps", maxFps.coerceIn(0, 1000).toString())
        args += listOf("+set", "r_gamma", String.format(Locale.US, "%.2f", gamma.coerceIn(0.8f, 2.0f)))
        args += listOf("+set", "r_picmip", picmip.coerceIn(0, 10).toString())
        args += listOf("+set", "cg_simpleItems", if (simpleItems) "1" else "0")
        args += listOf("+set", "r_vertexLight", if (vertexLight) "1" else "0")
        args += listOf("+set", "r_dynamiclight", if (dynamicLight) "1" else "0")
        args += listOf("+set", "r_fastsky", if (fastSky) "1" else "0")
        args += listOf("+set", "cg_marks", if (marks) "1" else "0")
        args += listOf("+set", "cg_drawFPS", if (drawFps) "1" else "0")
        args += listOf("+set", "r_perfOverlay", if (perfOverlay) "1" else "0")

        val parsedLaunch = tokenizeArgs(launchArgs)
        args += parsedLaunch

        return args.toTypedArray()
    }

    companion object {
        fun resolutionOptions(context: Context): List<ResolutionPreset> {
            val dm = context.resources.displayMetrics
            val natW = maxOf(dm.widthPixels, dm.heightPixels)
            val natH = minOf(dm.widthPixels, dm.heightPixels)
            val isTablet = context.resources.configuration.smallestScreenWidthDp >= 600
            return if (isTablet) {
                listOf(
                    ResolutionPreset("${natW}x${natH} (Native)", natW, natH, false),
                    ResolutionPreset("1600x1200 (4:3)", 1600, 1200, false),
                    ResolutionPreset("1440x1080 (4:3)", 1440, 1080, false),
                    ResolutionPreset("1280x960 (4:3)", 1280, 960, false),
                    ResolutionPreset("1024x768 (4:3)", 1024, 768, false),
                    ResolutionPreset("800x600 (4:3)", 800, 600, false),
                    ResolutionPreset("640x480 (4:3)", 640, 480, false),
                )
            } else {
                listOf(
                    ResolutionPreset("${natW}x${natH} (Native)", natW, natH, false),
                    ResolutionPreset("1280x720 (16:9)", 1280, 720, false),
                    ResolutionPreset("960x540 (16:9)", 960, 540, false),
                    ResolutionPreset("1024x768 (4:3 Stretch)", 1024, 768, true),
                    ResolutionPreset("800x600 (4:3 Stretch)", 800, 600, true),
                    ResolutionPreset("640x480 (4:3 Stretch)", 640, 480, true),
                )
            }
        }

        fun selectedResolution(context: Context, index: Int): ResolutionPreset {
            val opts = resolutionOptions(context)
            return opts.getOrElse(index) { opts.first() }
        }

        fun tokenizeArgs(raw: String): List<String> {
            if (raw.isBlank()) return emptyList()
            val tokens = mutableListOf<String>()
            val current = StringBuilder()
            var inQuotes = false
            var quoteChar = '"'

            for (ch in raw) {
                when {
                    inQuotes -> {
                        if (ch == quoteChar) {
                            inQuotes = false
                        } else {
                            current.append(ch)
                        }
                    }
                    ch == '"' || ch == '\'' -> {
                        inQuotes = true
                        quoteChar = ch
                    }
                    ch.isWhitespace() -> {
                        if (current.isNotEmpty()) {
                            tokens += current.toString()
                            current.clear()
                        }
                    }
                    else -> current.append(ch)
                }
            }
            if (current.isNotEmpty()) {
                tokens += current.toString()
            }
            return tokens
        }
    }
}

class LauncherConfigStore(context: Context) {
    private val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    fun load(): LauncherConfig = LauncherConfig(
        launchArgs = prefs.getString(KEY_LAUNCH_ARGS, "") ?: "",
        resIndex = prefs.getInt(KEY_RES_INDEX, 0).coerceAtLeast(0),
        maxFps = prefs.getInt(KEY_MAX_FPS, 60).coerceIn(0, 1000),
        fov = prefs.getInt(KEY_FOV, 95).coerceIn(65, 125),
        gamma = prefs.getFloat(KEY_GAMMA, 1.15f).coerceIn(0.8f, 2.0f),
        picmip = prefs.getInt(KEY_PICMIP, 0).coerceIn(0, 10),
        simpleItems = prefs.getBoolean(KEY_SIMPLE_ITEMS, false),
        vertexLight = prefs.getBoolean(KEY_VERTEX_LIGHT, false),
        dynamicLight = prefs.getBoolean(KEY_DYNAMIC_LIGHT, true),
        fastSky = prefs.getBoolean(KEY_FAST_SKY, false),
        marks = prefs.getBoolean(KEY_MARKS, true),
        drawFps = prefs.getBoolean(KEY_DRAW_FPS, true),
        perfOverlay = prefs.getBoolean(KEY_PERF_OVERLAY, false),
        fsGame = prefs.getString(KEY_FS_GAME, "") ?: "",
    )

    fun save(config: LauncherConfig) {
        prefs.edit()
            .putString(KEY_LAUNCH_ARGS, config.launchArgs)
            .putInt(KEY_RES_INDEX, config.resIndex.coerceAtLeast(0))
            .putInt(KEY_MAX_FPS, config.maxFps.coerceIn(0, 1000))
            .putInt(KEY_FOV, config.fov.coerceIn(65, 125))
            .putFloat(KEY_GAMMA, config.gamma.coerceIn(0.8f, 2.0f))
            .putInt(KEY_PICMIP, config.picmip.coerceIn(0, 10))
            .putBoolean(KEY_SIMPLE_ITEMS, config.simpleItems)
            .putBoolean(KEY_VERTEX_LIGHT, config.vertexLight)
            .putBoolean(KEY_DYNAMIC_LIGHT, config.dynamicLight)
            .putBoolean(KEY_FAST_SKY, config.fastSky)
            .putBoolean(KEY_MARKS, config.marks)
            .putBoolean(KEY_DRAW_FPS, config.drawFps)
            .putBoolean(KEY_PERF_OVERLAY, config.perfOverlay)
            .putString(KEY_FS_GAME, config.fsGame)
            .apply()
    }

    fun reset(): LauncherConfig {
        val defaults = LauncherConfig()
        save(defaults)
        return defaults
    }

    private companion object {
        const val PREFS_NAME = "ioquake3rs_launcher_prefs"
        const val KEY_LAUNCH_ARGS = "launch_args"
        const val KEY_RES_INDEX = "res_index"
        const val KEY_MAX_FPS = "max_fps"
        const val KEY_FOV = "fov"
        const val KEY_GAMMA = "gamma"
        const val KEY_PICMIP = "picmip"
        const val KEY_SIMPLE_ITEMS = "simple_items"
        const val KEY_VERTEX_LIGHT = "vertex_light"
        const val KEY_DYNAMIC_LIGHT = "dynamic_light"
        const val KEY_FAST_SKY = "fast_sky"
        const val KEY_MARKS = "marks"
        const val KEY_DRAW_FPS = "draw_fps"
        const val KEY_PERF_OVERLAY = "perf_overlay"
        const val KEY_FS_GAME = "fs_game"
    }
}
