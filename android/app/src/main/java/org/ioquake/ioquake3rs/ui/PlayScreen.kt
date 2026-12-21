package org.ioquake.ioquake3rs.ui

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.CheckCircle
import androidx.compose.material.icons.rounded.Dns
import androidx.compose.material.icons.rounded.KeyboardArrowDown
import androidx.compose.material.icons.rounded.MoreVert
import androidx.compose.material.icons.rounded.Person
import androidx.compose.material.icons.rounded.PlayArrow
import androidx.compose.material.icons.rounded.Terminal
import androidx.compose.material.icons.rounded.UploadFile
import androidx.compose.material.icons.rounded.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ButtonGroup
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.FilledTonalIconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Slider
import androidx.compose.material3.SplitButtonDefaults
import androidx.compose.material3.SplitButtonLayout
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import org.ioquake.ioquake3rs.data.GameAssetsSnapshot
import org.ioquake.ioquake3rs.data.LauncherConfig
import org.ioquake.ioquake3rs.data.QuickLaunchMode
import kotlin.math.roundToInt

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
fun PlayScreen(
    config: LauncherConfig,
    assets: GameAssetsSnapshot?,
    scrollModifier: Modifier,
    onUpdateConfig: ((LauncherConfig) -> LauncherConfig) -> Unit,
    onLaunch: (QuickLaunchMode) -> Unit,
    onImportPk3Click: () -> Unit,
    onOpenAssetsTab: () -> Unit,
) {
    var launchMenuExpanded by remember { mutableStateOf(false) }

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
        // 1. Expressive Hero Card with SplitButtonLayout
        item {
            HeroLaunchCard(
                config = config,
                assets = assets,
                menuExpanded = launchMenuExpanded,
                onMenuExpandedChange = { launchMenuExpanded = it },
                onLaunch = onLaunch,
                onOpenAssetsTab = onOpenAssetsTab,
            )
        }

        // 2. Prominent missing pak0.pk3 callout if needed
        if (assets != null && !assets.hasPak0) {
            item {
                MissingPak0CalloutCard(onImportPk3Click = onImportPk3Click)
            }
        }

        // 3. Expressive ButtonGroup controls for Graphics Preset, FPS Cap, and Renderer
        item {
            ExpressiveSectionCard(title = "Performance & Renderer") {
                Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text(
                            text = "Graphics Preset",
                            style = MaterialTheme.typography.labelLarge,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        val presets = listOf(
                            "competitive" to "Competitive",
                            "balanced" to "Balanced",
                            "high" to "High",
                        )
                        ButtonGroup(
                            overflowIndicator = { menuState ->
                                FilledTonalIconButton(onClick = { menuState.show() }) {
                                    Icon(Icons.Rounded.MoreVert, contentDescription = "More options")
                                }
                            },
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            presets.forEach { (key, label) ->
                                toggleableItem(
                                    checked = config.graphicsPreset == key,
                                    label = label,
                                    weight = 1f,
                                    onCheckedChange = { checked ->
                                        if (checked) {
                                            onUpdateConfig {
                                                it.copy(
                                                    graphicsPreset = key,
                                                    simpleItems = if (key == "competitive") true else it.simpleItems,
                                                )
                                            }
                                        }
                                    },
                                )
                            }
                        }
                    }

                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text(
                            text = "FPS Cap",
                            style = MaterialTheme.typography.labelLarge,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        val fpsCaps = listOf(
                            60 to "60",
                            90 to "90",
                            120 to "120",
                            0 to "Max",
                        )
                        ButtonGroup(
                            overflowIndicator = { menuState ->
                                FilledTonalIconButton(onClick = { menuState.show() }) {
                                    Icon(Icons.Rounded.MoreVert, contentDescription = "More options")
                                }
                            },
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            fpsCaps.forEach { (fpsValue, label) ->
                                toggleableItem(
                                    checked = config.maxFps == fpsValue,
                                    label = label,
                                    weight = 1f,
                                    onCheckedChange = { checked ->
                                        if (checked) {
                                            onUpdateConfig { it.copy(maxFps = fpsValue) }
                                        }
                                    },
                                )
                            }
                        }
                    }

                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text(
                            text = "Renderer Backend",
                            style = MaterialTheme.typography.labelLarge,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        val renderers = listOf(
                            "opengl1" to "OpenGL ES",
                            "opengl2" to "OpenGL 2",
                        )
                        ButtonGroup(
                            overflowIndicator = { menuState ->
                                FilledTonalIconButton(onClick = { menuState.show() }) {
                                    Icon(Icons.Rounded.MoreVert, contentDescription = "More options")
                                }
                            },
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            renderers.forEach { (backend, label) ->
                                toggleableItem(
                                    checked = config.renderer == backend,
                                    label = label,
                                    weight = 1f,
                                    onCheckedChange = { checked ->
                                        if (checked) {
                                            onUpdateConfig { it.copy(renderer = backend) }
                                        }
                                    },
                                )
                            }
                        }
                    }
                }
            }
        }

        // 4. Player Identity & Field of View Card
        item {
            ExpressiveSectionCard(title = "Arena Profile") {
                Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
                    OutlinedTextField(
                        value = config.playerName,
                        onValueChange = { value ->
                            onUpdateConfig { it.copy(playerName = value) }
                        },
                        label = { Text("Player Name") },
                        leadingIcon = {
                            Icon(Icons.Rounded.Person, contentDescription = null)
                        },
                        singleLine = true,
                        shape = RoundedCornerShape(18.dp),
                        modifier = Modifier.fillMaxWidth(),
                    )

                    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(
                                text = "Field of View (cg_fov)",
                                style = MaterialTheme.typography.titleMedium,
                            )
                            Surface(
                                shape = RoundedCornerShape(50),
                                color = MaterialTheme.colorScheme.secondaryContainer,
                                contentColor = MaterialTheme.colorScheme.onSecondaryContainer,
                            ) {
                                Text(
                                    text = "${config.fov}°",
                                    style = MaterialTheme.typography.labelLarge,
                                    fontWeight = FontWeight.Black,
                                    modifier = Modifier.padding(horizontal = 12.dp, vertical = 4.dp),
                                )
                            }
                        }
                        Slider(
                            value = config.fov.toFloat(),
                            onValueChange = { value ->
                                onUpdateConfig { it.copy(fov = value.roundToInt().coerceIn(90, 130)) }
                            },
                            valueRange = 90f..130f,
                            steps = 39,
                        )
                    }
                }
            }
        }

        // 5. Quick Connect & Extra CLI Arguments Card
        item {
            ExpressiveSectionCard(title = "Multiplayer & Launch Args") {
                Column(verticalArrangement = Arrangement.spacedBy(14.dp)) {
                    OutlinedTextField(
                        value = config.connectServer,
                        onValueChange = { value ->
                            onUpdateConfig { it.copy(connectServer = value) }
                        },
                        label = { Text("Quick Connect Server (host:port)") },
                        placeholder = { Text("arena.example.com:27960") },
                        leadingIcon = {
                            Icon(Icons.Rounded.Dns, contentDescription = null)
                        },
                        singleLine = true,
                        shape = RoundedCornerShape(18.dp),
                        modifier = Modifier.fillMaxWidth(),
                    )

                    OutlinedTextField(
                        value = config.extraArgs,
                        onValueChange = { value ->
                            onUpdateConfig { it.copy(extraArgs = value) }
                        },
                        label = { Text("Extra CLI Arguments") },
                        placeholder = { Text("+set r_gamma 1.2 +set sensitivity 4.5") },
                        leadingIcon = {
                            Icon(Icons.Rounded.Terminal, contentDescription = null)
                        },
                        singleLine = false,
                        maxLines = 3,
                        shape = RoundedCornerShape(18.dp),
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
private fun HeroLaunchCard(
    config: LauncherConfig,
    assets: GameAssetsSnapshot?,
    menuExpanded: Boolean,
    onMenuExpandedChange: (Boolean) -> Unit,
    onLaunch: (QuickLaunchMode) -> Unit,
    onOpenAssetsTab: () -> Unit,
) {
    val activeMod = config.fsGame.trim().ifEmpty { "baseq3" }
    val corePresentCount = assets?.corePaks?.count { it.present } ?: 0
    val hasPak0 = assets?.hasPak0 == true

    val chevronRotation by animateFloatAsState(
        targetValue = if (menuExpanded) 180f else 0f,
        animationSpec = MaterialTheme.motionScheme.fastSpatialSpec<Float>(),
        label = "split_button_chevron",
    )

    Card(
        shape = RoundedCornerShape(32.dp),
        colors = CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
        ),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(
            modifier = Modifier.padding(22.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.Top,
            ) {
                Column(
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                    modifier = Modifier.weight(1f),
                ) {
                    Text(
                        text = "QUAKE III ARENA",
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.primary,
                    )
                    Text(
                        text = "ioquake3-rs",
                        style = MaterialTheme.typography.displaySmall,
                        color = MaterialTheme.colorScheme.onSurface,
                    )
                    Text(
                        text = "Native Rust Engine • v1.36.0 • Mod: $activeMod",
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }

                Surface(
                    onClick = onOpenAssetsTab,
                    shape = RoundedCornerShape(20.dp),
                    color = if (hasPak0) {
                        MaterialTheme.colorScheme.primaryContainer
                    } else {
                        MaterialTheme.colorScheme.tertiaryContainer
                    },
                    contentColor = if (hasPak0) {
                        MaterialTheme.colorScheme.onPrimaryContainer
                    } else {
                        MaterialTheme.colorScheme.onTertiaryContainer
                    },
                ) {
                    Row(
                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Icon(
                            imageVector = if (hasPak0) Icons.Rounded.CheckCircle else Icons.Rounded.Warning,
                            contentDescription = null,
                            modifier = Modifier.size(16.dp),
                        )
                        Text(
                            text = "$corePresentCount/9 paks",
                            style = MaterialTheme.typography.labelLarge,
                        )
                    }
                }
            }

            Box {
                SplitButtonLayout(
                    leadingButton = {
                        SplitButtonDefaults.LeadingButton(
                            onClick = { onLaunch(QuickLaunchMode.MAIN_MENU) },
                            colors = ButtonDefaults.buttonColors(
                                containerColor = MaterialTheme.colorScheme.primary,
                                contentColor = MaterialTheme.colorScheme.onPrimary,
                            ),
                        ) {
                            Icon(
                                imageVector = Icons.Rounded.PlayArrow,
                                contentDescription = null,
                                modifier = Modifier.size(SplitButtonDefaults.LeadingIconSize),
                            )
                            Spacer(modifier = Modifier.width(8.dp))
                            Text(
                                text = "Launch Quake III",
                                style = MaterialTheme.typography.labelLarge,
                            )
                        }
                    },
                    trailingButton = {
                        SplitButtonDefaults.TrailingButton(
                            checked = menuExpanded,
                            onCheckedChange = onMenuExpandedChange,
                            colors = ButtonDefaults.buttonColors(
                                containerColor = MaterialTheme.colorScheme.primary,
                                contentColor = MaterialTheme.colorScheme.onPrimary,
                            ),
                        ) {
                            Icon(
                                imageVector = Icons.Rounded.KeyboardArrowDown,
                                contentDescription = "Quick Launch Options",
                                modifier = Modifier.graphicsLayer {
                                    rotationZ = chevronRotation
                                },
                            )
                        }
                    },
                )

                DropdownMenu(
                    expanded = menuExpanded,
                    onDismissRequest = { onMenuExpandedChange(false) },
                    shape = RoundedCornerShape(22.dp),
                ) {
                    QuickLaunchMode.entries.forEach { mode ->
                        DropdownMenuItem(
                            text = {
                                Column {
                                    Text(
                                        text = mode.label,
                                        style = MaterialTheme.typography.titleMedium,
                                    )
                                    Text(
                                        text = mode.subtitle,
                                        style = MaterialTheme.typography.bodyMedium,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                                }
                            },
                            onClick = {
                                onMenuExpandedChange(false)
                                onLaunch(mode)
                            },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun MissingPak0CalloutCard(onImportPk3Click: () -> Unit) {
    Card(
        shape = RoundedCornerShape(26.dp),
        colors = CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.tertiaryContainer,
            contentColor = MaterialTheme.colorScheme.onTertiaryContainer,
        ),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(
            modifier = Modifier.padding(18.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Icon(Icons.Rounded.Warning, contentDescription = null)
                Text(
                    text = "pak0.pk3 Required",
                    style = MaterialTheme.typography.titleLarge,
                )
            }
            Text(
                text = "Import pak0.pk3 (and optional pak1.pk3–pak8.pk3 patches) from your Quake III Arena installation to start playing.",
                style = MaterialTheme.typography.bodyMedium,
            )
            Button(
                onClick = onImportPk3Click,
                colors = ButtonDefaults.buttonColors(
                    containerColor = MaterialTheme.colorScheme.tertiary,
                    contentColor = MaterialTheme.colorScheme.onTertiary,
                ),
                shape = RoundedCornerShape(18.dp),
            ) {
                Icon(
                    imageVector = Icons.Rounded.UploadFile,
                    contentDescription = null,
                    modifier = Modifier.size(18.dp),
                )
                Spacer(modifier = Modifier.width(8.dp))
                Text("Import pak0.pk3")
            }
        }
    }
}

@Composable
internal fun ExpressiveSectionCard(
    title: String,
    content: @Composable () -> Unit,
) {
    Card(
        shape = RoundedCornerShape(26.dp),
        colors = CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.surfaceContainerLow,
        ),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(
            modifier = Modifier.padding(18.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(
                text = title,
                style = MaterialTheme.typography.titleLarge,
                color = MaterialTheme.colorScheme.onSurface,
            )
            Spacer(modifier = Modifier.height(0.dp))
            content()
        }
    }
}
