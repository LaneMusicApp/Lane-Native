package com.therikky.lane.nativeapp

import android.content.ComponentName
import android.content.Intent
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.session.MediaController
import androidx.media3.session.SessionToken
import androidx.core.content.ContextCompat
import kotlinx.coroutines.delay

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            val dark = isSystemInDarkTheme()
            val colors = if (Build.VERSION.SDK_INT >= 31) {
                if (dark) dynamicDarkColorScheme(this) else dynamicLightColorScheme(this)
            } else if (dark) darkColorScheme() else lightColorScheme()
            MaterialTheme(colorScheme = colors, shapes = Shapes(large = RoundedCornerShape(28.dp), extraLarge = RoundedCornerShape(32.dp))) {
                OryvaScreen()
            }
        }
    }
}

@Composable
private fun OryvaScreen() {
    val context = LocalContext.current
    var controller by remember { mutableStateOf<MediaController?>(null) }
    var url by remember { mutableStateOf("") }
    var playing by remember { mutableStateOf(false) }
    var position by remember { mutableLongStateOf(0) }
    var duration by remember { mutableLongStateOf(0) }
    var current by remember { mutableStateOf("Nothing playing") }
    var queue by remember { mutableStateOf(emptyList<MediaItem>()) }
    var error by remember { mutableStateOf<String?>(null) }
    DisposableEffect(Unit) {
        val future = MediaController.Builder(context, SessionToken(context, ComponentName(context, PlaybackService::class.java))).buildAsync()
        future.addListener({ runCatching { future.get() }.onSuccess { controller = it }.onFailure { error = it.message } }, ContextCompat.getMainExecutor(context))
        onDispose { MediaController.releaseFuture(future) }
    }
    LaunchedEffect(controller) {
        while (true) {
            controller?.let { p ->
                playing = p.isPlaying
                position = p.currentPosition.coerceAtLeast(0)
                duration = p.duration.coerceAtLeast(0)
                current = p.currentMediaItem?.mediaMetadata?.title?.toString() ?: "Nothing playing"
                queue = (0 until p.mediaItemCount).map { p.getMediaItemAt(it) }
                error = p.playerError?.message
            }
            delay(300)
        }
    }
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
        controller?.let { p ->
            uris.forEach { uri ->
                runCatching { context.contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION) }
                val name = context.contentResolver.query(uri, arrayOf(android.provider.OpenableColumns.DISPLAY_NAME), null, null, null)?.use { if (it.moveToFirst()) it.getString(0) else null } ?: "Audio"
                p.addMediaItem(MediaItem.Builder().setUri(uri).setMediaMetadata(MediaMetadata.Builder().setTitle(name).build()).build())
            }
            if (uris.isNotEmpty()) { p.prepare(); p.play() }
        }
    }
    Scaffold { padding ->
        Column(Modifier.fillMaxSize().padding(padding).padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Icon(
                painter = painterResource(R.drawable.oryva_horizontal),
                contentDescription = stringResource(R.string.app_name),
                modifier = Modifier.size(188.dp, 48.dp),
                tint = MaterialTheme.colorScheme.onBackground
            )
            Text("Your music", style = MaterialTheme.typography.titleLarge)
            Button(onClick = { picker.launch(arrayOf("audio/*")) }, enabled = controller != null, modifier = Modifier.fillMaxWidth()) { Text("Open audio files") }
            OutlinedTextField(value = url, onValueChange = { url = it }, label = { Text("Audio stream URL") }, singleLine = true, modifier = Modifier.fillMaxWidth(), shape = RoundedCornerShape(28.dp))
            Button(onClick = {
                controller?.let { p ->
                    p.addMediaItem(MediaItem.Builder().setUri(url.trim()).setMediaMetadata(MediaMetadata.Builder().setTitle(url.trim()).build()).build())
                    p.prepare(); p.play(); url = ""
                }
            }, enabled = controller != null && url.trim().startsWith("https://"), modifier = Modifier.fillMaxWidth()) { Text("Add stream") }
            Text("Queue", style = MaterialTheme.typography.headlineSmall)
            LazyColumn(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                itemsIndexed(queue) { index, item ->
                    Card(onClick = { controller?.let { it.seekTo(index, 0); it.play() } }, shape = RoundedCornerShape(28.dp), modifier = Modifier.fillMaxWidth()) {
                        Text(item.mediaMetadata.title?.toString() ?: "Audio", Modifier.padding(20.dp))
                    }
                }
            }
            Card(shape = RoundedCornerShape(32.dp), colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.secondaryContainer)) {
                Column(Modifier.fillMaxWidth().padding(20.dp)) {
                    Text(current, style = MaterialTheme.typography.titleLarge, maxLines = 2)
                    Slider(value = position.toFloat().coerceIn(0f, duration.coerceAtLeast(1).toFloat()), onValueChange = { controller?.seekTo(it.toLong()) }, valueRange = 0f..duration.coerceAtLeast(1).toFloat(), enabled = duration > 0)
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceEvenly) {
                        TextButton(onClick = { controller?.seekToPreviousMediaItem() }) { Text("Previous") }
                        Button(onClick = { controller?.let { if (it.isPlaying) it.pause() else it.play() } }) { Text(if (playing) "Pause" else "Play") }
                        TextButton(onClick = { controller?.seekToNextMediaItem() }) { Text("Next") }
                    }
                    error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                }
            }
        }
    }
}
