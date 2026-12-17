package com.fulldesk.app.ui

import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.pm.ActivityInfo
import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import com.fulldesk.app.media.MediaCodecVideoRenderer
import com.fulldesk.app.nativebridge.FullDeskNative
import kotlinx.coroutines.delay
import org.json.JSONObject

/**
 * 全屏原生远程桌面会话界面：
 * - `SurfaceView` + `MediaCodec` 硬件零拷贝解码；
 * - 触控直点 / 触控板相对光标双模式一键切换；
 * - 横竖屏锁定、一键同步手机剪贴板、中文输入法文本直发、游戏手柄悬浮层与实时 RTT/路径 HUD。
 */
@Composable
fun RemoteSessionScreen(
    renderer: MediaCodecVideoRenderer,
    statusText: String,
    onDisconnect: () -> Unit,
) {
    val context = LocalContext.current
    val activity = context as? Activity

    var touchpadMode by remember { mutableStateOf(false) }
    var gamepadVisible by remember { mutableStateOf(false) }
    var editGamepadLayout by remember { mutableStateOf(false) }
    var landscapeLocked by remember { mutableStateOf(true) }
    var showTextDialog by remember { mutableStateOf(false) }
    var textInput by remember { mutableStateOf("") }
    var hudSummary by remember { mutableStateOf(statusText) }

    LaunchedEffect(landscapeLocked) {
        activity?.requestedOrientation = if (landscapeLocked) {
            ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
        } else {
            ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        }
    }

    DisposableEffect(Unit) {
        onDispose {
            activity?.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        }
    }

    LaunchedEffect(Unit) {
        while (true) {
            runCatching {
                val raw = FullDeskNative.nativeStatsJson()
                val obj = JSONObject(raw)
                val path = obj.optString("path_kind", "探测中")
                val rtt = obj.optInt("rtt_ms", 0)
                val codec = obj.optString("codec", "H.264")
                val w = obj.optInt("video_width", 0)
                val h = obj.optInt("video_height", 0)
                val res = if (w > 0 && h > 0) "${w}×${h}" else "协商中"
                hudSummary = "$path · ${rtt}ms · $codec $res"
            }
            delay(800)
        }
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color.Black),
    ) {
        // 底层硬件视频渲染面 + 触控手势捕获
        AndroidView(
            factory = { ctx ->
                SurfaceView(ctx).apply {
                    holder.addCallback(object : SurfaceHolder.Callback {
                        override fun surfaceCreated(holder: SurfaceHolder) {
                            renderer.attachSurface(holder.surface)
                            FullDeskNative.nativeRequestIdr()
                        }

                        override fun surfaceChanged(
                            holder: SurfaceHolder,
                            format: Int,
                            width: Int,
                            height: Int,
                        ) {
                            renderer.attachSurface(holder.surface)
                            FullDeskNative.nativeRequestIdr()
                        }

                        override fun surfaceDestroyed(holder: SurfaceHolder) {
                            renderer.attachSurface(null)
                        }
                    })
                }
            },
            modifier = Modifier
                .fillMaxSize()
                .pointerInput(touchpadMode) {
                    detectTapGestures(
                        onTap = { offset ->
                            val x = (offset.x / size.width.coerceAtLeast(1)).coerceIn(0f, 1f)
                            val y = (offset.y / size.height.coerceAtLeast(1)).coerceIn(0f, 1f)
                            if (touchpadMode) {
                                FullDeskNative.nativeSendMouseButton(0, true, false, 0f, 0f)
                                FullDeskNative.nativeSendMouseButton(0, false, false, 0f, 0f)
                            } else {
                                FullDeskNative.nativeSendMouseMove(x, y)
                                FullDeskNative.nativeSendMouseButton(0, true, true, x, y)
                                FullDeskNative.nativeSendMouseButton(0, false, true, x, y)
                            }
                        },
                        onDoubleTap = { offset ->
                            val x = (offset.x / size.width.coerceAtLeast(1)).coerceIn(0f, 1f)
                            val y = (offset.y / size.height.coerceAtLeast(1)).coerceIn(0f, 1f)
                            repeat(2) {
                                FullDeskNative.nativeSendMouseButton(0, true, !touchpadMode, x, y)
                                FullDeskNative.nativeSendMouseButton(0, false, !touchpadMode, x, y)
                            }
                        },
                        onLongPress = { offset ->
                            val x = (offset.x / size.width.coerceAtLeast(1)).coerceIn(0f, 1f)
                            val y = (offset.y / size.height.coerceAtLeast(1)).coerceIn(0f, 1f)
                            FullDeskNative.nativeSendMouseButton(1, true, !touchpadMode, x, y)
                            FullDeskNative.nativeSendMouseButton(1, false, !touchpadMode, x, y)
                        },
                    )
                }
                .pointerInput(touchpadMode) {
                    detectDragGestures(
                        onDragStart = { start ->
                            if (!touchpadMode) {
                                val x = (start.x / size.width.coerceAtLeast(1)).coerceIn(0f, 1f)
                                val y = (start.y / size.height.coerceAtLeast(1)).coerceIn(0f, 1f)
                                FullDeskNative.nativeSendMouseMove(x, y)
                                FullDeskNative.nativeSendMouseButton(0, true, true, x, y)
                            }
                        },
                        onDragEnd = {
                            if (!touchpadMode) {
                                FullDeskNative.nativeSendMouseButton(0, false, false, 0f, 0f)
                            }
                        },
                        onDragCancel = {
                            if (!touchpadMode) {
                                FullDeskNative.nativeSendMouseButton(0, false, false, 0f, 0f)
                            }
                        },
                        onDrag = { change, dragAmount ->
                            change.consume()
                            if (touchpadMode) {
                                val dx = (dragAmount.x * 1.4f).toInt().coerceIn(-32000, 32000).toShort()
                                val dy = (dragAmount.y * 1.4f).toInt().coerceIn(-32000, 32000).toShort()
                                FullDeskNative.nativeSendMouseRelative(dx, dy)
                            } else {
                                val x = (change.position.x / size.width.coerceAtLeast(1)).coerceIn(0f, 1f)
                                val y = (change.position.y / size.height.coerceAtLeast(1)).coerceIn(0f, 1f)
                                FullDeskNative.nativeSendMouseMove(x, y)
                            }
                        },
                    )
                },
        )

        // 满血虚拟手柄悬浮层
        if (gamepadVisible) {
            GamepadOverlay(editLayoutMode = editGamepadLayout)
        }

        // 顶部浮动控制胶囊（单行紧凑、极低遮挡）
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier
                .align(Alignment.TopCenter)
                .statusBarsPadding()
                .padding(top = 8.dp, start = 10.dp, end = 10.dp)
                .clip(RoundedCornerShape(999.dp))
                .background(Color(0xCC0F172A))
                .border(1.dp, Color(0x4460A5FA), RoundedCornerShape(999.dp))
                .padding(horizontal = 10.dp, vertical = 5.dp),
        ) {
            Text(
                text = hudSummary,
                color = Color(0xFFE2E8F0),
                fontSize = 11.sp,
                fontWeight = FontWeight.Medium,
            )
            HudChip(
                label = if (touchpadMode) "触控板" else "直点",
                active = touchpadMode,
                onClick = { touchpadMode = !touchpadMode },
            )
            HudChip(
                label = "手柄",
                active = gamepadVisible,
                onClick = {
                    gamepadVisible = !gamepadVisible
                    if (!gamepadVisible) editGamepadLayout = false
                },
            )
            if (gamepadVisible) {
                HudChip(
                    label = if (editGamepadLayout) "完成布局" else "改键位",
                    active = editGamepadLayout,
                    onClick = { editGamepadLayout = !editGamepadLayout },
                )
            }
            HudChip(
                label = if (landscapeLocked) "横屏锁" else "自由转",
                active = landscapeLocked,
                onClick = { landscapeLocked = !landscapeLocked },
            )
            HudChip(
                label = "输文字",
                active = false,
                onClick = { showTextDialog = true },
            )
            HudChip(
                label = "传剪贴板",
                active = false,
                onClick = {
                    val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                    val text = cm?.primaryClip?.getItemAt(0)?.coerceToText(context)?.toString()
                    if (!text.isNullOrEmpty()) {
                        FullDeskNative.nativeSendClipboard(text)
                    }
                },
            )
            HudChip(
                label = "刷新帧",
                active = false,
                onClick = { FullDeskNative.nativeRequestIdr() },
            )
            HudChip(
                label = "断开",
                active = false,
                danger = true,
                onClick = onDisconnect,
            )
        }
    }

    if (showTextDialog) {
        AlertDialog(
            onDismissRequest = { showTextDialog = false },
            title = { Text("发送文字到远端电脑") },
            text = {
                OutlinedTextField(
                    value = textInput,
                    onValueChange = { textInput = it },
                    placeholder = { Text("支持中文、英文与符号，直输当前焦点输入框") },
                    singleLine = false,
                )
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        if (textInput.isNotEmpty()) {
                            FullDeskNative.nativeSendUnicodeText(textInput)
                            textInput = ""
                        }
                        showTextDialog = false
                    },
                ) {
                    Text("发送")
                }
            },
            dismissButton = {
                TextButton(onClick = { showTextDialog = false }) {
                    Text("取消")
                }
            },
        )
    }
}

@Composable
private fun HudChip(
    label: String,
    active: Boolean,
    danger: Boolean = false,
    onClick: () -> Unit,
) {
    val bg = when {
        danger -> Color(0xCCDC2626)
        active -> Color(0xCC2563EB)
        else -> Color(0x881E293B)
    }
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(999.dp))
            .background(bg)
            .pointerInput(label) {
                detectTapGestures(onTap = { onClick() })
            }
            .padding(horizontal = 9.dp, vertical = 4.dp),
    ) {
        Text(
            text = label,
            color = Color.White,
            fontSize = 11.sp,
            fontWeight = FontWeight.SemiBold,
        )
    }
}
