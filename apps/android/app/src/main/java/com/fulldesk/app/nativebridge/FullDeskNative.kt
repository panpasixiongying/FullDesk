package com.fulldesk.app.nativebridge

/**
 * Rust `fulldesk-mobile-ffi`（`libfulldesk_mobile_ffi.so`）原生 JNI 桥接声明。
 *
 * 所有方法签名与 `mobile-ffi/src/android_jni.rs` 逐字对齐。
 */
object FullDeskNative {
    @Volatile
    private var loaded = false

    fun ensureLoaded(): Boolean {
        if (loaded) return true
        return try {
            System.loadLibrary("fulldesk_mobile_ffi")
            loaded = true
            true
        } catch (_: UnsatisfiedLinkError) {
            false
        }
    }

    interface SessionListener {
        fun onVideoFrame(
            frameSeq: Long,
            timestampUs: Long,
            displayId: Int,
            codecId: Int,
            isKeyframe: Boolean,
            payload: ByteArray,
        )

        fun onClipboardText(text: String)

        fun onStateChanged(phase: String, detail: String)
    }

    @JvmStatic
    external fun nativeVersion(): String

    @JvmStatic
    external fun nativeParseTarget(rawInput: String): String

    @JvmStatic
    external fun nativeConnect(configJson: String, listener: SessionListener): String

    @JvmStatic
    external fun nativeDisconnect()

    @JvmStatic
    external fun nativeSendMouseMove(xUnit: Float, yUnit: Float)

    @JvmStatic
    external fun nativeSendMouseRelative(dx: Short, dy: Short)

    @JvmStatic
    external fun nativeSendMouseButton(
        button: Int,
        pressed: Boolean,
        hasPos: Boolean,
        xUnit: Float,
        yUnit: Float,
    )

    @JvmStatic
    external fun nativeSendMouseWheel(dx: Short, dy: Short, highRes: Boolean)

    @JvmStatic
    external fun nativeSendAndroidKey(keycode: Int, pressed: Boolean, modifiers: Int)

    @JvmStatic
    external fun nativeSendNamedKey(name: String, pressed: Boolean, modifiers: Int)

    @JvmStatic
    external fun nativeSendUnicodeText(text: String)

    @JvmStatic
    external fun nativeSendGamepad(
        index: Byte,
        buttons: Int,
        lt: Int,
        rt: Int,
        lx: Short,
        ly: Short,
        rx: Short,
        ry: Short,
    )

    @JvmStatic
    external fun nativeSendClipboard(text: String)

    @JvmStatic
    external fun nativeRequestIdr()

    @JvmStatic
    external fun nativeStatsJson(): String
}
