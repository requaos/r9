package io.r9.term

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.view.inputmethod.InputMethodManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

class MainActivity : ComponentActivity() {
    private lateinit var host: AndroidPlatformHost
    private lateinit var enrollment: EnrollmentCoordinator

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        host = AndroidPlatformHost(this)
        enrollment = EnrollmentCoordinator(this, host)
        val loaded = runCatching { NativeBridge.nativeInit(host) }.getOrDefault(false)
        setContent {
            R9TermTheme {
                R9TermApp(
                    nativeReady = loaded,
                    host = host,
                    enrollment = enrollment,
                )
            }
        }
        runCatching {
            startForegroundService(Intent(this, R9SessionService::class.java))
        }
    }

    override fun onDestroy() {
        host.release()
        super.onDestroy()
    }
}

private val RioCream = Color(0xFFFFF8E6)
private val RioTeal = Color(0xFF55AAAA)

@Composable
private fun R9TermTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = lightColorScheme(
            primary = RioTeal,
            onPrimary = Color.White,
            background = RioCream,
            surface = RioCream,
        ),
        content = content,
    )
}

@Composable
private fun R9TermApp(
    nativeReady: Boolean,
    host: AndroidPlatformHost,
    enrollment: EnrollmentCoordinator,
) {
    val context = LocalContext.current
    val managed = context.getSystemService(android.content.RestrictionsManager::class.java)
        ?.applicationRestrictions
    val certified = managed?.keySet()?.any { it.startsWith("r9_") } == true
    val scope = rememberCoroutineScope()
    var sessionId by remember { mutableIntStateOf(0) }
    var pendingOfflineUri by remember { mutableStateOf<String?>(null) }
    var status by remember { mutableStateOf(when {
        !nativeReady -> "JNI library missing"
        certified -> "managed profile"
        else -> "scan a QR to enroll"
    }) }
    var scanner by remember { mutableStateOf(false) }
    var enrollmentState by remember { mutableStateOf(enrollment.load()) }
    var userName by remember { mutableStateOf(enrollmentState?.user ?: "glenn") }
    var surfaceView by remember { mutableStateOf<RioSurfaceView?>(null) }

    val safPicker = rememberLauncherForActivityResult(
        ActivityResultContracts.OpenDocumentTree(),
    ) { uri ->
        if (uri != null) {
            host.setSafRoot(uri)
            status = "SAF root: ${host.safRootLabel() ?: uri}"
        }
    }
    val notificationPermission = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { }
    val offlinePicker = rememberLauncherForActivityResult(
        ActivityResultContracts.OpenDocument(),
    ) { uri ->
        val scanUri = pendingOfflineUri
        pendingOfflineUri = null
        if (uri == null || scanUri == null) {
            status = "offline enrollment cancelled"
            return@rememberLauncherForActivityResult
        }
        status = "verifying offline enrollment file..."
        scope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching {
                    val bytes = context.contentResolver.openInputStream(uri)?.use { it.readBytes() }
                        ?: throw java.io.IOException("could not read enrollment file")
                    enrollment.enroll(scanUri, userName, offlineBundle = bytes)
                }
            }
            result.onSuccess {
                enrollmentState = it
                status = "enrolled ${it.domain} (SAS checked)"
            }.onFailure {
                status = "enrollment refused: ${it.message}"
            }
        }
    }

    Column(modifier = Modifier.fillMaxSize().background(RioCream)) {
        Row(
            modifier = Modifier.fillMaxWidth().padding(8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Text("r9term", fontSize = 18.sp, color = RioTeal)
            Text(
                text = "| ${if (certified) managed?.getString("r9_domain") ?: "unconfigured" else enrollmentState?.domain ?: "local"} | $status",
                fontSize = 12.sp,
                modifier = Modifier.weight(1f),
            )
            if (!certified) Button(onClick = { scanner = true }) { Text("QR") }
        }

        Row(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            OutlinedTextField(
                value = userName,
                onValueChange = { userName = it },
                label = { Text("remote user") },
                singleLine = true,
                modifier = Modifier.weight(1f),
            )
            Button(
                enabled = nativeReady && (certified || enrollmentState != null) && sessionId == 0,
                onClick = {
                    val record = enrollmentState
                    status = "connecting..."
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
                        ContextCompat.checkSelfPermission(
                            context,
                            Manifest.permission.POST_NOTIFICATIONS,
                        ) != PackageManager.PERMISSION_GRANTED
                    ) {
                        notificationPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
                    }
                    scope.launch {
                        val outcome = withContext(Dispatchers.IO) {
                            runCatching {
                                if (certified) {
                                    val config = requireNotNull(managed)
                                    return@runCatching NativeBridge.nativeConnectProfile(
                                        requireNotNull(config.getString("r9_endpoint")),
                                        requireNotNull(config.getString("r9_domain")),
                                        userName,
                                        requireNotNull(config.getString("r9_profile")),
                                        requireNotNull(config.getString("r9_factotum_rpc")),
                                    )
                                }
                                requireNotNull(record)
                                val key = enrollment.privateKey(record)
                                    ?: error("no sealed domain key")
                                try {
                                    val userCred = enrollment.credentialBytes(record.userCredDigestHex)
                                        ?: error("missing user credential companion")
                                    val gatewayCred = enrollment.credentialBytes(record.gatewayCredDigestHex)
                                        ?: error("missing gateway credential companion")
                                    val rootPin = hexToBytes(record.rootIssuerHex) +
                                        hexToBytes(record.rootEd25519PubHex)
                                    NativeBridge.nativeConnect(
                                        record.endpoint,
                                        record.domain,
                                        userName,
                                        key,
                                        userCred,
                                        gatewayCred,
                                        record.rootKid,
                                        rootPin,
                                        record.observedEpoch,
                                        null,
                                    )
                                } finally {
                                    key.fill(0)
                                }
                            }
                        }
                        val id = outcome.getOrNull() ?: 0
                        sessionId = id.coerceAtLeast(0)
                        status = if (id > 0) {
                            "session $id connected"
                        } else {
                            NativeBridge.nativeLastError() ?: "connect refused"
                        }
                        if (id > 0) {
                            surfaceView?.attachSession(id)
                        }
                    }
                },
            ) { Text(if (sessionId > 0) "Live" else "Connect") }
            Button(
                enabled = sessionId > 0,
                onClick = {
                    NativeBridge.nativeDisconnect(sessionId)
                    surfaceView?.detachSession()
                    sessionId = 0
                    status = "disconnected"
                },
            ) { Text("Hangup") }
            Button(onClick = { safPicker.launch(null) }) { Text("SAF") }
        }

        AndroidView(
            modifier = Modifier.fillMaxWidth().weight(1f),
            factory = { ctx ->
                RioSurfaceView(ctx).also { view ->
                    surfaceView = view
                    if (sessionId > 0) view.attachSession(sessionId)
                }
            },
            update = { view ->
                surfaceView = view
                if (sessionId > 0) view.attachSession(sessionId) else view.detachSession()
            },
        )

        ChordAccessoryBar(
            b1Latched = false,
            b2Mode = 0,
            b3Mode = 0,
            onToggleB1Latch = {
                if (sessionId > 0) {
                    NativeBridge.nativeToggleB1Latch(sessionId, SystemClock.uptimeMillis())
                }
            },
            onTapB2 = {
                if (sessionId > 0) {
                    NativeBridge.nativeSendChordModifier(
                        sessionId,
                        NativeBridge.P9_BTN_2,
                        SystemClock.uptimeMillis(),
                    )
                }
            },
            onTapB3 = {
                if (sessionId > 0) {
                    NativeBridge.nativeSendChordModifier(
                        sessionId,
                        NativeBridge.P9_BTN_3,
                        SystemClock.uptimeMillis(),
                    )
                }
            },
            onSendRune = { rune ->
                if (sessionId > 0) NativeBridge.nativeSendKeyRune(sessionId, rune)
            },
            onSyncSnarf = {
                if (sessionId > 0) NativeBridge.nativeSyncSnarf(sessionId)
            },
            onScroll = { ticks ->
                if (sessionId > 0) {
                    val (x, y) = surfaceView?.viewportCenter() ?: (0 to 0)
                    NativeBridge.nativeSendScroll(
                        sessionId,
                        x,
                        y,
                        ticks,
                        SystemClock.uptimeMillis(),
                    )
                }
            },
            onPickSaf = { safPicker.launch(null) },
        )

        Row(
            modifier = Modifier.fillMaxWidth().padding(6.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Button(
                enabled = sessionId > 0,
                onClick = {
                    surfaceView?.let { view ->
                        view.focusTerminalForIme()
                        context.getSystemService(InputMethodManager::class.java)
                            ?.showSoftInput(view, InputMethodManager.SHOW_IMPLICIT)
                    }
                },
            ) { Text("Keys") }
            Button(
                enabled = enrollmentState != null,
                onClick = {
                    enrollment.clear()
                    enrollmentState = null
                    status = "enrollment cleared"
                },
            ) { Text("Forget") }
        }
    }

    if (scanner) {
        QrEnrollmentScreen(
            onDecoded = { uri ->
                scanner = false
                status = "verifying invitation..."
                scope.launch {
                    val kind = withContext(Dispatchers.IO) {
                        runCatching { enrollment.preview(uri)?.optString("kind") }.getOrNull()
                    }
                    if (kind == "offline-file") {
                        pendingOfflineUri = uri
                        offlinePicker.launch(arrayOf("*/*"))
                    } else {
                        val result = withContext(Dispatchers.IO) {
                            runCatching { enrollment.enroll(uri, userName) }
                        }
                        result.onSuccess {
                            enrollmentState = it
                            status = "enrolled ${it.domain} (SAS checked)"
                        }.onFailure {
                            status = "enrollment refused: ${it.message}"
                        }
                    }
                }
            },
            onClose = { scanner = false },
        )
    }
}

private fun hexToBytes(hex: String): ByteArray {
    require(hex.length % 2 == 0) { "odd hex length" }
    return ByteArray(hex.length / 2) { index ->
        hex.substring(index * 2, index * 2 + 2).toInt(16).toByte()
    }
}
