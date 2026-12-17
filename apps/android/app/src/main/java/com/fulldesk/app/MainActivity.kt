package com.fulldesk.app

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.fulldesk.app.media.MediaCodecVideoRenderer
import com.fulldesk.app.nativebridge.FullDeskNative
import com.fulldesk.app.ui.RemoteSessionScreen
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject

class MainActivity : ComponentActivity() {
    private val videoRenderer = MediaCodecVideoRenderer()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        FullDeskNative.ensureLoaded()

        setContent {
            MaterialTheme(
                colorScheme = darkColorScheme(
                    primary = Color(0xFF3B82F6),
                    background = Color(0xFF0B101B),
                    surface = Color(0xFF111827),
                ),
            ) {
                FullDeskMobileRoot(
                    renderer = videoRenderer,
                    onCopyRemoteClipboard = { text ->
                        val cm = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                        cm?.setPrimaryClip(ClipData.newPlainText("FullDesk", text))
                    },
                )
            }
        }
    }

    override fun onDestroy() {
        super.onDestroy()
        FullDeskNative.nativeDisconnect()
        videoRenderer.release()
    }
}

@Composable
private fun FullDeskMobileRoot(
    renderer: MediaCodecVideoRenderer,
    onCopyRemoteClipboard: (String) -> Unit,
) {
    val context = LocalContext.current
    val prefs = remember { context.getSharedPreferences("fulldesk_mobile_prefs", Context.MODE_PRIVATE) }
    val scope = rememberCoroutineScope()

    var targetInput by remember { mutableStateOf(prefs.getString("last_target", "") ?: "") }
    var credentialInput by remember { mutableStateOf("") }
    var relayUrlInput by remember { mutableStateOf(prefs.getString("custom_relay", "") ?: "") }
    var preferHevc by remember { mutableStateOf(prefs.getBoolean("prefer_hevc", true)) }
    var viewOnly by remember { mutableStateOf(false) }

    var connecting by remember { mutableStateOf(false) }
    var inSession by remember { mutableStateOf(false) }
    var statusText by remember { mutableStateOf("就绪 · Iroh QUIC 端到端加密") }
    var errorText by remember { mutableStateOf<String?>(null) }

    val engineVersion = remember {
        if (FullDeskNative.ensureLoaded()) {
            runCatching { FullDeskNative.nativeVersion() }.getOrDefault("FullDesk Mobile v1.0.0")
        } else {
            "未加载原生库（请通过 CI 或 cargo-ndk 编译 arm64-v8a）"
        }
    }

    if (inSession) {
        RemoteSessionScreen(
            renderer = renderer,
            statusText = statusText,
            onDisconnect = {
                inSession = false
                statusText = "已断开连接"
                scope.launch(Dispatchers.IO) {
                    FullDeskNative.nativeDisconnect()
                }
            },
        )
        return
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color(0xFF0B101B))
            .statusBarsPadding(),
    ) {
        Column(
            verticalArrangement = Arrangement.spacedBy(14.dp),
            modifier = Modifier
                .fillMaxSize()
                .verticalScroll(rememberScrollState())
                .padding(20.dp),
        ) {
            Text(
                text = "FullDesk · 满血远控",
                color = Color.White,
                fontSize = 24.sp,
                fontWeight = FontWeight.Bold,
            )
            Text(
                text = "原生 Rust QUIC P2P + MediaCodec 零拷贝硬解 + 8 向游戏手柄",
                color = Color(0xFF94A3B8),
                fontSize = 13.sp,
            )

            Column(
                verticalArrangement = Arrangement.spacedBy(12.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(16.dp))
                    .background(Color(0xFF111827))
                    .border(1.dp, Color(0xFF1E293B), RoundedCornerShape(16.dp))
                    .padding(16.dp),
            ) {
                Row(
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        text = "快速连接远端电脑",
                        color = Color.White,
                        fontSize = 16.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    OutlinedButton(
                        onClick = {
                            val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                            val clip = cm?.primaryClip?.getItemAt(0)?.coerceToText(context)?.toString()
                            if (!clip.isNullOrBlank()) {
                                targetInput = clip
                                if (FullDeskNative.ensureLoaded()) {
                                    runCatching {
                                        val parsed = JSONObject(FullDeskNative.nativeParseTarget(clip))
                                        if (parsed.optBoolean("ok")) {
                                            val t = parsed.getJSONObject("target")
                                            targetInput = t.optString("ticket_or_endpoint", clip)
                                            val pin = t.optString("extracted_pin", "")
                                            if (pin.isNotBlank()) credentialInput = pin
                                            errorText = null
                                        }
                                    }
                                }
                            }
                        },
                    ) {
                        Text("粘贴口令自动识别", fontSize = 12.sp)
                    }
                }

                OutlinedTextField(
                    value = targetInput,
                    onValueChange = { targetInput = it },
                    label = { Text("对端协助票据（nnd1:...）或 EndpointId") },
                    modifier = Modifier.fillMaxWidth(),
                    maxLines = 3,
                )

                OutlinedTextField(
                    value = credentialInput,
                    onValueChange = { credentialInput = it },
                    label = { Text("6 位临时验证码或无人值守密码（免密邻居可留空）") },
                    modifier = Modifier.fillMaxWidth(),
                    singleLine = true,
                )

                OutlinedTextField(
                    value = relayUrlInput,
                    onValueChange = { relayUrlInput = it },
                    label = { Text("可选：自建 FullDesk 中继地址（留空默认 N0 全球中继）") },
                    modifier = Modifier.fillMaxWidth(),
                    singleLine = true,
                )

                Row(
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text("优先 HEVC (H.265) 硬件解码（更省流量）", color = Color(0xFFCBD5E1), fontSize = 13.sp)
                    Switch(checked = preferHevc, onCheckedChange = { preferHevc = it })
                }

                Row(
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text("仅观看模式（不注入触控与键鼠）", color = Color(0xFFCBD5E1), fontSize = 13.sp)
                    Switch(checked = viewOnly, onCheckedChange = { viewOnly = it })
                }

                if (errorText != null) {
                    Text(
                        text = errorText ?: "",
                        color = Color(0xFFF87171),
                        fontSize = 12.sp,
                    )
                }

                Button(
                    enabled = !connecting && targetInput.isNotBlank(),
                    colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF2563EB)),
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(48.dp),
                    onClick = {
                        if (!FullDeskNative.ensureLoaded()) {
                            errorText = "未找到原生库 libfulldesk_mobile_ffi.so，请下载官方 Release APK"
                            return@Button
                        }
                        connecting = true
                        errorText = null
                        prefs.edit()
                            .putString("last_target", targetInput.trim())
                            .putString("custom_relay", relayUrlInput.trim())
                            .putBoolean("prefer_hevc", preferHevc)
                            .apply()

                        val cfgJson = JSONObject().apply {
                            put("target", targetInput.trim())
                            put("credential", credentialInput.trim())
                            if (relayUrlInput.isNotBlank()) {
                                put("custom_relay_url", relayUrlInput.trim())
                            }
                            put("prefer_hevc", preferHevc)
                            put("view_only", viewOnly)
                            put("max_width", 1920)
                            put("max_height", 1080)
                            put("max_fps", 60)
                        }.toString()

                        val listener = object : FullDeskNative.SessionListener {
                            override fun onVideoFrame(
                                frameSeq: Long,
                                timestampUs: Long,
                                displayId: Int,
                                codecId: Int,
                                isKeyframe: Boolean,
                                payload: ByteArray,
                            ) {
                                renderer.submitFrame(codecId, timestampUs, isKeyframe, payload)
                            }

                            override fun onClipboardText(text: String) {
                                scope.launch(Dispatchers.Main) {
                                    onCopyRemoteClipboard(text)
                                }
                            }

                            override fun onStateChanged(phase: String, detail: String) {
                                scope.launch(Dispatchers.Main) {
                                    statusText = detail
                                    if (phase == "closed" || phase == "disconnected") {
                                        inSession = false
                                    }
                                }
                            }
                        }

                        scope.launch(Dispatchers.IO) {
                            val replyRaw = FullDeskNative.nativeConnect(cfgJson, listener)
                            val reply = runCatching { JSONObject(replyRaw) }.getOrNull()
                            withContext(Dispatchers.Main) {
                                connecting = false
                                if (reply?.optBoolean("ok") == true) {
                                    inSession = true
                                } else {
                                    errorText = reply?.optString("error") ?: "连接失败：$replyRaw"
                                }
                            }
                        }
                    },
                ) {
                    if (connecting) {
                        CircularProgressIndicator(
                            color = Color.White,
                            strokeWidth = 2.dp,
                            modifier = Modifier.padding(end = 10.dp),
                        )
                        Text("正在 P2P 握手建链…")
                    } else {
                        Text("立即发起满血远控", fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
                    }
                }
            }

            Spacer(modifier = Modifier.height(4.dp))
            Text(
                text = "内核版本：$engineVersion",
                color = Color(0xFF64748B),
                fontSize = 11.sp,
            )
            Text(
                text = "提示：iOS 设备或免安装手机场景也可直接访问自建服务端 /web/ 打开 FullDesk PWA 触控版。",
                color = Color(0xFF64748B),
                fontSize = 11.sp,
            )
        }
    }
}
