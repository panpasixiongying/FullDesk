//! `SnapshotToken` 视觉防盲点生命周期 + `dhash64` 画面漂移检测 + 5 步坐标反投影。
//!
//! 防止 AI 决策期间屏幕画面发生突变（如弹出支付/UAC/删除确认框）导致盲目点击：
//! - 快速有效期 30s；画面 `dhash64` 未变化时可弹性续期至最长 300s；
//! - `epoch` 变化（分辨率/切屏/重连）或 `hamming_distance(old_dhash, cur_dhash) > max_drift` 时，
//!   强制返回 `FRAME_STALE`，迫使 AI 重新截图确认。

// @author kongweiguang
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use uuid::Uuid;

pub const SNAPSHOT_FAST_TTL_SECS: u64 = 30;
pub const SNAPSHOT_MAX_ELASTIC_TTL_SECS: u64 = 300;
pub const DEFAULT_DHASH_DRIFT_LIMIT: u32 = 8;

/// 单帧截图令牌与坐标反投影元数据。
#[derive(Clone, Debug)]
pub struct SnapshotTokenRecord {
    pub token: String,
    pub device_id: String,
    pub epoch: u64,
    pub dhash64: u64,
    pub source_width: u32,
    pub source_height: u32,
    pub image_width: u32,
    pub image_height: u32,
    pub issued_at: Instant,
}

/// 5 步坐标反投影输出（物理桌面坐标系）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProjectedPoint {
    pub x: i32,
    pub y: i32,
}

/// 视觉令牌存储与校验器。
#[derive(Clone, Debug, Default)]
pub struct SnapshotTokenStore {
    records: HashMap<String, SnapshotTokenRecord>,
}

impl SnapshotTokenStore {
    #[allow(clippy::too_many_arguments)]
    pub fn issue(
        &mut self,
        device_id: impl Into<String>,
        epoch: u64,
        dhash64: u64,
        source_width: u32,
        source_height: u32,
        image_width: u32,
        image_height: u32,
        now: Instant,
    ) -> SnapshotTokenRecord {
        self.prune(now);
        let token = format!("snap_{}_{}", epoch, Uuid::new_v4().simple());
        let record = SnapshotTokenRecord {
            token: token.clone(),
            device_id: device_id.into(),
            epoch,
            dhash64,
            source_width: source_width.max(1),
            source_height: source_height.max(1),
            image_width: image_width.max(1),
            image_height: image_height.max(1),
            issued_at: now,
        };
        self.records.insert(token, record.clone());
        record
    }

    /// 部分桥接端使用固定 epoch，因此还需核对设备和坐标空间。
    pub fn validate_frame(
        &self,
        token: &str,
        device_id: &str,
        frame: (u64, u64, u32, u32, u32, u32),
        now: Instant,
    ) -> Result<&SnapshotTokenRecord, &'static str> {
        let (epoch, hash, sw, sh, iw, ih) = frame;
        let rec = self.validate(token, epoch, hash, now)?;
        if rec.device_id != device_id
            || (
                rec.source_width,
                rec.source_height,
                rec.image_width,
                rec.image_height,
            ) != (sw, sh, iw, ih)
        {
            return Err("FRAME_STALE");
        }
        Ok(rec)
    }

    /// 校验令牌有效性并防止视觉盲点（`FRAME_STALE`）。
    pub fn validate(
        &self,
        token: &str,
        current_epoch: u64,
        current_dhash64: u64,
        now: Instant,
    ) -> Result<&SnapshotTokenRecord, &'static str> {
        let Some(rec) = self.records.get(token) else {
            return Err("SNAPSHOT_TOKEN_INVALID");
        };
        if rec.epoch != current_epoch {
            return Err("FRAME_STALE");
        }
        let age = now.saturating_duration_since(rec.issued_at);
        if age > Duration::from_secs(SNAPSHOT_MAX_ELASTIC_TTL_SECS) {
            return Err("FRAME_STALE");
        }
        let drift = (rec.dhash64 ^ current_dhash64).count_ones();
        if drift > DEFAULT_DHASH_DRIFT_LIMIT {
            return Err("FRAME_STALE");
        }
        // 超过 30s 快速 TTL 时仅允许画面近乎完全静止（drift <= 2）才弹性续期。
        if age > Duration::from_secs(SNAPSHOT_FAST_TTL_SECS) && drift > 2 {
            return Err("FRAME_STALE");
        }
        Ok(rec)
    }

    /// 5 步安全坐标反投影：将模型在缩放后截图坐标 `(img_x, img_y)` 精确映射回真实远端桌面像素坐标。
    pub fn project_point(
        rec: &SnapshotTokenRecord,
        img_x: f64,
        img_y: f64,
    ) -> Result<ProjectedPoint, &'static str> {
        if !img_x.is_finite() || !img_y.is_finite() {
            return Err("INVALID_COORDINATES");
        }
        // Step 1: 规范化钳位至截图画布边界
        let cx = img_x.clamp(0.0, (rec.image_width.saturating_sub(1)) as f64);
        let cy = img_y.clamp(0.0, (rec.image_height.saturating_sub(1)) as f64);
        // Step 2: 归一化至 [0.0, 1.0]
        let nx = cx / f64::from(rec.image_width);
        let ny = cy / f64::from(rec.image_height);
        // Step 3: 反投影至原始物理分辨率
        let sx = (nx * f64::from(rec.source_width)).round();
        let sy = (ny * f64::from(rec.source_height)).round();
        // Step 4 & 5: 最终边界护栏输出
        let x = (sx as i32).clamp(0, rec.source_width.saturating_sub(1) as i32);
        let y = (sy as i32).clamp(0, rec.source_height.saturating_sub(1) as i32);
        Ok(ProjectedPoint { x, y })
    }

    fn prune(&mut self, now: Instant) {
        self.records.retain(|_, rec| {
            now.saturating_duration_since(rec.issued_at)
                <= Duration::from_secs(SNAPSHOT_MAX_ELASTIC_TTL_SECS)
        });
    }
}
