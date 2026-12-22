package org.ioquake.ioquake3rs.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Add
import androidx.compose.material.icons.rounded.ArrowDropDown
import androidx.compose.material.icons.rounded.Remove
import androidx.compose.material.icons.rounded.RestartAlt
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.FilledTonalIconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Slider
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import org.ioquake.ioquake3rs.data.LauncherConfig
import java.util.Locale
import kotlin.math.roundToInt

@Composable
fun ConfigScreen(
    config: LauncherConfig,
    scrollModifier: Modifier,
    onUpdateConfig: ((LauncherConfig) -> LauncherConfig) -> Unit,
    onResetDefaults: () -> Unit,
) {
    val context = LocalContext.current
    val resOptions = remember(context) { LauncherConfig.resolutionOptions(context) }
    val currentRes = resOptions.getOrElse(config.resIndex) { resOptions.first() }
    var resMenuExpanded by remember { mutableStateOf(false) }
    var maxFpsText by remember(config.maxFps) { mutableStateOf(config.maxFps.toString()) }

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
        // 1. Display (Resolution Picker, Max FPS Numeric Field, FOV, Gamma)
        item {
            ExpressiveSectionCard(title = "Display") {
                Column(verticalArrangement = Arrangement.spacedBy(14.dp)) {
                    // Resolution Dropdown Picker
                    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        Text(
                            text = "Resolution",
                            style = MaterialTheme.typography.labelLarge,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Box(modifier = Modifier.fillMaxWidth()) {
                            OutlinedButton(
                                onClick = { resMenuExpanded = true },
                                shape = RoundedCornerShape(16.dp),
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Text(
                                    text = currentRes.label,
                                    modifier = Modifier.weight(1f),
                                )
                                Icon(Icons.Rounded.ArrowDropDown, contentDescription = null)
                            }
                            DropdownMenu(
                                expanded = resMenuExpanded,
                                onDismissRequest = { resMenuExpanded = false },
                            ) {
                                resOptions.forEachIndexed { idx, preset ->
                                    DropdownMenuItem(
                                        text = { Text(preset.label) },
                                        onClick = {
                                            resMenuExpanded = false
                                            onUpdateConfig { it.copy(resIndex = idx) }
                                        },
                                    )
                                }
                            }
                        }
                    }

                    // Max FPS Numeric Input
                    OutlinedTextField(
                        value = maxFpsText,
                        onValueChange = { raw ->
                            val digits = raw.filter { it.isDigit() }.take(4)
                            maxFpsText = digits
                            val parsed = digits.toIntOrNull()?.coerceIn(0, 1000) ?: 0
                            onUpdateConfig { it.copy(maxFps = parsed) }
                        },
                        label = { Text("Max FPS (com_maxfps, 0 = Unlimited)") },
                        singleLine = true,
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                        shape = RoundedCornerShape(16.dp),
                        modifier = Modifier.fillMaxWidth(),
                    )

                    // FOV Slider (65..125)
                    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(
                                text = "FOV (cg_fov)",
                                style = MaterialTheme.typography.titleMedium,
                            )
                            ValueBadge("${config.fov}°")
                        }
                        Slider(
                            value = config.fov.toFloat(),
                            onValueChange = { v ->
                                onUpdateConfig { it.copy(fov = v.roundToInt().coerceIn(65, 125)) }
                            },
                            valueRange = 65f..125f,
                        )
                    }

                    // Gamma Slider (0.80..2.00)
                    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(
                                text = "Gamma (r_gamma)",
                                style = MaterialTheme.typography.titleMedium,
                            )
                            ValueBadge(String.format(Locale.US, "%.2f", config.gamma))
                        }
                        Slider(
                            value = config.gamma,
                            onValueChange = { v ->
                                onUpdateConfig { it.copy(gamma = v.coerceIn(0.8f, 2.0f)) }
                            },
                            valueRange = 0.8f..2.0f,
                        )
                    }
                }
            }
        }

        // 2. Renderer Quality (r_picmip 0..10 stepper + Simple Items + Lighting/Sky/Marks)
        item {
            Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
                Text(
                    text = "Renderer Quality",
                    style = MaterialTheme.typography.titleLarge,
                    fontWeight = FontWeight.Bold,
                    modifier = Modifier.padding(horizontal = 4.dp, vertical = 6.dp),
                )

                // r_picmip 0..10 numeric stepper row
                Surface(
                    shape = topShape,
                    color = MaterialTheme.colorScheme.surfaceContainerLow,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 18.dp, vertical = 12.dp),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = "Textures (r_picmip): ${config.picmip}",
                                style = MaterialTheme.typography.titleMedium,
                            )
                            Text(
                                text = "0 = sharpest, 10 = lowest mip",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            FilledTonalIconButton(
                                onClick = {
                                    onUpdateConfig { it.copy(picmip = (it.picmip - 1).coerceIn(0, 10)) }
                                },
                                enabled = config.picmip > 0,
                            ) {
                                Icon(Icons.Rounded.Remove, contentDescription = "Decrease picmip")
                            }
                            ValueBadge(config.picmip.toString())
                            FilledTonalIconButton(
                                onClick = {
                                    onUpdateConfig { it.copy(picmip = (it.picmip + 1).coerceIn(0, 10)) }
                                },
                                enabled = config.picmip < 10,
                            ) {
                                Icon(Icons.Rounded.Add, contentDescription = "Increase picmip")
                            }
                        }
                    }
                }

                ExpressiveToggleRow(
                    title = "Simple Items (2D Sprites)",
                    subtitle = "cg_simpleItems",
                    checked = config.simpleItems,
                    shape = middleShape,
                    onCheckedChange = { checked ->
                        onUpdateConfig { it.copy(simpleItems = checked) }
                    },
                )
                ExpressiveToggleRow(
                    title = "Vertex Lighting (Faster)",
                    subtitle = "r_vertexLight",
                    checked = config.vertexLight,
                    shape = middleShape,
                    onCheckedChange = { checked ->
                        onUpdateConfig { it.copy(vertexLight = checked) }
                    },
                )
                ExpressiveToggleRow(
                    title = "Dynamic Lights",
                    subtitle = "r_dynamiclight",
                    checked = config.dynamicLight,
                    shape = middleShape,
                    onCheckedChange = { checked ->
                        onUpdateConfig { it.copy(dynamicLight = checked) }
                    },
                )
                ExpressiveToggleRow(
                    title = "Fast Sky (Skip Skybox)",
                    subtitle = "r_fastsky",
                    checked = config.fastSky,
                    shape = middleShape,
                    onCheckedChange = { checked ->
                        onUpdateConfig { it.copy(fastSky = checked) }
                    },
                )
                ExpressiveToggleRow(
                    title = "Wall Impact Marks",
                    subtitle = "cg_marks",
                    checked = config.marks,
                    shape = bottomShape,
                    onCheckedChange = { checked ->
                        onUpdateConfig { it.copy(marks = checked) }
                    },
                )
            }
        }

        // 3. Diagnostics (FPS Counter + Performance Overlay)
        item {
            Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
                Text(
                    text = "Diagnostics",
                    style = MaterialTheme.typography.titleLarge,
                    fontWeight = FontWeight.Bold,
                    modifier = Modifier.padding(horizontal = 4.dp, vertical = 6.dp),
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
                    title = "Performance Overlay",
                    subtitle = "r_perfOverlay — live SIM/REND/SWAP ms, draw calls & tris",
                    checked = config.perfOverlay,
                    shape = bottomShape,
                    onCheckedChange = { checked ->
                        onUpdateConfig { it.copy(perfOverlay = checked) }
                    },
                )
            }
        }

        // 4. Reset to Defaults
        item {
            FilledTonalButton(
                onClick = onResetDefaults,
                shape = RoundedCornerShape(20.dp),
                colors = ButtonDefaults.filledTonalButtonColors(
                    containerColor = MaterialTheme.colorScheme.errorContainer,
                    contentColor = MaterialTheme.colorScheme.onErrorContainer,
                ),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Icon(
                    imageVector = Icons.Rounded.RestartAlt,
                    contentDescription = null,
                    modifier = Modifier.size(20.dp),
                )
                Spacer(modifier = Modifier.width(8.dp))
                Text("Reset Settings to Defaults")
            }
        }
    }
}

@Composable
private fun ValueBadge(text: String) {
    Surface(
        shape = RoundedCornerShape(50),
        color = MaterialTheme.colorScheme.secondaryContainer,
        contentColor = MaterialTheme.colorScheme.onSecondaryContainer,
    ) {
        Text(
            text = text,
            style = MaterialTheme.typography.labelLarge,
            fontWeight = FontWeight.Black,
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 4.dp),
        )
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
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 18.dp, vertical = 14.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(
                modifier = Modifier
                    .weight(1f)
                    .padding(end = 12.dp),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(
                    text = title,
                    style = MaterialTheme.typography.titleMedium,
                )
                Text(
                    text = subtitle,
                    style = MaterialTheme.typography.bodySmall,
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
