package org.ioquake.ioquake3rs

import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.view.WindowManager
import org.libsdl.app.SDLActivity

class QuakeGameActivity : SDLActivity() {

    override fun onCreate(savedInstanceState: Bundle?) {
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

        fun createIntent(context: Context, engineArgs: Array<String>): Intent =
            Intent(context, QuakeGameActivity::class.java).apply {
                putExtra(EXTRA_ENGINE_ARGS, engineArgs)
            }
    }
}
