//! Android JNI 原生桥接导出层（`com.fulldesk.app.nativebridge.FullDeskNative`）。
//!
//! 仅在 `target_os = "android"` 时编译，由 `cargo-ndk` 打包为 `libfulldesk_mobile_ffi.so`。

use std::sync::{Arc, OnceLock};

use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JClass, JObject, JString, JValue},
    sys::{jboolean, jbyte, jfloat, jint, jshort, jstring},
};

use crate::{
    MobileConnectConfig, MobileEngine, MobileSessionCallbacks, MobileVideoFrame,
    parse_mobile_target_text,
};

static ENGINE: OnceLock<MobileEngine> = OnceLock::new();

fn engine() -> Result<&'static MobileEngine, String> {
    if let Some(eng) = ENGINE.get() {
        return Ok(eng);
    }
    let created = MobileEngine::new()?;
    let _ = ENGINE.set(created);
    ENGINE
        .get()
        .ok_or_else(|| "FullDesk 移动引擎尚未就绪".to_owned())
}

struct JniCallbacks {
    jvm: JavaVM,
    listener: GlobalRef,
}

impl MobileSessionCallbacks for JniCallbacks {
    fn on_video_frame(&self, frame: MobileVideoFrame) {
        let Ok(mut env) = self.jvm.attach_current_thread() else {
            return;
        };
        let Ok(byte_arr) = env.byte_array_from_slice(&frame.payload) else {
            return;
        };
        let _ = env.call_method(
            self.listener.as_obj(),
            "onVideoFrame",
            "(JJIIZ[B)V",
            &[
                JValue::Long(frame.frame_seq as i64),
                JValue::Long(frame.timestamp_us as i64),
                JValue::Int(i32::from(frame.display_id)),
                JValue::Int(i32::from(frame.codec_id)),
                JValue::Bool(u8::from(frame.is_keyframe)),
                JValue::Object(&JObject::from(byte_arr)),
            ],
        );
    }

    fn on_clipboard_text(&self, text: String) {
        let Ok(mut env) = self.jvm.attach_current_thread() else {
            return;
        };
        let Ok(jtext) = env.new_string(text) else {
            return;
        };
        let _ = env.call_method(
            self.listener.as_obj(),
            "onClipboardText",
            "(Ljava/lang/String;)V",
            &[JValue::Object(&JObject::from(jtext))],
        );
    }

    fn on_state_changed(&self, phase: &str, detail: &str) {
        let Ok(mut env) = self.jvm.attach_current_thread() else {
            return;
        };
        let (Ok(jphase), Ok(jdetail)) = (env.new_string(phase), env.new_string(detail)) else {
            return;
        };
        let _ = env.call_method(
            self.listener.as_obj(),
            "onStateChanged",
            "(Ljava/lang/String;Ljava/lang/String;)V",
            &[
                JValue::Object(&JObject::from(jphase)),
                JValue::Object(&JObject::from(jdetail)),
            ],
        );
    }
}

fn to_jstring(env: &JNIEnv<'_>, text: &str) -> jstring {
    env.new_string(text)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_fulldesk_app_nativebridge_FullDeskNative_nativeVersion(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
) -> jstring {
    to_jstring(&env, &MobileEngine::version_string())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_fulldesk_app_nativebridge_FullDeskNative_nativeParseTarget(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    raw_input: JString<'_>,
) -> jstring {
    let raw: String = env
        .get_string(&raw_input)
        .map(Into::into)
        .unwrap_or_default();
    let payload = match parse_mobile_target_text(&raw) {
        Ok((_, parsed)) => serde_json::json!({ "ok": true, "target": parsed }).to_string(),
        Err(err) => serde_json::json!({ "ok": false, "error": err }).to_string(),
    };
    to_jstring(&env, &payload)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_fulldesk_app_nativebridge_FullDeskNative_nativeConnect(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    config_json: JString<'_>,
    listener: JObject<'_>,
) -> jstring {
    let raw_cfg: String = env
        .get_string(&config_json)
        .map(Into::into)
        .unwrap_or_default();
    let cfg: MobileConnectConfig = match serde_json::from_str(&raw_cfg) {
        Ok(c) => c,
        Err(err) => {
            return to_jstring(
                &env,
                &serde_json::json!({ "ok": false, "error": format!("连接参数 JSON 无效：{err}") })
                    .to_string(),
            );
        }
    };
    let (Ok(jvm), Ok(global_listener)) = (env.get_java_vm(), env.new_global_ref(listener)) else {
        return to_jstring(
            &env,
            &serde_json::json!({ "ok": false, "error": "无法绑定 Android JNI 回调对象" })
                .to_string(),
        );
    };
    let callbacks: Arc<dyn MobileSessionCallbacks> = Arc::new(JniCallbacks {
        jvm,
        listener: global_listener,
    });
    let reply = match engine().and_then(|eng| eng.connect(cfg, callbacks)) {
        Ok(stats) => serde_json::json!({ "ok": true, "stats": stats }).to_string(),
        Err(err) => serde_json::json!({ "ok": false, "error": err }).to_string(),
    };
    to_jstring(&env, &reply)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_fulldesk_app_nativebridge_FullDeskNative_nativeDisconnect(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) {
    if let Ok(eng) = engine() {
        eng.disconnect();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_fulldesk_app_nativebridge_FullDeskNative_nativeSendMouseMove(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    x_unit: jfloat,
    y_unit: jfloat,
) {
    if let Ok(eng) = engine() {
        eng.send_mouse_move(x_unit, y_unit);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_fulldesk_app_nativebridge_FullDeskNative_nativeSendMouseRelative(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    dx: jshort,
    dy: jshort,
) {
    if let Ok(eng) = engine() {
        eng.send_mouse_relative(dx, dy);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_fulldesk_app_nativebridge_FullDeskNative_nativeSendMouseButton(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    button: jint,
    pressed: jboolean,
    has_pos: jboolean,
    x_unit: jfloat,
    y_unit: jfloat,
) {
    if let Ok(eng) = engine() {
        let (x, y) = if has_pos != 0 {
            (Some(x_unit), Some(y_unit))
        } else {
            (None, None)
        };
        eng.send_mouse_button(button as u8, pressed != 0, x, y);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_fulldesk_app_nativebridge_FullDeskNative_nativeSendMouseWheel(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    dx: jshort,
    dy: jshort,
    high_res: jboolean,
) {
    if let Ok(eng) = engine() {
        eng.send_mouse_wheel(dx, dy, high_res != 0);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_fulldesk_app_nativebridge_FullDeskNative_nativeSendAndroidKey(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    keycode: jint,
    pressed: jboolean,
    modifiers: jint,
) {
    if let Ok(eng) = engine() {
        let _ = eng.send_android_keycode(keycode, pressed != 0, modifiers as u8);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_fulldesk_app_nativebridge_FullDeskNative_nativeSendNamedKey(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    name: JString<'_>,
    pressed: jboolean,
    modifiers: jint,
) {
    if let (Ok(eng), Ok(key_str)) = (engine(), env.get_string(&name)) {
        let s: String = key_str.into();
        let _ = eng.send_named_key(&s, pressed != 0, modifiers as u8);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_fulldesk_app_nativebridge_FullDeskNative_nativeSendUnicodeText(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    text: JString<'_>,
) {
    if let (Ok(eng), Ok(s)) = (engine(), env.get_string(&text)) {
        eng.send_unicode_text(s.into());
    }
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_com_fulldesk_app_nativebridge_FullDeskNative_nativeSendGamepad(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    index: jbyte,
    buttons: jint,
    lt: jint,
    rt: jint,
    lx: jshort,
    ly: jshort,
    rx: jshort,
    ry: jshort,
) {
    if let Ok(eng) = engine() {
        eng.send_gamepad_state(
            index as u8,
            buttons as u16,
            lt.clamp(0, 255) as u8,
            rt.clamp(0, 255) as u8,
            lx,
            ly,
            rx,
            ry,
        );
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_fulldesk_app_nativebridge_FullDeskNative_nativeSendClipboard(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    text: JString<'_>,
) {
    if let (Ok(eng), Ok(s)) = (engine(), env.get_string(&text)) {
        eng.send_clipboard_text(s.into());
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_fulldesk_app_nativebridge_FullDeskNative_nativeRequestIdr(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) {
    if let Ok(eng) = engine() {
        eng.request_idr();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_fulldesk_app_nativebridge_FullDeskNative_nativeStatsJson(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
) -> jstring {
    let stats = engine()
        .map(MobileEngine::stats_snapshot)
        .unwrap_or_default();
    let json = serde_json::to_string(&stats).unwrap_or_else(|_| "{}".to_owned());
    to_jstring(&env, &json)
}
