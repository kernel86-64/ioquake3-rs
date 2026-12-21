package org.ioquake.ioquake3rs.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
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
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.CheckCircle
import androidx.compose.material.icons.rounded.ContentCopy
import androidx.compose.material.icons.rounded.CreateNewFolder
import androidx.compose.material.icons.rounded.Extension
import androidx.compose.material.icons.rounded.Refresh
import androidx.compose.material.icons.rounded.UploadFile
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LoadingIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import org.ioquake.ioquake3rs.data.GameAssetsSnapshot
import org.ioquake.ioquake3rs.data.LauncherConfig
import org.ioquake.ioquake3rs.data.formatByteSize

@OptIn(ExperimentalMaterial3ExpressiveApi::class, ExperimentalLayoutApi::class)
@Composable
fun AssetsScreen(
    config: LauncherConfig,
    assets: GameAssetsSnapshot?,
    isImporting: Boolean,
    scrollModifier: Modifier,
    onImportFiles: () -> Unit,
    onImportFolder: () -> Unit,
    onRefresh: () -> Unit,
    onSelectMod: (String) -> Unit,
    onShowMessage: (String) -> Unit,
) {
    val context = LocalContext.current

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
        // 1. Expressive LoadingIndicator while importing .pk3 archives
        if (isImporting) {
            item {
                Card(
                    shape = RoundedCornerShape(28.dp),
                    colors = CardDefaults.cardColors(
                        containerColor = MaterialTheme.colorScheme.primaryContainer,
                        contentColor = MaterialTheme.colorScheme.onPrimaryContainer,
                    ),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Row(
                        modifier = Modifier.padding(20.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(16.dp),
                    ) {
                        LoadingIndicator(
                            color = MaterialTheme.colorScheme.primary,
                            modifier = Modifier.size(44.dp),
                        )
                        Column {
                            Text(
                                text = "Importing .pk3 Archives…",
                                style = MaterialTheme.typography.titleLarge,
                            )
                            Text(
                                text = "Copying Quake III game assets into baseq3/",
                                style = MaterialTheme.typography.bodyMedium,
                            )
                        }
                    }
                }
            }
        }

        // 2. Import actions & baseq3 disk path
        item {
            ExpressiveSectionCard(title = "Import Game Data") {
                Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Button(
                            onClick = onImportFiles,
                            enabled = !isImporting,
                            shape = RoundedCornerShape(18.dp),
                            modifier = Modifier.weight(1f),
                        ) {
                            Icon(
                                imageVector = Icons.Rounded.UploadFile,
                                contentDescription = null,
                                modifier = Modifier.size(18.dp),
                            )
                            Spacer(modifier = Modifier.width(6.dp))
                            Text("Import .pk3 files")
                        }

                        FilledTonalButton(
                            onClick = onImportFolder,
                            enabled = !isImporting,
                            shape = RoundedCornerShape(18.dp),
                            modifier = Modifier.weight(1f),
                        ) {
                            Icon(
                                imageVector = Icons.Rounded.CreateNewFolder,
                                contentDescription = null,
                                modifier = Modifier.size(18.dp),
                            )
                            Spacer(modifier = Modifier.width(6.dp))
                            Text("Import folder")
                        }
                    }

                    val baseq3Path = assets?.baseq3Path ?: "Scanning…"
                    Surface(
                        shape = RoundedCornerShape(18.dp),
                        color = MaterialTheme.colorScheme.surfaceContainerHighest,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Row(
                            modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = "baseq3 Storage Path (USB / ADB)",
                                    style = MaterialTheme.typography.labelMedium,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                                Text(
                                    text = baseq3Path,
                                    style = MaterialTheme.typography.bodyMedium.copy(
                                        fontFamily = FontFamily.Monospace,
                                    ),
                                    color = MaterialTheme.colorScheme.onSurface,
                                )
                            }
                            Row {
                                IconButton(
                                    onClick = {
                                        val clipboard = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                                        clipboard?.setPrimaryClip(
                                            ClipData.newPlainText("ioquake3-rs baseq3 path", baseq3Path),
                                        )
                                        onShowMessage("Copied baseq3 path to clipboard")
                                    },
                                ) {
                                    Icon(
                                        imageVector = Icons.Rounded.ContentCopy,
                                        contentDescription = "Copy baseq3 path",
                                    )
                                }
                                IconButton(onClick = onRefresh) {
                                    Icon(
                                        imageVector = Icons.Rounded.Refresh,
                                        contentDescription = "Rescan baseq3",
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }

        // 3. Core pak0..pak8 status grid
        item {
            ExpressiveSectionCard(title = "Core Archives (pak0–pak8)") {
                val corePaks = assets?.corePaks.orEmpty()
                if (corePaks.isEmpty()) {
                    Text(
                        text = "Scanning baseq3 directory…",
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                } else {
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        corePaks.forEach { pak ->
                            val containerColor = if (pak.present) {
                                MaterialTheme.colorScheme.secondaryContainer
                            } else {
                                MaterialTheme.colorScheme.surfaceContainerHighest
                            }
                            val contentColor = if (pak.present) {
                                MaterialTheme.colorScheme.onSecondaryContainer
                            } else {
                                MaterialTheme.colorScheme.onSurfaceVariant
                            }
                            Surface(
                                shape = RoundedCornerShape(16.dp),
                                color = containerColor,
                                contentColor = contentColor,
                            ) {
                                Row(
                                    modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                ) {
                                    if (pak.present) {
                                        Icon(
                                            imageVector = Icons.Rounded.CheckCircle,
                                            contentDescription = null,
                                            modifier = Modifier.size(16.dp),
                                        )
                                    }
                                    Column {
                                        Text(
                                            text = pak.name,
                                            style = MaterialTheme.typography.labelLarge,
                                        )
                                        Text(
                                            text = if (pak.present) formatByteSize(pak.sizeBytes) else "Missing",
                                            style = MaterialTheme.typography.labelMedium,
                                        )
                                    }
                                }
                            }
                        }
                    }

                    val extraPaks = assets?.extraPaks.orEmpty()
                    if (extraPaks.isNotEmpty()) {
                        Text(
                            text = "${extraPaks.size} additional custom .pk3 archive(s) in baseq3 (${formatByteSize(assets?.totalSizeBytes ?: 0L)} total)",
                            style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }

        // 4. Mod (fs_game) Selector Cards
        item {
            ExpressiveSectionCard(title = "Active Game Mod (fs_game)") {
                val activeMod = config.fsGame.trim().ifEmpty { "baseq3" }
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    ModSelectorRow(
                        name = "baseq3",
                        subtitle = "${assets?.totalPk3Count ?: 0} .pk3 archives • Stock Quake III Arena",
                        selected = activeMod.equals("baseq3", ignoreCase = true),
                        onClick = { onSelectMod("baseq3") },
                    )
                    assets?.mods.orEmpty().forEach { mod ->
                        ModSelectorRow(
                            name = mod.name,
                            subtitle = "${mod.pk3Count} .pk3 archives • ${formatByteSize(mod.totalSizeBytes)}",
                            selected = activeMod.equals(mod.name, ignoreCase = true),
                            onClick = { onSelectMod(mod.name) },
                        )
                    }
                    if (assets?.mods.isNullOrEmpty()) {
                        Text(
                            text = "Drop sibling mod folders (e.g., missionpack, cpma, osp) next to baseq3/ to switch mods here.",
                            style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun ModSelectorRow(
    name: String,
    subtitle: String,
    selected: Boolean,
    onClick: () -> Unit,
) {
    Surface(
        onClick = onClick,
        shape = RoundedCornerShape(20.dp),
        color = if (selected) {
            MaterialTheme.colorScheme.primaryContainer
        } else {
            MaterialTheme.colorScheme.surfaceContainerHigh
        },
        contentColor = if (selected) {
            MaterialTheme.colorScheme.onPrimaryContainer
        } else {
            MaterialTheme.colorScheme.onSurface
        },
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 16.dp, vertical = 14.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Icon(
                imageVector = if (selected) Icons.Rounded.CheckCircle else Icons.Rounded.Extension,
                contentDescription = null,
            )
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = name,
                    style = MaterialTheme.typography.titleMedium,
                )
                Text(
                    text = subtitle,
                    style = MaterialTheme.typography.bodyMedium,
                )
            }
        }
    }
}
