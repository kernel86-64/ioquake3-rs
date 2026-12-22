package org.ioquake.ioquake3rs

import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.system.Os
import android.view.WindowManager
import org.libsdl.app.SDLActivity

class QuakeGameActivity : SDLActivity() {

    override fun onCreate(savedInstanceState: Bundle?) {
        val stretch43 = intent?.getBooleanExtra(EXTRA_STRETCH_43, false) == true
        runCatching {
            if (stretch43) {
                Os.setenv("IOQ3_ASPECT_STRETCH", "4:3", true)
            } else {
                Os.unsetenv("IOQ3_ASPECT_STRETCH")
            }
        }
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
    }

    override fun getLibraries(): Array<String> = arrayOf(
        "SDL2",
        "main",
    )

    override fun getArguments(): Array<String> =
        intent?.getStringArrayExtra(EXTRA_ENGINE_ARGS) ?: emptyArray()

    companion object {
        const val EXTRA_ENGINE_ARGS = "org.ioquake.ioquake3rs.EXTRA_ENGINE_ARGS"
        const val EXTRA_STRETCH_43 = "org.ioquake.ioquake3rs.EXTRA_STRETCH_43"

        fun createIntent(
            context: Context,
            engineArgs: Array<String>,
            stretch43: Boolean = false,
        ): Intent = Intent(context, QuakeGameActivity::class.java).apply {
            putExtra(EXTRA_ENGINE_ARGS, engineArgs)
            putExtra(EXTRA_STRETCH_43, stretch43)
        }
    }
}
