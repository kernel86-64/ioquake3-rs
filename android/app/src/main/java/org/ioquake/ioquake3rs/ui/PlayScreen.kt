package org.ioquake.ioquake3rs.ui

import android.os.Build
import androidx.compose.foundation.layout.Arrangement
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
import androidx.compose.material.icons.rounded.PlayArrow
import androidx.compose.material.icons.rounded.Terminal
import androidx.compose.material.icons.rounded.UploadFile
import androidx.compose.material.icons.rounded.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import org.ioquake.ioquake3rs.data.GameAssetsSnapshot
import org.ioquake.ioquake3rs.data.LauncherConfig
import java.util.Locale

@Composable
fun PlayScreen(
    config: LauncherConfig,
    assets: GameAssetsSnapshot?,
    scrollModifier: Modifier,
    onUpdateConfig: ((LauncherConfig) -> LauncherConfig) -> Unit,
    onLaunch: () -> Unit,
    onImportPk3Click: () -> Unit,
    onOpenAssetsTab: () -> Unit,
) {
    val context = LocalContext.current
    val selectedRes = LauncherConfig.selectedResolution(context, config.resIndex)
    val hasPak0 = assets?.hasPak0 == true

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
        // 1. Engine Status Card (1:1 parity with iOS Launcher)
        item {
            ExpressiveSectionCard(title = "Engine Status") {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    StatusDetailRow(
                        label = "Game Assets (baseq3)",
                        value = if (hasPak0) {
                            val mb = (assets?.totalSizeBytes ?: 0L) / 1_048_576.0
                            String.format(
                                Locale.US,
                                "Ready • %d pk3 (%.0f MB)",
                                assets?.totalPk3Count ?: 0,
                                mb,
                            )
                        } else {
                            "Missing pak0.pk3"
                        },
                        highlight = hasPak0,
                    )
                    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f))
                    StatusDetailRow(
                        label = "Resolution",
                        value = selectedRes.label,
                    )
                    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f))
                    StatusDetailRow(
                        label = "Runtime",
                        value = "${Build.MODEL} • Android ${Build.VERSION.RELEASE} • GLES 1.1",
                    )
                }
            }
        }

        // 2. Missing pak0.pk3 callout if needed
        if (assets != null && !assets.hasPak0) {
            item {
                MissingPak0CalloutCard(
                    onImportPk3Click = onImportPk3Click,
                    onOpenAssetsTab = onOpenAssetsTab,
                )
            }
        }

        // 3. PC-style Launch Arguments Card
        item {
            ExpressiveSectionCard(title = "Launch Arguments") {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedTextField(
                        value = config.launchArgs,
                        onValueChange = { value ->
                            onUpdateConfig { it.copy(launchArgs = value) }
                        },
                        placeholder = { Text("+map q3dm6 +set r_perfOverlay 1") },
                        leadingIcon = {
                            Icon(Icons.Rounded.Terminal, contentDescription = null)
                        },
                        textStyle = MaterialTheme.typography.bodyMedium.copy(
                            fontFamily = FontFamily.Monospace,
                        ),
                        singleLine = true,
                        shape = RoundedCornerShape(18.dp),
                        modifier = Modifier.fillMaxWidth(),
                    )
                    Text(
                        text = "Standard ioquake3 CLI flags, e.g. +map q3dm6 +addbot sarge 3 +connect 192.168.1.10:27960",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }

        // 4. Primary Expressive Launch Button
        item {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Button(
                    onClick = onLaunch,
                    enabled = hasPak0,
                    shape = RoundedCornerShape(24.dp),
                    contentPadding = PaddingValues(vertical = 18.dp),
                    colors = ButtonDefaults.buttonColors(
                        containerColor = MaterialTheme.colorScheme.primary,
                        contentColor = MaterialTheme.colorScheme.onPrimary,
                    ),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Icon(
                        imageVector = Icons.Rounded.PlayArrow,
                        contentDescription = null,
                        modifier = Modifier.size(24.dp),
                    )
                    Spacer(modifier = Modifier.width(8.dp))
                    Text(
                        text = "Launch Quake III Arena",
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.Bold,
                    )
                }
                Text(
                    text = "4-Finger Claw HUD: Top-Left FIRE • Top-Right JUMP/WEAP • Bottom-Left Stick • Right Aim.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(horizontal = 4.dp),
                )
            }
        }
    }
}

@Composable
private fun StatusDetailRow(
    label: String,
    value: String,
    highlight: Boolean? = null,
) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Spacer(modifier = Modifier.width(12.dp))
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            if (highlight != null) {
                Icon(
                    imageVector = if (highlight) Icons.Rounded.CheckCircle else Icons.Rounded.Warning,
                    contentDescription = null,
                    tint = if (highlight) {
                        MaterialTheme.colorScheme.primary
                    } else {
                        MaterialTheme.colorScheme.error
                    },
                    modifier = Modifier.size(16.dp),
                )
            }
            Text(
                text = value,
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = FontWeight.SemiBold,
                color = when (highlight) {
                    true -> MaterialTheme.colorScheme.primary
                    false -> MaterialTheme.colorScheme.error
                    null -> MaterialTheme.colorScheme.onSurface
                },
            )
        }
    }
}

@Composable
private fun MissingPak0CalloutCard(
    onImportPk3Click: () -> Unit,
    onOpenAssetsTab: () -> Unit,
) {
    Card(
        shape = RoundedCornerShape(24.dp),
        colors = CardDefaults.cardColors(
            containerColor = MaterialTheme.colorScheme.errorContainer,
            contentColor = MaterialTheme.colorScheme.onErrorContainer,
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
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.Bold,
                )
            }
            Text(
                text = "Import your Quake III Arena pak0.pk3 (and pak1–pak8.pk3) into baseq3 before launching.",
                style = MaterialTheme.typography.bodyMedium,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                Button(
                    onClick = onImportPk3Click,
                    shape = RoundedCornerShape(16.dp),
                ) {
                    Icon(
                        Icons.Rounded.UploadFile,
                        contentDescription = null,
                        modifier = Modifier.size(18.dp),
                    )
                    Spacer(modifier = Modifier.width(6.dp))
                    Text("Import .pk3")
                }
                Surface(
                    onClick = onOpenAssetsTab,
                    shape = RoundedCornerShape(16.dp),
                    color = MaterialTheme.colorScheme.surface.copy(alpha = 0.25f),
                ) {
                    Text(
                        text = "Open Game Data",
                        style = MaterialTheme.typography.labelLarge,
                        modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
                    )
                }
            }
        }
    }
}

@Composable
fun ExpressiveSectionCard(
    title: String,
    content: @Composable () -> Unit,
) {
    Card(
        shape = RoundedCornerShape(28.dp),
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
                fontWeight = FontWeight.Bold,
            )
            content()
        }
    }
}
