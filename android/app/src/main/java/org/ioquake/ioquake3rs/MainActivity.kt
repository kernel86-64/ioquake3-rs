package org.ioquake.ioquake3rs

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import org.ioquake.ioquake3rs.ui.LauncherApp
import org.ioquake.ioquake3rs.ui.theme.Ioquake3ExpressiveTheme

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            Ioquake3ExpressiveTheme {
                LauncherApp()
            }
        }
    }
}
