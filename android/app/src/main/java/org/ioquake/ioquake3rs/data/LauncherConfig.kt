package org.ioquake.ioquake3rs.data

import android.content.Context
import java.util.Locale

enum class QuickLaunchMode(val label: String, val subtitle: String) {
    MAIN_MENU("Main Menu", "Boot straight into the Quake III Arena menu"),
    SKIRMISH_Q3DM17("Quick Skirmish: Q3DM17 + 4 Bots", "The Longest Yard FFA with 4 bots"),
    DUEL_Q3DM6("Quick Duel: Q3DM6 + 1 Bot", "The Camping Grounds 1v1 arena"),
    CONNECT_SERVER("Connect to Server", "Join your configured host:port immediately"),
}

data class LauncherConfig(
    val playerName: String = "UnnamedPlayer",
    val fov: Int = 100,
    val maxFps: Int = 120,
    val renderer: String = "opengl1",
    val graphicsPreset: String = "balanced",
    val resolutionScale: Int = 100,
    val drawFps: Boolean = true,
    val drawCrosshairNames: Boolean = true,
    val simpleItems: Boolean = false,
    val botNoChat: Boolean = false,
    val touchControls: Boolean = true,
    val musicVolume: Float = 0.25f,
    val fsGame: String = "",
    val connectServer: String = "",
    val extraArgs: String = "",
) {
    fun buildEngineArgs(
        baseDirPath: String,
        quickLaunch: QuickLaunchMode = QuickLaunchMode.MAIN_MENU,
    ): Array<String> {
        val args = mutableListOf<String>()

        args += "--basedir"
        args += baseDirPath

        val trimmedMod = fsGame.trim()
        if (trimmedMod.isNotEmpty() && !trimmedMod.equals("baseq3", ignoreCase = true)) {
            args += "+set"
            args += "fs_game"
            args += trimmedMod
        }

        val safeName = playerName.trim().ifEmpty { "UnnamedPlayer" }
        args += listOf("+set", "name", safeName)
        args += listOf("+set", "cg_fov", fov.coerceIn(90, 130).toString())
        args += listOf("+set", "com_maxfps", maxFps.coerceAtLeast(0).toString())
        args += listOf("+set", "cg_drawFPS", if (drawFps) "1" else "0")
        args += listOf("+set", "cg_drawCrosshairNames", if (drawCrosshairNames) "1" else "0")
        args += listOf("+set", "cg_simpleItems", if (simpleItems) "1" else "0")
        args += listOf("+set", "bot_nochat", if (botNoChat) "1" else "0")

        val picmip = when (graphicsPreset) {
            "competitive" -> "3"
            "high" -> "0"
            else -> "1"
        }
        args += listOf("+set", "r_picmip", picmip)
        args += listOf("+set", "cl_renderer", renderer)
        args += listOf(
            "+set",
            "s_musicvolume",
            String.format(Locale.US, "%.2f", musicVolume.coerceIn(0f, 1f)),
        )
        args += listOf("+set", "in_touch", if (touchControls) "1" else "0")
        if (resolutionScale != 100) {
            args += listOf("+set", "r_scale", resolutionScale.coerceIn(50, 100).toString())
        }

        when (quickLaunch) {
            QuickLaunchMode.MAIN_MENU -> Unit
            QuickLaunchMode.SKIRMISH_Q3DM17 -> {
                args += listOf("--map", "q3dm17", "--bots", "4")
            }
            QuickLaunchMode.DUEL_Q3DM6 -> {
                args += listOf("--map", "q3dm6", "--bots", "1")
            }
            QuickLaunchMode.CONNECT_SERVER -> {
                val target = connectServer.trim()
                if (target.isNotEmpty()) {
                    args += listOf("--connect", target)
                }
            }
        }

        val parsedExtra = tokenizeArgs(extraArgs)
        args += parsedExtra

        return args.toTypedArray()
    }

    companion object {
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
        playerName = prefs.getString(KEY_PLAYER_NAME, "UnnamedPlayer") ?: "UnnamedPlayer",
        fov = prefs.getInt(KEY_FOV, 100).coerceIn(90, 130),
        maxFps = prefs.getInt(KEY_MAX_FPS, 120),
        renderer = prefs.getString(KEY_RENDERER, "opengl1") ?: "opengl1",
        graphicsPreset = prefs.getString(KEY_GRAPHICS_PRESET, "balanced") ?: "balanced",
        resolutionScale = prefs.getInt(KEY_RESOLUTION_SCALE, 100),
        drawFps = prefs.getBoolean(KEY_DRAW_FPS, true),
        drawCrosshairNames = prefs.getBoolean(KEY_DRAW_CROSSHAIR_NAMES, true),
        simpleItems = prefs.getBoolean(KEY_SIMPLE_ITEMS, false),
        botNoChat = prefs.getBoolean(KEY_BOT_NO_CHAT, false),
        touchControls = prefs.getBoolean(KEY_TOUCH_CONTROLS, true),
        musicVolume = prefs.getFloat(KEY_MUSIC_VOLUME, 0.25f).coerceIn(0f, 1f),
        fsGame = prefs.getString(KEY_FS_GAME, "") ?: "",
        connectServer = prefs.getString(KEY_CONNECT_SERVER, "") ?: "",
        extraArgs = prefs.getString(KEY_EXTRA_ARGS, "") ?: "",
    )

    fun save(config: LauncherConfig) {
        prefs.edit()
            .putString(KEY_PLAYER_NAME, config.playerName)
            .putInt(KEY_FOV, config.fov.coerceIn(90, 130))
            .putInt(KEY_MAX_FPS, config.maxFps)
            .putString(KEY_RENDERER, config.renderer)
            .putString(KEY_GRAPHICS_PRESET, config.graphicsPreset)
            .putInt(KEY_RESOLUTION_SCALE, config.resolutionScale)
            .putBoolean(KEY_DRAW_FPS, config.drawFps)
            .putBoolean(KEY_DRAW_CROSSHAIR_NAMES, config.drawCrosshairNames)
            .putBoolean(KEY_SIMPLE_ITEMS, config.simpleItems)
            .putBoolean(KEY_BOT_NO_CHAT, config.botNoChat)
            .putBoolean(KEY_TOUCH_CONTROLS, config.touchControls)
            .putFloat(KEY_MUSIC_VOLUME, config.musicVolume.coerceIn(0f, 1f))
            .putString(KEY_FS_GAME, config.fsGame)
            .putString(KEY_CONNECT_SERVER, config.connectServer)
            .putString(KEY_EXTRA_ARGS, config.extraArgs)
            .apply()
    }

    private companion object {
        const val PREFS_NAME = "ioquake3rs_launcher_prefs"
        const val KEY_PLAYER_NAME = "player_name"
        const val KEY_FOV = "fov"
        const val KEY_MAX_FPS = "max_fps"
        const val KEY_RENDERER = "renderer"
        const val KEY_GRAPHICS_PRESET = "graphics_preset"
        const val KEY_RESOLUTION_SCALE = "resolution_scale"
        const val KEY_DRAW_FPS = "draw_fps"
        const val KEY_DRAW_CROSSHAIR_NAMES = "draw_crosshair_names"
        const val KEY_SIMPLE_ITEMS = "simple_items"
        const val KEY_BOT_NO_CHAT = "bot_nochat"
        const val KEY_TOUCH_CONTROLS = "touch_controls"
        const val KEY_MUSIC_VOLUME = "music_volume"
        const val KEY_FS_GAME = "fs_game"
        const val KEY_CONNECT_SERVER = "connect_server"
        const val KEY_EXTRA_ARGS = "extra_args"
    }
}
