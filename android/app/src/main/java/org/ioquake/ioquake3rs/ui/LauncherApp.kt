package org.ioquake.ioquake3rs.ui

import android.content.Intent
import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.CheckCircle
import androidx.compose.material.icons.rounded.FolderOpen
import androidx.compose.material.icons.rounded.PlayArrow
import androidx.compose.material.icons.rounded.SportsEsports
import androidx.compose.material.icons.rounded.Tune
import androidx.compose.material.icons.rounded.Warning
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.FloatingToolbarDefaults
import androidx.compose.material3.FloatingToolbarDefaults.floatingToolbarVerticalNestedScroll
import androidx.compose.material3.HorizontalFloatingToolbar
import androidx.compose.material3.Icon
import androidx.compose.material3.LargeTopAppBar
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.LifecycleOwner
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import org.ioquake.ioquake3rs.QuakeGameActivity
import org.ioquake.ioquake3rs.data.GameAssetsSnapshot
import org.ioquake.ioquake3rs.data.LauncherConfig
import org.ioquake.ioquake3rs.data.LauncherConfigStore
import org.ioquake.ioquake3rs.data.PakRepository

enum class LauncherTab(val label: String, val icon: ImageVector) {
    PLAY("Play", Icons.Rounded.SportsEsports),
    ASSETS("Game Data", Icons.Rounded.FolderOpen),
    CONFIG("Settings", Icons.Rounded.Tune),
}

@OptIn(ExperimentalMaterial3Api::class, ExperimentalMaterial3ExpressiveApi::class)
@Composable
fun LauncherApp() {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val configStore = remember(context) { LauncherConfigStore(context) }
    val pakRepository = remember(context) { PakRepository(context) }

    var config by remember { mutableStateOf(configStore.load()) }
    var assets by remember { mutableStateOf<GameAssetsSnapshot?>(null) }
    var isImporting by remember { mutableStateOf(false) }
    var selectedTab by rememberSaveable { mutableStateOf(LauncherTab.PLAY) }
    var toolbarExpanded by rememberSaveable { mutableStateOf(true) }

    val snackbarHostState = remember { SnackbarHostState() }
    val topBarScrollBehavior = TopAppBarDefaults.exitUntilCollapsedScrollBehavior()

    fun updateConfig(transform: (LauncherConfig) -> LauncherConfig) {
        val next = transform(config)
        config = next
        configStore.save(next)
    }

    fun refreshAssets() {
        scope.launch {
            assets = pakRepository.scanAssets()
        }
    }

    LaunchedEffect(Unit) {
        assets = pakRepository.scanAssets()
    }

    val lifecycleOwner = context as? LifecycleOwner
    DisposableEffect(lifecycleOwner) {
        val owner = lifecycleOwner ?: return@DisposableEffect onDispose {}
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) {
                refreshAssets()
            }
        }
        owner.lifecycle.addObserver(observer)
        onDispose {
            owner.lifecycle.removeObserver(observer)
        }
    }

    val pk3FilesPicker = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenMultipleDocuments(),
    ) { uris: List<Uri> ->
        if (uris.isEmpty()) return@rememberLauncherForActivityResult
        scope.launch {
            isImporting = true
            val result = pakRepository.importPk3Uris(context, uris)
            assets = pakRepository.scanAssets()
            isImporting = false

            val summary = buildString {
                append("Imported ${result.importedCount} .pk3 file(s)")
                if (result.skippedCount > 0) {
                    append(", skipped ${result.skippedCount} non-pk3")
                }
                if (result.failedNames.isNotEmpty()) {
                    append(", ${result.failedNames.size} failed")
                }
            }
            snackbarHostState.showSnackbar(summary)
        }
    }

    val folderPicker = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenDocumentTree(),
    ) { treeUri: Uri? ->
        if (treeUri == null) return@rememberLauncherForActivityResult
        runCatching {
            context.contentResolver.takePersistableUriPermission(
                treeUri,
                Intent.FLAG_GRANT_READ_URI_PERMISSION,
            )
        }
        scope.launch {
            isImporting = true
            val result = pakRepository.importFolderTree(context, treeUri)
            assets = pakRepository.scanAssets()
            isImporting = false

            val summary = if (result.importedCount == 0 && result.failedNames.isEmpty()) {
                "No .pk3 archives found in selected folder"
            } else {
                buildString {
                    append("Imported ${result.importedCount} .pk3 archive(s) into baseq3")
                    if (result.failedNames.isNotEmpty()) {
                        append(" (${result.failedNames.size} failed)")
                    }
                }
            }
            snackbarHostState.showSnackbar(summary)
        }
    }

    fun launchGame() {
        val snapshot = assets
        if (snapshot != null && !snapshot.hasPak0) {
            scope.launch {
                snackbarHostState.showSnackbar("pak0.pk3 is missing — import your Quake III .pk3 files first")
            }
            selectedTab = LauncherTab.ASSETS
            return
        }
        val engineArgs = config.buildEngineArgs(
            baseDirPath = pakRepository.gameRootDir.absolutePath,
        )
        val preset = LauncherConfig.selectedResolution(context, config.resIndex)
        val intent = QuakeGameActivity.createIntent(
            context = context,
            engineArgs = engineArgs,
            resWidth = if (config.resIndex == 0) 0 else preset.width,
            resHeight = if (config.resIndex == 0) 0 else preset.height,
        )
        context.startActivity(intent)
    }

    val activeModLabel = config.fsGame.trim().ifEmpty { "baseq3" }
    val hasPak0 = assets?.hasPak0 == true

    Scaffold(
        modifier = Modifier
            .fillMaxSize()
            .nestedScroll(topBarScrollBehavior.nestedScrollConnection),
        containerColor = MaterialTheme.colorScheme.background,
        snackbarHost = {
            SnackbarHost(
                hostState = snackbarHostState,
                modifier = Modifier
                    .navigationBarsPadding()
                    .padding(bottom = 88.dp),
            )
        },
        topBar = {
            LargeTopAppBar(
                title = {
                    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(
                            text = "ioquake3-rs",
                            style = MaterialTheme.typography.headlineLarge,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            HeaderStatusPill(
                                text = activeModLabel,
                                containerColor = MaterialTheme.colorScheme.secondaryContainer,
                                contentColor = MaterialTheme.colorScheme.onSecondaryContainer,
                                icon = null,
                            )
                            HeaderStatusPill(
                                text = if (hasPak0) "baseq3 ready" else "pak0.pk3 missing",
                                containerColor = if (hasPak0) {
                                    MaterialTheme.colorScheme.primaryContainer
                                } else {
                                    MaterialTheme.colorScheme.tertiaryContainer
                                },
                                contentColor = if (hasPak0) {
                                    MaterialTheme.colorScheme.onPrimaryContainer
                                } else {
                                    MaterialTheme.colorScheme.onTertiaryContainer
                                },
                                icon = if (hasPak0) Icons.Rounded.CheckCircle else Icons.Rounded.Warning,
                            )
                        }
                    }
                },
                colors = TopAppBarDefaults.topAppBarColors(
                    containerColor = MaterialTheme.colorScheme.background,
                    scrolledContainerColor = MaterialTheme.colorScheme.surfaceContainer,
                ),
                scrollBehavior = topBarScrollBehavior,
            )
        },
    ) { innerPadding ->
        val scrollModifier = Modifier.floatingToolbarVerticalNestedScroll(
            expanded = toolbarExpanded,
            onExpand = { toolbarExpanded = true },
            onCollapse = { toolbarExpanded = false },
        )

        Box(
            modifier = Modifier
                .fillMaxSize()
                .padding(top = innerPadding.calculateTopPadding()),
        ) {
            AnimatedContent(
                targetState = selectedTab,
                label = "launcher_tab_content",
            ) { tab ->
                when (tab) {
                    LauncherTab.PLAY -> PlayScreen(
                        config = config,
                        assets = assets,
                        scrollModifier = scrollModifier,
                        onUpdateConfig = ::updateConfig,
                        onLaunch = ::launchGame,
                        onImportPk3Click = { pk3FilesPicker.launch(arrayOf("*/*")) },
                        onOpenAssetsTab = { selectedTab = LauncherTab.ASSETS },
                    )

                    LauncherTab.ASSETS -> AssetsScreen(
                        config = config,
                        assets = assets,
                        isImporting = isImporting,
                        scrollModifier = scrollModifier,
                        onImportFiles = { pk3FilesPicker.launch(arrayOf("*/*")) },
                        onImportFolder = { folderPicker.launch(null) },
                        onRefresh = ::refreshAssets,
                        onSelectMod = { modName ->
                            updateConfig { it.copy(fsGame = if (modName == "baseq3") "" else modName) }
                        },
                        onShowMessage = { msg ->
                            scope.launch { snackbarHostState.showSnackbar(msg) }
                        },
                    )

                    LauncherTab.CONFIG -> ConfigScreen(
                        config = config,
                        scrollModifier = scrollModifier,
                        onUpdateConfig = ::updateConfig,
                        onResetDefaults = {
                            config = configStore.reset()
                            scope.launch { snackbarHostState.showSnackbar("Settings reset to defaults") }
                        },
                    )
                }
            }

            HorizontalFloatingToolbar(
                expanded = toolbarExpanded,
                colors = FloatingToolbarDefaults.vibrantFloatingToolbarColors(),
                floatingActionButton = {
                    FloatingToolbarDefaults.VibrantFloatingActionButton(
                        onClick = { launchGame() },
                    ) {
                        Icon(
                            imageVector = Icons.Rounded.PlayArrow,
                            contentDescription = "Launch Quake III",
                        )
                    }
                },
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .navigationBarsPadding()
                    .padding(bottom = 16.dp),
            ) {
                LauncherTab.entries.forEach { tab ->
                    val selected = selectedTab == tab
                    val containerColor by animateColorAsState(
                        targetValue = if (selected) {
                            MaterialTheme.colorScheme.primary
                        } else {
                            Color.Transparent
                        },
                        animationSpec = MaterialTheme.motionScheme.fastEffectsSpec<Color>(),
                        label = "tab_bg_${tab.name}",
                    )
                    val contentColor by animateColorAsState(
                        targetValue = if (selected) {
                            MaterialTheme.colorScheme.onPrimary
                        } else {
                            MaterialTheme.colorScheme.onPrimaryContainer
                        },
                        animationSpec = MaterialTheme.motionScheme.fastEffectsSpec<Color>(),
                        label = "tab_fg_${tab.name}",
                    )

                    Surface(
                        onClick = {
                            selectedTab = tab
                            toolbarExpanded = true
                        },
                        shape = CircleShape,
                        color = containerColor,
                        contentColor = contentColor,
                    ) {
                        Row(
                            modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Icon(
                                imageVector = tab.icon,
                                contentDescription = tab.label,
                                modifier = Modifier.size(20.dp),
                            )
                            if (selected) {
                                Spacer(modifier = Modifier.width(6.dp))
                                Text(
                                    text = tab.label,
                                    style = MaterialTheme.typography.labelLarge,
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun HeaderStatusPill(
    text: String,
    containerColor: Color,
    contentColor: Color,
    icon: ImageVector?,
) {
    Surface(
        shape = RoundedCornerShape(50),
        color = containerColor,
        contentColor = contentColor,
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            if (icon != null) {
                Icon(
                    imageVector = icon,
                    contentDescription = null,
                    modifier = Modifier.size(14.dp),
                )
            }
            Text(
                text = text,
                style = MaterialTheme.typography.labelMedium,
            )
        }
    }
}
