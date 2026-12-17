package com.fulldesk.app.ui

import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.fulldesk.app.nativebridge.FullDeskNative
import kotlin.math.hypot
import kotlin.math.roundToInt

data class VirtualSkillButton(
    val id: String,
    val label: String,
    val keyName: String,
    val normX: Float,
    val normY: Float,
)

private val DEFAULT_SKILL_BUTTONS = listOf(
    VirtualSkillButton("space", "跳跃", "SPACE", 0.87f, 0.78f),
    VirtualSkillButton("shift", "疾跑", "SHIFT", 0.77f, 0.84f),
    VirtualSkillButton("f", "交互 F", "F", 0.77f, 0.66f),
    VirtualSkillButton("e", "技能 E", "E", 0.87f, 0.59f),
    VirtualSkillButton("r", "换弹 R", "R", 0.68f, 0.74f),
    VirtualSkillButton("esc", "ESC", "ESC", 0.92f, 0.24f),
)

/**
 * 满血游戏悬浮层：左侧多点触控 8 向 WASD 虚拟摇杆 + 右侧可自由拖拽/持久化的自定义技能按键。
 */
@Composable
fun GamepadOverlay(
    editLayoutMode: Boolean,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val prefs = remember { context.getSharedPreferences("fulldesk_gamepad_layout", Context.MODE_PRIVATE) }
    val buttons = remember {
        mutableStateListOf<VirtualSkillButton>().apply {
            DEFAULT_SKILL_BUTTONS.forEach { def ->
                val sx = prefs.getFloat("${def.id}_x", def.normX).coerceIn(0.08f, 0.94f)
                val sy = prefs.getFloat("${def.id}_y", def.normY).coerceIn(0.14f, 0.90f)
                add(def.copy(normX = sx, normY = sy))
            }
        }
    }

    BoxWithConstraints(modifier = modifier.fillMaxSize()) {
        val density = LocalDensity.current
        val maxW = with(density) { maxWidth.toPx() }.coerceAtLeast(1f)
        val maxH = with(density) { maxHeight.toPx() }.coerceAtLeast(1f)

        // 左侧 8 向 WASD 虚拟摇杆
        WasdVirtualJoystick(
            modifier = Modifier
                .align(Alignment.BottomStart)
                .padding(start = 26.dp, bottom = 26.dp),
        )

        // 右侧可拖拽自定义虚拟按键（支持正常按下触发 HID 键码 + 编辑态拖动保存到 SharedPreferences）
        buttons.forEachIndexed { idx, btn ->
            val btnSizePx = with(density) { 58.dp.toPx() }
            val offsetX = (btn.normX * maxW - btnSizePx / 2f).roundToInt()
            val offsetY = (btn.normY * maxH - btnSizePx / 2f).roundToInt()
            var pressed by remember(btn.id) { mutableStateOf(false) }

            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .offset { IntOffset(offsetX, offsetY) }
                    .size(58.dp)
                    .clip(CircleShape)
                    .background(
                        when {
                            editLayoutMode -> Color(0x99F59E0B)
                            pressed -> Color(0xCC2563EB)
                            else -> Color(0x88111827)
                        }
                    )
                    .border(
                        width = if (editLayoutMode) 2.dp else 1.5.dp,
                        color = if (editLayoutMode) Color(0xFFFBBF24) else Color(0xAA93C5FD),
                        shape = CircleShape,
                    )
                    .pointerInput(btn.id, editLayoutMode) {
                        if (editLayoutMode) {
                            detectDragGestures { change, dragAmount ->
                                change.consume()
                                val cur = buttons[idx]
                                val nx = ((cur.normX * maxW + dragAmount.x) / maxW).coerceIn(0.08f, 0.94f)
                                val ny = ((cur.normY * maxH + dragAmount.y) / maxH).coerceIn(0.14f, 0.90f)
                                buttons[idx] = cur.copy(normX = nx, normY = ny)
                                prefs.edit()
                                    .putFloat("${cur.id}_x", nx)
                                    .putFloat("${cur.id}_y", ny)
                                    .apply()
                            }
                        } else {
                            awaitPointerEventScope {
                                while (true) {
                                    val event = awaitPointerEvent()
                                    val anyDown = event.changes.any { it.pressed }
                                    event.changes.forEach { it.consume() }
                                    if (anyDown && !pressed) {
                                        pressed = true
                                        FullDeskNative.nativeSendNamedKey(btn.keyName, true, 0)
                                    } else if (!anyDown && pressed) {
                                        pressed = false
                                        FullDeskNative.nativeSendNamedKey(btn.keyName, false, 0)
                                    }
                                }
                            }
                        }
                    },
            ) {
                Text(
                    text = btn.label,
                    color = Color.White,
                    fontSize = 11.sp,
                    fontWeight = FontWeight.SemiBold,
                )
            }
        }

        if (editLayoutMode) {
            Box(
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .padding(top = 56.dp)
                    .clip(RoundedCornerShape(999.dp))
                    .background(Color(0xDDF59E0B))
                    .padding(horizontal = 14.dp, vertical = 5.dp),
            ) {
                Text(
                    text = "拖动任意圆形按键自定义位置，位置自动保存",
                    color = Color(0xFF111827),
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Bold,
                )
            }
        }
    }
}

@Composable
private fun WasdVirtualJoystick(modifier: Modifier = Modifier) {
    val radiusDp = 64.dp
    val radiusPx = with(LocalDensity.current) { radiusDp.toPx() }
    var knobX by remember { mutableFloatStateOf(0f) }
    var knobY by remember { mutableFloatStateOf(0f) }
    val activeDirs = remember { mutableSetOf<String>() }

    fun syncDirections(nx: Float, ny: Float) {
        val deadzone = 0.25f
        val wanted = mutableSetOf<String>()
        if (ny < -deadzone) wanted.add("W")
        if (ny > deadzone) wanted.add("S")
        if (nx < -deadzone) wanted.add("A")
        if (nx > deadzone) wanted.add("D")

        val toRelease = activeDirs - wanted
        val toPress = wanted - activeDirs
        toRelease.forEach { FullDeskNative.nativeSendNamedKey(it, false, 0) }
        toPress.forEach { FullDeskNative.nativeSendNamedKey(it, true, 0) }
        activeDirs.clear()
        activeDirs.addAll(wanted)
    }

    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .size(radiusDp * 2)
            .clip(CircleShape)
            .background(Color(0x660F172A))
            .border(1.5.dp, Color(0x8893C5FD), CircleShape)
            .pointerInput(Unit) {
                awaitPointerEventScope {
                    while (true) {
                        val event = awaitPointerEvent()
                        val active = event.changes.firstOrNull { it.pressed }
                        event.changes.forEach { it.consume() }
                        if (active != null) {
                            val cx = size.width / 2f
                            val cy = size.height / 2f
                            val dx = active.position.x - cx
                            val dy = active.position.y - cy
                            val dist = hypot(dx, dy).coerceAtLeast(1f)
                            val clamped = dist.coerceAtMost(radiusPx * 0.72f)
                            knobX = dx / dist * clamped
                            knobY = dy / dist * clamped
                            syncDirections(knobX / (radiusPx * 0.72f), knobY / (radiusPx * 0.72f))
                        } else {
                            knobX = 0f
                            knobY = 0f
                            syncDirections(0f, 0f)
                        }
                    }
                }
            },
    ) {
        Text(
            text = "W",
            color = Color(0xAAFFFFFF),
            fontSize = 10.sp,
            modifier = Modifier
                .align(Alignment.TopCenter)
                .padding(top = 6.dp),
        )
        Text(
            text = "S",
            color = Color(0xAAFFFFFF),
            fontSize = 10.sp,
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .padding(bottom = 6.dp),
        )
        Text(
            text = "A",
            color = Color(0xAAFFFFFF),
            fontSize = 10.sp,
            modifier = Modifier
                .align(Alignment.CenterStart)
                .padding(start = 8.dp),
        )
        Text(
            text = "D",
            color = Color(0xAAFFFFFF),
            fontSize = 10.sp,
            modifier = Modifier
                .align(Alignment.CenterEnd)
                .padding(end = 8.dp),
        )
        Box(
            modifier = Modifier
                .offset { IntOffset(knobX.roundToInt(), knobY.roundToInt()) }
                .size(46.dp)
                .clip(CircleShape)
                .background(Color(0xCC3B82F6))
                .border(2.dp, Color.White, CircleShape),
        )
    }
}
