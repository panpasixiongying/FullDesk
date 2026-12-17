//! 服务端在线版本检查端点（`GET /api/v1/update/check`）。
//!
//! 采用 Sub2API 同款轻量更新探测模式：
//! - 向 GitHub Releases 查询 `panpasixiongying/FullDesk` 最新稳定版；
//! - 内置 10 分钟内存缓存与 4 秒超时，绝不阻塞主流程、不耗尽 GitHub 匿名速率配额；
//! - 离线或无网络时优雅降级返回 `status = "unavailable"`，不影响服务健康状态。

use std::{
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use axum::Json;
use serde::{Deserialize, Serialize};

/// 官方 FullDesk GitHub 仓库路径。
pub const GITHUB_REPO_SLUG: &str = "panpasixiongying/FullDesk";

/// Sub2API 风格一键升级命令（直接拉取官方仓库 `deploy/install.sh`）。
pub const ONE_LINE_UPGRADE_COMMAND: &str =
    "curl -fsSL https://raw.githubusercontent.com/panpasixiongying/FullDesk/main/deploy/install.sh | sudo bash -s -- upgrade";

/// Releases 页面兜底链接。
pub const DEFAULT_RELEASES_URL: &str = "https://github.com/panpasixiongying/FullDesk/releases";

const CACHE_TTL: Duration = Duration::from_secs(600);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Clone, Debug)]
struct CachedRelease {
    fetched_at: Instant,
    latest_version: Option<String>,
    release_url: String,
    published_at: Option<String>,
    error: Option<String>,
}

static UPDATE_CACHE: OnceLock<Mutex<Option<CachedRelease>>> = OnceLock::new();

#[derive(Debug, Deserialize)]
struct GithubLatestRelease {
    tag_name: String,
    html_url: Option<String>,
    published_at: Option<String>,
}

/// `GET /api/v1/update/check` 返回体。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateCheckResponse {
    pub product: String,
    pub current_version: String,
    pub upstream_version: String,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub status: String,
    pub release_url: String,
    pub published_at: Option<String>,
    pub upgrade_command: String,
    pub cached: bool,
    pub error: Option<String>,
}

/// 解析 `v1.2.3` / `1.2.3-beta.1` 为 `(major, minor, patch, is_prerelease)`。
pub fn parse_semver_triplet(raw: &str) -> Option<(u64, u64, u64, bool)> {
    let trimmed = raw
        .trim()
        .strip_prefix('v')
        .or_else(|| raw.trim().strip_prefix('V'))
        .unwrap_or(raw.trim());
    let without_build = trimmed.split('+').next()?.trim();
    let (core, is_pre) = match without_build.split_once('-') {
        Some((head, pre)) => (head, !pre.trim().is_empty()),
        None => (without_build, false),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch, is_pre))
}

/// 判断 `latest_tag` 是否严格新于 `current`。
///
/// 同三段版本号时，正式版 (`1.0.0`) 视作新于预发布版 (`1.0.0-beta.1`)。
pub fn is_newer_semver(current: &str, latest_tag: &str) -> bool {
    let Some((c_maj, c_min, c_pat, c_pre)) = parse_semver_triplet(current) else {
        return false;
    };
    let Some((l_maj, l_min, l_pat, l_pre)) = parse_semver_triplet(latest_tag) else {
        return false;
    };
    match (l_maj, l_min, l_pat).cmp(&(c_maj, c_min, c_pat)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => c_pre && !l_pre,
    }
}

/// 依据探测结果构造标准响应（便于单测与离线降级复用）。
pub fn build_update_response(
    current_version: &str,
    latest_version: Option<String>,
    release_url: String,
    published_at: Option<String>,
    cached: bool,
    error: Option<String>,
) -> UpdateCheckResponse {
    let normalized_latest = latest_version.map(|v| {
        v.trim()
            .strip_prefix('v')
            .or_else(|| v.trim().strip_prefix('V'))
            .unwrap_or(v.trim())
            .to_owned()
    });
    let update_available = normalized_latest
        .as_deref()
        .is_some_and(|latest| is_newer_semver(current_version, latest));
    let status = if error.is_some() && normalized_latest.is_none() {
        "unavailable"
    } else if update_available {
        "update_available"
    } else {
        "up_to_date"
    };

    UpdateCheckResponse {
        product: "FullDesk-server".to_owned(),
        current_version: current_version.to_owned(),
        upstream_version: crate::SERVER_UPSTREAM_VERSION.to_owned(),
        latest_version: normalized_latest,
        update_available,
        status: status.to_owned(),
        release_url,
        published_at,
        upgrade_command: ONE_LINE_UPGRADE_COMMAND.to_owned(),
        cached,
        error,
    }
}

async fn fetch_latest_from_github() -> CachedRelease {
    let api_url = format!("https://api.github.com/repos/{GITHUB_REPO_SLUG}/releases/latest");
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = match reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .user_agent(format!("FullDesk-Server/{}", env!("CARGO_PKG_VERSION")))
        .build()
    {
        Ok(c) => c,
        Err(err) => {
            return CachedRelease {
                fetched_at: Instant::now(),
                latest_version: None,
                release_url: DEFAULT_RELEASES_URL.to_owned(),
                published_at: None,
                error: Some(format!("初始化 HTTP 客户端失败: {err}")),
            };
        }
    };

    match client
        .get(&api_url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => match resp.json::<GithubLatestRelease>().await {
            Ok(rel) => CachedRelease {
                fetched_at: Instant::now(),
                latest_version: Some(rel.tag_name),
                release_url: rel
                    .html_url
                    .unwrap_or_else(|| DEFAULT_RELEASES_URL.to_owned()),
                published_at: rel.published_at,
                error: None,
            },
            Err(err) => CachedRelease {
                fetched_at: Instant::now(),
                latest_version: None,
                release_url: DEFAULT_RELEASES_URL.to_owned(),
                published_at: None,
                error: Some(format!("解析 GitHub Release JSON 失败: {err}")),
            },
        },
        Ok(resp) => {
            let code = resp.status().as_u16();
            CachedRelease {
                fetched_at: Instant::now(),
                latest_version: None,
                release_url: DEFAULT_RELEASES_URL.to_owned(),
                published_at: None,
                error: Some(if code == 404 {
                    "官方仓库尚未发布正式 Release".to_owned()
                } else {
                    format!("GitHub Releases 返回 HTTP {code}")
                }),
            }
        }
        Err(err) => CachedRelease {
            fetched_at: Instant::now(),
            latest_version: None,
            release_url: DEFAULT_RELEASES_URL.to_owned(),
            published_at: None,
            error: Some(format!("连接 GitHub Releases 失败（可能离线）: {err}")),
        },
    }
}

/// `GET /api/v1/update/check` — 查询服务端最新版本并返回一键升级指引。
pub async fn check_update_handler() -> Json<UpdateCheckResponse> {
    let current_version = crate::SERVER_INTERNAL_VERSION;
    let cache_lock = UPDATE_CACHE.get_or_init(|| Mutex::new(None));

    if let Ok(guard) = cache_lock.lock()
        && let Some(entry) = guard.as_ref()
        && entry.fetched_at.elapsed() < CACHE_TTL
    {
        return Json(build_update_response(
            current_version,
            entry.latest_version.clone(),
            entry.release_url.clone(),
            entry.published_at.clone(),
            true,
            entry.error.clone(),
        ));
    }

    let fresh = fetch_latest_from_github().await;
    if let Ok(mut guard) = cache_lock.lock() {
        *guard = Some(fresh.clone());
    }

    Json(build_update_response(
        current_version,
        fresh.latest_version,
        fresh.release_url,
        fresh.published_at,
        false,
        fresh.error,
    ))
}
