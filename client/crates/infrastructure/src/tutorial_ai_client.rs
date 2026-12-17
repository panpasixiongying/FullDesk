//! 图文教程工作室配置持久化（AI 配置 + 跟鼠 MP4 录屏参数）与 OpenAI 兼容多模态 Vision 润色客户端。
//!
//! 特性：
//! - 持久化落盘至 `<tutorials_root>/studio_config.json`，兼容旧版 `NNDESK_AI_API_URL`/`NNDESK_AI_API_KEY`/`NNDESK_AI_MODEL` 环境变量；
//! - `enable_vision == true` 时将步骤截图压缩为 768px 宽 JPEG Base64 随 `image_url` 一并发给多模态模型，精准识别自绘界面；
//! - 若所选模型不支持多模态（返回 400/422），自动降级为纯文本润色，兼顾 DeepSeek/纯文本模型与 Qwen-VL/Doubao-Vision/GPT-4o。
//!
//! @author kongweiguang

use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

use base64::Engine as _;
use nndesk_domain::{
    TutorialAiConfig, TutorialAiProviderPreset, TutorialDocument, TutorialVideoRecordConfig,
    build_ai_polish_prompt,
};
use serde::{Deserialize, Serialize};

const STUDIO_CONFIG_FILENAME: &str = "studio_config.json";
const MAX_VISION_STEPS_PER_REQUEST: usize = 8;

/// 持久化于 `<tutorials_root>/studio_config.json` 的工作室配置。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct TutorialStudioPersistedConfig {
    #[serde(default)]
    pub ai_config: TutorialAiConfig,
    #[serde(default)]
    pub video_config: TutorialVideoRecordConfig,
}

/// 从教程根目录读取工作室配置（文件不存在或解析失败时安全回退默认配置）。
pub fn load_studio_config(root_dir: &Path) -> TutorialStudioPersistedConfig {
    let path = root_dir.join(STUDIO_CONFIG_FILENAME);
    let Ok(bytes) = fs::read(&path) else {
        return TutorialStudioPersistedConfig::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

/// 原子写入工作室配置至 `<tutorials_root>/studio_config.json`。
pub fn save_studio_config(
    root_dir: &Path,
    cfg: &TutorialStudioPersistedConfig,
) -> Result<(), String> {
    fs::create_dir_all(root_dir).map_err(|err| format!("创建教程配置目录失败：{err}"))?;
    let bytes =
        serde_json::to_vec_pretty(cfg).map_err(|err| format!("序列化教程工作室配置失败：{err}"))?;
    let tmp = root_dir.join("studio_config.json.tmp");
    let dst = root_dir.join(STUDIO_CONFIG_FILENAME);
    fs::write(&tmp, bytes).map_err(|err| format!("写入工作室临时配置失败：{err}"))?;
    fs::rename(&tmp, &dst).map_err(|err| format!("保存工作室配置失败：{err}"))
}

/// 解析当前实际生效的 AI 配置：优先使用用户在界面保存的配置，若未配置则回退旧环境变量 `NNDESK_AI_*`。
pub fn resolve_effective_ai_config(stored: &TutorialAiConfig) -> TutorialAiConfig {
    if stored.is_configured() {
        return stored.clone();
    }
    let env_url = std::env::var("NNDESK_AI_API_URL")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let env_key = std::env::var("NNDESK_AI_API_KEY")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    if let (Some(api_url), Some(api_key)) = (env_url, env_key) {
        let model = std::env::var("NNDESK_AI_MODEL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "gpt-4o-mini".to_owned());
        return TutorialAiConfig {
            provider_preset: TutorialAiProviderPreset::Custom,
            api_url,
            api_key,
            model,
            enable_vision: stored.enable_vision,
        };
    }
    stored.clone()
}

/// 构造 OpenAI 兼容润色请求体（`enable_vision == true` 时自动附加最多 8 张步骤缩略 JPEG 供模型看图理解）。
pub fn build_openai_polish_request_body(
    model: &str,
    doc: &TutorialDocument,
    tutorial_dir: &Path,
    enable_vision: bool,
) -> serde_json::Value {
    let prompt = build_ai_polish_prompt(doc);
    let vision_parts = if enable_vision {
        collect_vision_step_images(doc, tutorial_dir)
    } else {
        Vec::new()
    };

    if vision_parts.is_empty() {
        return serde_json::json!({
            "model": model,
            "temperature": 0.2,
            "messages": [
                { "role": "system", "content": "You output strict JSON only." },
                { "role": "user", "content": prompt }
            ]
        });
    }

    let mut content = Vec::with_capacity(1 + vision_parts.len() * 2);
    content.push(serde_json::json!({
        "type": "text",
        "text": format!("{prompt}\n\n请结合下方带蓝色点击光圈的实际界面截图，准确识别按钮、菜单、输入框名称并润色每一步标题与说明。")
    }));
    for (step_no, data_uri) in vision_parts {
        content.push(serde_json::json!({
            "type": "text",
            "text": format!("步骤 {step_no} 截图：")
        }));
        content.push(serde_json::json!({
            "type": "image_url",
            "image_url": {
                "url": data_uri,
                "detail": "low"
            }
        }));
    }

    serde_json::json!({
        "model": model,
        "temperature": 0.2,
        "messages": [
            { "role": "system", "content": "You output strict JSON only." },
            { "role": "user", "content": content }
        ]
    })
}

fn collect_vision_step_images(doc: &TutorialDocument, tutorial_dir: &Path) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    for step in doc.steps.iter().take(MAX_VISION_STEPS_PER_REQUEST) {
        let Some(ref fname) = step.screenshot_file else {
            continue;
        };
        let Ok(raw_png) = fs::read(tutorial_dir.join(fname)) else {
            continue;
        };
        if let Some(data_uri) = encode_step_thumbnail_data_uri(&raw_png) {
            out.push((step.step_no, data_uri));
        }
    }
    out
}

#[cfg(feature = "desktop")]
fn encode_step_thumbnail_data_uri(raw_png: &[u8]) -> Option<String> {
    use image::imageops::FilterType;
    let img = image::load_from_memory(raw_png).ok()?;
    let resized = if img.width() > 768 {
        let new_h = ((u64::from(img.height()) * 768) / u64::from(img.width())).max(1) as u32;
        img.resize_exact(768, new_h, FilterType::Triangle)
    } else {
        img
    };
    let rgb = resized.to_rgb8();
    let mut png_out = Vec::with_capacity(48 * 1024);
    let enc = image::codecs::png::PngEncoder::new_with_quality(
        &mut png_out,
        image::codecs::png::CompressionType::Best,
        image::codecs::png::FilterType::Adaptive,
    );
    image::ImageEncoder::write_image(
        enc,
        rgb.as_raw(),
        rgb.width(),
        rgb.height(),
        image::ExtendedColorType::Rgb8,
    )
    .ok()?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&png_out);
    Some(format!("data:image/png;base64,{b64}"))
}

#[cfg(not(feature = "desktop"))]
fn encode_step_thumbnail_data_uri(raw_png: &[u8]) -> Option<String> {
    let b64 = base64::engine::general_purpose::STANDARD.encode(raw_png);
    Some(format!("data:image/png;base64,{b64}"))
}

/// 调用 OpenAI 兼容接口执行教程润色（多模态 Vision 被纯文本模型拒收时自动透明降级纯文本重试）。
#[cfg(feature = "desktop")]
pub async fn request_openai_polish_with_config(
    cfg: &TutorialAiConfig,
    doc: &TutorialDocument,
    tutorial_dir: &Path,
) -> Result<String, String> {
    let endpoint = cfg.normalized_chat_completions_url();
    if endpoint.is_empty() {
        return Err("AI 接口地址为空".to_owned());
    }
    let model = cfg.model.trim();
    if model.is_empty() {
        return Err("AI 模型名称为空".to_owned());
    }

    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(35))
        .build()
        .map_err(|err| format!("创建 AI HTTP 客户端失败：{err}"))?;

    let primary_body = build_openai_polish_request_body(model, doc, tutorial_dir, cfg.enable_vision);
    match send_chat_completion(&client, &endpoint, cfg.api_key.trim(), &primary_body).await {
        Ok(text) => Ok(text),
        Err((status_opt, err_msg))
            if cfg.enable_vision && matches!(status_opt, Some(400 | 422)) =>
        {
            // 模型不支持多模态 image_url 时自动回退为纯文本润色
            let text_body = build_openai_polish_request_body(model, doc, tutorial_dir, false);
            send_chat_completion(&client, &endpoint, cfg.api_key.trim(), &text_body)
                .await
                .map_err(|(_, fallback_err)| {
                    format!("多模态与纯文本润色均失败（首错：{err_msg}；回退：{fallback_err}）")
                })
        }
        Err((_, err_msg)) => Err(err_msg),
    }
}

/// 发起一次轻量连通性验证（1-token 握手），返回包含耗时与模型名的中文诊断结果。
#[cfg(feature = "desktop")]
pub async fn test_openai_ai_connection(cfg: &TutorialAiConfig) -> Result<String, String> {
    if !cfg.is_configured() {
        return Err("请先填写接口地址、模型名称（云端模型还需填写 API Key）".to_owned());
    }
    let endpoint = cfg.normalized_chat_completions_url();
    let model = cfg.model.trim();
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|err| format!("创建 AI HTTP 客户端失败：{err}"))?;

    let body = serde_json::json!({
        "model": model,
        "max_tokens": 8,
        "temperature": 0.0,
        "messages": [
            { "role": "user", "content": "Reply OK" }
        ]
    });
    let started = Instant::now();
    send_chat_completion(&client, &endpoint, cfg.api_key.trim(), &body)
        .await
        .map_err(|(_, err)| err)?;
    let ms = started.elapsed().as_millis();
    Ok(format!(
        "连接成功：{} / {}（{}ms，{}）",
        cfg.provider_preset.label(),
        model,
        ms,
        if cfg.enable_vision {
            "多模态看图已开"
        } else {
            "纯文本模式"
        }
    ))
}

#[cfg(not(feature = "desktop"))]
pub async fn test_openai_ai_connection(_cfg: &TutorialAiConfig) -> Result<String, String> {
    Err("当前非桌面构建，暂不支持外部 AI 连通性探测".to_owned())
}

#[cfg(feature = "desktop")]
async fn send_chat_completion(
    client: &reqwest::Client,
    endpoint: &str,
    api_key: &str,
    body: &serde_json::Value,
) -> Result<String, (Option<u16>, String)> {
    let mut req = client.post(endpoint).json(body);
    if !api_key.is_empty() {
        req = req.bearer_auth(api_key);
    }
    let resp = req
        .send()
        .await
        .map_err(|err| (None, format!("请求 AI 接口失败：{err}")))?;
    let status = resp.status();
    if !status.is_success() {
        let preview = resp.text().await.unwrap_or_default();
        let brief: String = preview.chars().take(160).collect();
        return Err((
            Some(status.as_u16()),
            format!("AI 接口返回 HTTP {}：{}", status.as_u16(), brief.trim()),
        ));
    }
    let val: serde_json::Value = resp
        .json()
        .await
        .map_err(|err| (None, format!("解析 AI 接口 JSON 响应失败：{err}")))?;
    val["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| (None, "AI 响应中缺少 choices[0].message.content".to_owned()))
}
