package org.ioquake.ioquake3rs

import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.system.Os
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.RelativeLayout
import org.libsdl.app.SDLActivity

class QuakeGameActivity : SDLActivity() {

    override fun onCreate(savedInstanceState: Bundle?) {
        // On Android, SurfaceHolder.setFixedSize() handles both custom resolutions and
        // true hardware 4:3 stretched output via SurfaceFlinger without double-stretching FOV.
        runCatching { Os.unsetenv("IOQ3_ASPECT_STRETCH") }
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)

        val targetW = intent?.getIntExtra(EXTRA_RES_WIDTH, 0) ?: 0
        val targetH = intent?.getIntExtra(EXTRA_RES_HEIGHT, 0) ?: 0
        if (targetW > 0 && targetH > 0) {
            mSurface?.let { surface ->
                // SDLActivity adds mSurface with default WRAP_CONTENT; force MATCH_PARENT
                // so SurfaceFlinger stretches the fixed-size EGL buffer across the full screen.
                surface.layoutParams = RelativeLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.MATCH_PARENT,
                )
                surface.holder.setFixedSize(targetW, targetH)
            }
        }
    }

    override fun getLibraries(): Array<String> = arrayOf(
        "SDL2",
        "main",
    )

    override fun getArguments(): Array<String> =
        intent?.getStringArrayExtra(EXTRA_ENGINE_ARGS) ?: emptyArray()

    companion object {
        const val EXTRA_ENGINE_ARGS = "org.ioquake.ioquake3rs.EXTRA_ENGINE_ARGS"
        const val EXTRA_RES_WIDTH = "org.ioquake.ioquake3rs.EXTRA_RES_WIDTH"
        const val EXTRA_RES_HEIGHT = "org.ioquake.ioquake3rs.EXTRA_RES_HEIGHT"

        fun createIntent(
            context: Context,
            engineArgs: Array<String>,
            resWidth: Int = 0,
            resHeight: Int = 0,
        ): Intent = Intent(context, QuakeGameActivity::class.java).apply {
            putExtra(EXTRA_ENGINE_ARGS, engineArgs)
            putExtra(EXTRA_RES_WIDTH, resWidth)
            putExtra(EXTRA_RES_HEIGHT, resHeight)
        }
    }
}
