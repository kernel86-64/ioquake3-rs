package org.ioquake.ioquake3rs.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.MoreVert
import androidx.compose.material.icons.rounded.Refresh
import androidx.compose.material.icons.rounded.Save
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonGroup
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.FilledTonalIconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Slider
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import org.ioquake.ioquake3rs.data.LauncherConfig
import org.ioquake.ioquake3rs.data.PakRepository
import kotlin.math.roundToInt

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
fun ConfigScreen(
    config: LauncherConfig,
    pakRepository: PakRepository,
    scrollModifier: Modifier,
    onUpdateConfig: ((LauncherConfig) -> LauncherConfig) -> Unit,
    onShowMessage: (String) -> Unit,
) {
    val scope = rememberCoroutineScope()
    var activeConfigFile by rememberSaveable { mutableStateOf("q3config.cfg") }
    var editorText by remember { mutableStateOf("") }
    var isSaving by remember { mutableStateOf(false) }

    LaunchedEffect(activeConfigFile) {
        editorText = pakRepository.readConfig(activeConfigFile)
    }

    LazyColumn(
        modifier = Modifier
            .fillMaxSize()
            .then(scrollModifier),
        contentPadding = PaddingValues(
            start = 16.dp,
            end = 16.dp,
            top = 8.dp,
            bottom = 120.dp,
        ),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        // 1. M3 Expressive Segmented Toggle Rows
        item {
            Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
                Text(
                    text = "HUD, Gameplay & Input",
                    style = MaterialTheme.typography.titleLarge,
                    modifier = Modifier.padding(horizontal = 4.dp, vertical = 6.dp),
                )

                val topShape = RoundedCornerShape(
                    topStart = 24.dp,
                    topEnd = 24.dp,
                    bottomStart = 6.dp,
                    bottomEnd = 6.dp,
                )
                val middleShape = RoundedCornerShape(6.dp)
                val bottomShape = RoundedCornerShape(
                    topStart = 6.dp,
                    topEnd = 6.dp,
                    bottomStart = 24.dp,
                    bottomEnd = 24.dp,
                )

                ExpressiveToggleRow(
                    title = "Show FPS Counter",
                    subtitle = "cg_drawFPS",
                    checked = config.drawFps,
                    shape = topShape,
                    onCheckedChange = { checked ->
                        onUpdateConfig { it.copy(drawFps = checked) }
                    },
                )
                ExpressiveToggleRow(
                    title = "Crosshair Player Names",
                    subtitle = "cg_drawCrosshairNames",
                    checked = config.drawCrosshairNames,
                    shape = middleShape,
                    onCheckedChange = { checked ->
                        onUpdateConfig { it.copy(drawCrosshairNames = checked) }
                    },
                )
                ExpressiveToggleRow(
                    title = "Simple 2D Items",
                    subtitle = "cg_simpleItems — crisp icons for faster arena reads",
                    checked = config.simpleItems,
                    shape = middleShape,
                    onCheckedChange = { checked ->
                        onUpdateConfig { it.copy(simpleItems = checked) }
                    },
                )
                ExpressiveToggleRow(
                    title = "Mute Bot Chat",
                    subtitle = "bot_nochat — silence arena bot taunts",
                    checked = config.botNoChat,
                    shape = middleShape,
                    onCheckedChange = { checked ->
                        onUpdateConfig { it.copy(botNoChat = checked) }
                    },
                )
                ExpressiveToggleRow(
                    title = "On-Screen Touch Controls",
                    subtitle = "Enable virtual touch sticks & fire overlay",
                    checked = config.touchControls,
                    shape = bottomShape,
                    onCheckedChange = { checked ->
                        onUpdateConfig { it.copy(touchControls = checked) }
                    },
                )
            }
        }

        // 2. Audio & Resolution Scale Card
        item {
            ExpressiveSectionCard(title = "Audio & Render Scale") {
                Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
                    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(
                                text = "Music Volume (s_musicvolume)",
                                style = MaterialTheme.typography.titleMedium,
                            )
                            Surface(
                                shape = RoundedCornerShape(50),
                                color = MaterialTheme.colorScheme.secondaryContainer,
                                contentColor = MaterialTheme.colorScheme.onSecondaryContainer,
                            ) {
                                Text(
                                    text = "${(config.musicVolume * 100f).roundToInt()}%",
                                    style = MaterialTheme.typography.labelLarge,
                                    fontWeight = FontWeight.Black,
                                    modifier = Modifier.padding(horizontal = 12.dp, vertical = 4.dp),
                                )
                            }
                        }
                        Slider(
                            value = config.musicVolume,
                            onValueChange = { value ->
                                onUpdateConfig { it.copy(musicVolume = value.coerceIn(0f, 1f)) }
                            },
                            valueRange = 0f..1f,
                        )
                    }

                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text(
                            text = "Resolution Scale",
                            style = MaterialTheme.typography.labelLarge,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        val scales = listOf(75 to "75% Performance", 100 to "100% Native")
                        ButtonGroup(
                            overflowIndicator = { menuState ->
                                FilledTonalIconButton(onClick = { menuState.show() }) {
                                    Icon(Icons.Rounded.MoreVert, contentDescription = "More options")
                                }
                            },
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            scales.forEach { (scale, label) ->
                                toggleableItem(
                                    checked = config.resolutionScale == scale,
                                    label = label,
                                    weight = 1f,
                                    onCheckedChange = { checked ->
                                        if (checked) {
                                            onUpdateConfig { it.copy(resolutionScale = scale) }
                                        }
                                    },
                                )
                            }
                        }
                    }
                }
            }
        }

        // 3. Built-in q3config.cfg / autoexec.cfg Editor
        item {
            ExpressiveSectionCard(title = "Config File Editor") {
                Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    val configFiles = listOf("q3config.cfg", "autoexec.cfg")
                    ButtonGroup(
                        overflowIndicator = { menuState ->
                            FilledTonalIconButton(onClick = { menuState.show() }) {
                                Icon(Icons.Rounded.MoreVert, contentDescription = "More options")
                            }
                        },
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        configFiles.forEach { fileName ->
                            toggleableItem(
                                checked = activeConfigFile == fileName,
                                label = fileName,
                                weight = 1f,
                                onCheckedChange = { checked ->
                                    if (checked) activeConfigFile = fileName
                                },
                            )
                        }
                    }

                    OutlinedTextField(
                        value = editorText,
                        onValueChange = { editorText = it },
                        label = { Text("baseq3/$activeConfigFile") },
                        placeholder = { Text("// Add Quake III cvars and binds here") },
                        textStyle = MaterialTheme.typography.bodyMedium.copy(
                            fontFamily = FontFamily.Monospace,
                        ),
                        shape = RoundedCornerShape(18.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 200.dp, max = 340.dp),
                    )

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Button(
                            onClick = {
                                scope.launch {
                                    isSaving = true
                                    val saved = pakRepository.writeConfig(activeConfigFile, editorText)
                                    isSaving = false
                                    onShowMessage(
                                        if (saved) "Saved baseq3/$activeConfigFile" else "Failed to save $activeConfigFile",
                                    )
                                }
                            },
                            enabled = !isSaving,
                            shape = RoundedCornerShape(18.dp),
                            modifier = Modifier.weight(1f),
                        ) {
                            Icon(
                                imageVector = Icons.Rounded.Save,
                                contentDescription = null,
                                modifier = Modifier.size(18.dp),
                            )
                            Spacer(modifier = Modifier.width(6.dp))
                            Text("Save")
                        }

                        FilledTonalButton(
                            onClick = {
                                scope.launch {
                                    editorText = pakRepository.readConfig(activeConfigFile)
                                    onShowMessage("Reloaded baseq3/$activeConfigFile")
                                }
                            },
                            enabled = !isSaving,
                            shape = RoundedCornerShape(18.dp),
                            modifier = Modifier.weight(1f),
                        ) {
                            Icon(
                                imageVector = Icons.Rounded.Refresh,
                                contentDescription = null,
                                modifier = Modifier.size(18.dp),
                            )
                            Spacer(modifier = Modifier.width(6.dp))
                            Text("Reload")
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun ExpressiveToggleRow(
    title: String,
    subtitle: String,
    checked: Boolean,
    shape: Shape,
    onCheckedChange: (Boolean) -> Unit,
) {
    Surface(
        onClick = { onCheckedChange(!checked) },
        shape = shape,
        color = MaterialTheme.colorScheme.surfaceContainerLow,
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 18.dp, vertical = 14.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Column(modifier = Modifier.weight(1f).padding(end = 12.dp)) {
                Text(
                    text = title,
                    style = MaterialTheme.typography.titleMedium,
                    color = MaterialTheme.colorScheme.onSurface,
                )
                Text(
                    text = subtitle,
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            Switch(
                checked = checked,
                onCheckedChange = onCheckedChange,
            )
        }
    }
}
