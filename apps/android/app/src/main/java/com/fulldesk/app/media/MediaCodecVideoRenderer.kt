package com.fulldesk.app.media

import android.media.MediaCodec
import android.media.MediaFormat
import android.os.Build
import android.view.Surface
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

/**
 * Android 零拷贝硬件视频解码渲染器（`MediaCodec` 直接绑定 `SurfaceView`）。
 *
 * - 支持 H.264 (`codecId = 1`)、HEVC (`codecId = 2`) 与 AV1 (`codecId = 3`)；
 * - Android 11+ 自动开启 `KEY_LOW_LATENCY = 1` 与最高实时解码优先级，显著降低端到端画面延迟；
 * - 横竖屏 Surface 重建或编码器热切换时自动等待下一个 IDR 关键帧并无花屏重启管线。
 */
class MediaCodecVideoRenderer {
    private val lock = ReentrantLock()
    private var surface: Surface? = null
    private var codec: MediaCodec? = null
    private var activeCodecId: Int = -1
    private var waitingForKeyframe: Boolean = true
    private val bufferInfo = MediaCodec.BufferInfo()

    fun attachSurface(newSurface: Surface?) {
        lock.withLock {
            releaseCodecLocked()
            surface = newSurface
            waitingForKeyframe = true
        }
    }

    fun submitFrame(
        codecId: Int,
        timestampUs: Long,
        isKeyframe: Boolean,
        payload: ByteArray,
    ) {
        if (payload.isEmpty()) return
        lock.withLock {
            val targetSurface = surface ?: return
            if (!targetSurface.isValid) return

            if (codec == null || activeCodecId != codecId) {
                if (!isKeyframe) {
                    waitingForKeyframe = true
                    return
                }
                if (!initCodecLocked(codecId, targetSurface)) return
            }

            if (waitingForKeyframe) {
                if (!isKeyframe) return
                waitingForKeyframe = false
            }

            val decoder = codec ?: return
            try {
                val inputIndex = decoder.dequeueInputBuffer(4_000L)
                if (inputIndex >= 0) {
                    val inputBuffer = decoder.getInputBuffer(inputIndex)
                    if (inputBuffer != null && inputBuffer.capacity() >= payload.size) {
                        inputBuffer.clear()
                        inputBuffer.put(payload)
                        val flags = if (isKeyframe) MediaCodec.BUFFER_FLAG_KEY_FRAME else 0
                        decoder.queueInputBuffer(inputIndex, 0, payload.size, timestampUs, flags)
                    } else {
                        decoder.queueInputBuffer(inputIndex, 0, 0, timestampUs, 0)
                    }
                }

                // 排空全部已解码输出帧并立即零拷贝上屏（render = true）
                while (true) {
                    val outIndex = decoder.dequeueOutputBuffer(bufferInfo, 0L)
                    if (outIndex >= 0) {
                        decoder.releaseOutputBuffer(outIndex, true)
                    } else {
                        break
                    }
                }
            } catch (_: IllegalStateException) {
                releaseCodecLocked()
                waitingForKeyframe = true
            }
        }
    }

    fun release() {
        lock.withLock {
            releaseCodecLocked()
            surface = null
        }
    }

    private fun initCodecLocked(codecId: Int, targetSurface: Surface): Boolean {
        releaseCodecLocked()
        val mime = when (codecId) {
            2 -> MediaFormat.MIMETYPE_VIDEO_HEVC
            3 -> "video/av01"
            else -> MediaFormat.MIMETYPE_VIDEO_AVC
        }
        return try {
            val decoder = MediaCodec.createDecoderByType(mime)
            val format = MediaFormat.createVideoFormat(mime, 1920, 1080).apply {
                setInteger(MediaFormat.KEY_PRIORITY, 0)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
                }
            }
            decoder.configure(format, targetSurface, null, 0)
            decoder.start()
            codec = decoder
            activeCodecId = codecId
            waitingForKeyframe = false
            true
        } catch (_: Exception) {
            releaseCodecLocked()
            false
        }
    }

    private fun releaseCodecLocked() {
        val current = codec
        codec = null
        activeCodecId = -1
        if (current != null) {
            try {
                current.stop()
            } catch (_: Exception) {
            }
            try {
                current.release()
            } catch (_: Exception) {
            }
        }
    }
}
