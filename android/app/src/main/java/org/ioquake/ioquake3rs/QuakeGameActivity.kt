package org.ioquake.ioquake3rs

import android.content.Context
import android.content.Intent
import android.graphics.Matrix
import android.os.Bundle
import android.system.Os
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.RelativeLayout
import org.libsdl.app.SDLActivity
import org.libsdl.app.SDLSurface

class QuakeGameActivity : SDLActivity() {

    override fun onCreate(savedInstanceState: Bundle?) {
        // On Android, SurfaceHolder.setFixedSize() handles both custom resolutions and
        // true hardware 4:3 stretched output via SurfaceFlinger without double-stretching FOV.
        runCatching { Os.unsetenv("IOQ3_ASPECT_STRETCH") }
        val isTablet = resources.configuration.smallestScreenWidthDp >= 600
        runCatching { Os.setenv("IOQ3_IS_TABLET", if (isTablet) "1" else "0", true) }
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

    override fun createSDLSurface(context: Context): SDLSurface {
        val targetW = intent?.getIntExtra(EXTRA_RES_WIDTH, 0) ?: 0
        val targetH = intent?.getIntExtra(EXTRA_RES_HEIGHT, 0) ?: 0
        if (targetW <= 0 || targetH <= 0) {
            return super.createSDLSurface(context)
        }
        return object : SDLSurface(context) {
            private val scaleMatrix = Matrix()

            override fun onTouch(v: View, event: MotionEvent): Boolean {
                val viewW = v.width
                val viewH = v.height
                if (viewW > 0 && viewH > 0 && (viewW != targetW || viewH != targetH)) {
                    // SDLSurface divides raw view touch coordinates by the fixed surface buffer
                    // dimensions (mWidth/mHeight). Scale all pointers from full-screen view space
                    // into fixed-buffer space so normalized [0..1] touch coordinates span the
                    // entire display accurately for all simultaneous fingers.
                    val copy = MotionEvent.obtain(event)
                    scaleMatrix.setScale(
                        targetW.toFloat() / viewW.toFloat(),
                        targetH.toFloat() / viewH.toFloat(),
                    )
                    copy.transform(scaleMatrix)
                    return try {
                        super.onTouch(v, copy)
                    } finally {
                        copy.recycle()
                    }
                }
                return super.onTouch(v, event)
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
