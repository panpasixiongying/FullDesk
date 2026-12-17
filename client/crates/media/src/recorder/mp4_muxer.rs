//! 零外部依赖标准 ISO-BMFF H.264 MP4 封装器（流式落盘 `mdat` + `moov`/`avcC`/`stts`/`stss`/`stsz`/`co64`）。
//!
//! 设计要点：
//! - 编码帧直接流式写入 `mdat`（64 位 `largesize` 头），即便长时间录屏也保持极低内存占用；
//! - 自动剥离 Annex-B 起始码，提取最新 SPS/PPS 写入 `avcC`，将 VCL/SEI NAL 转为 4 字节大端长度前缀的 AVCC 样本；
//! - `stts` 按真实帧时间戳动态游程编码（支持真实变帧率，绝不音画/倍速漂移），`stss` 精确索引 IDR 关键帧便于拖动进度条；
//! - 兼容 Windows 媒体播放器、Chrome/Edge、微信、剪映、Premiere 与抖音原生直播。
//!
//! @author kongweiguang

use std::{
    fs::File,
    io::{self, BufWriter, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use nndesk_domain::VideoCodecKind;

use crate::codec::annex_b::ParameterSetCache;

/// MP4 时间基：90 kHz（MPEG 标准视频时钟，精确整除 24/25/30/50/60/120fps）。
pub const MP4_TIMESCALE: u32 = 90_000;

/// AAC-LC 48kHz 立体声标准 `AudioSpecificConfig`（objectType=2, freqIdx=3, ch=2）。
pub const AAC_LC_48K_STEREO_ASC: [u8; 2] = [0x11, 0x90];

#[derive(Clone, Copy, Debug)]
struct SampleEntry {
    offset: u64,
    size: u32,
    timestamp_us: u64,
    is_keyframe: bool,
}

#[derive(Clone, Copy, Debug)]
struct AudioSampleEntry {
    offset: u64,
    size: u32,
    sample_duration_ticks: u32,
}

#[derive(Clone, Debug)]
struct AudioTrackConfig {
    sample_rate: u32,
    channels: u16,
    audio_specific_config: Vec<u8>,
    bitrate_bps: u32,
}

/// MP4 封装完成后的落盘摘要。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Mp4FinalizeStats {
    pub path: PathBuf,
    pub frame_count: u64,
    pub audio_frame_count: u64,
    pub has_audio: bool,
    pub duration_ms: u64,
    pub file_size_bytes: u64,
}

/// 流式 H.264 + 可选 AAC-LC 双轨 ISO-BMFF MP4 写入器。
pub struct Mp4H264Writer {
    path: PathBuf,
    writer: BufWriter<File>,
    width: u32,
    height: u32,
    nominal_fps: u16,
    mdat_header_offset: u64,
    current_offset: u64,
    ps_cache: ParameterSetCache,
    samples: Vec<SampleEntry>,
    audio_cfg: Option<AudioTrackConfig>,
    audio_samples: Vec<AudioSampleEntry>,
    avcc_scratch: Vec<u8>,
    finalized: bool,
}

impl Mp4H264Writer {
    /// 创建并初始化一个可流式写入的 `.mp4` 文件。
    pub fn create(
        path: impl AsRef<Path>,
        width: u32,
        height: u32,
        nominal_fps: u16,
    ) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = File::create(&path)?;
        let mut writer = BufWriter::with_capacity(256 * 1024, file);

        let ftyp = build_ftyp_box();
        writer.write_all(&ftyp)?;
        let mdat_header_offset = ftyp.len() as u64;

        // 16 字节 64 位扩展长度 mdat 头：size=1, type="mdat", largesize=placeholder
        let mut mdat_hdr = [0u8; 16];
        mdat_hdr[0..4].copy_from_slice(&1u32.to_be_bytes());
        mdat_hdr[4..8].copy_from_slice(b"mdat");
        mdat_hdr[8..16].copy_from_slice(&16u64.to_be_bytes());
        writer.write_all(&mdat_hdr)?;

        Ok(Self {
            path,
            writer,
            width: width.max(2),
            height: height.max(2),
            nominal_fps: nominal_fps.clamp(1, 240),
            mdat_header_offset,
            current_offset: mdat_header_offset + 16,
            ps_cache: ParameterSetCache::new(),
            samples: Vec::new(),
            audio_cfg: None,
            audio_samples: Vec::new(),
            avcc_scratch: Vec::with_capacity(64 * 1024),
            finalized: false,
        })
    }

    /// 启用标准 AAC-LC 音频轨（Track 2：`mp4a` + `esds`），可与视频帧交错写入同一个 `mdat`。
    pub fn enable_aac_audio(
        &mut self,
        sample_rate: u32,
        channels: u16,
        bitrate_bps: u32,
        audio_specific_config: Vec<u8>,
    ) {
        let asc = if audio_specific_config.is_empty() {
            AAC_LC_48K_STEREO_ASC.to_vec()
        } else {
            audio_specific_config
        };
        self.audio_cfg = Some(AudioTrackConfig {
            sample_rate: sample_rate.max(8_000),
            channels: channels.clamp(1, 2),
            audio_specific_config: asc,
            bitrate_bps: bitrate_bps.max(32_000),
        });
    }

    /// 写入一帧裸 AAC-LC 访问单元（无 ADTS 头）；`sample_duration_ticks` 通常为 `1024`（每帧 PCM 样本数）。
    pub fn write_aac_audio_frame(
        &mut self,
        aac_raw: &[u8],
        sample_duration_ticks: u32,
    ) -> io::Result<bool> {
        if self.finalized || self.audio_cfg.is_none() || aac_raw.is_empty() {
            return Ok(false);
        }
        let sample_size = u32::try_from(aac_raw.len()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "单帧 AAC 体积超出限制")
        })?;
        let offset = self.current_offset;
        self.writer.write_all(aac_raw)?;
        self.current_offset = self.current_offset.saturating_add(u64::from(sample_size));
        self.audio_samples.push(AudioSampleEntry {
            offset,
            size: sample_size,
            sample_duration_ticks: sample_duration_ticks.max(1),
        });
        Ok(true)
    }

    /// 返回当前已成功落盘的 AAC 音频帧数。
    pub fn audio_frame_count(&self) -> u64 {
        self.audio_samples.len() as u64
    }

    /// 写入一帧 H.264 Annex-B 编码数据；自动捕获 SPS/PPS 并在收到首个 IDR 前丢弃不可解码前置孤帧。
    pub fn write_annex_b_frame(
        &mut self,
        annex_b: &[u8],
        timestamp_us: u64,
        hint_keyframe: bool,
    ) -> io::Result<bool> {
        if self.finalized || annex_b.is_empty() {
            return Ok(false);
        }
        self.avcc_scratch.clear();
        let update = self
            .ps_cache
            .extract_and_strip_to_avcc(VideoCodecKind::H264, annex_b, &mut self.avcc_scratch)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err.to_string()))?;
        if update.vcl_nal_count == 0 || self.avcc_scratch.is_empty() {
            return Ok(false);
        }
        let is_keyframe = hint_keyframe || update.summary.has_idr;
        // 首个落盘样本必须是带完整 SPS/PPS 的关键帧，确保所有播放器开播零花屏
        if self.samples.is_empty() && (!is_keyframe || !update.complete) {
            return Ok(false);
        }
        let sample_size = u32::try_from(self.avcc_scratch.len()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "单帧 H.264 体积超出 4GiB 上限")
        })?;
        let sample_offset = self.current_offset;
        self.writer.write_all(&self.avcc_scratch)?;
        self.current_offset = self.current_offset.saturating_add(u64::from(sample_size));

        self.samples.push(SampleEntry {
            offset: sample_offset,
            size: sample_size,
            timestamp_us,
            is_keyframe,
        });
        Ok(true)
    }

    /// 返回当前已成功落盘的帧数。
    pub fn frame_count(&self) -> u64 {
        self.samples.len() as u64
    }

    /// 回填 `mdat` 64 位真实长度并写入完整 `moov` 索引表，封口生成标准 MP4 文件。
    pub fn finish(mut self) -> io::Result<Mp4FinalizeStats> {
        self.finalized = true;
        let sps = self.ps_cache.raw_sps().map(|s| s.to_vec()).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "未捕获到 H.264 SPS 参数集，无法封口 MP4",
            )
        })?;
        let pps = self.ps_cache.raw_pps().map(|p| p.to_vec()).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "未捕获到 H.264 PPS 参数集，无法封口 MP4",
            )
        })?;
        if self.samples.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "未写入任何有效视频帧，无法生成 MP4",
            ));
        }

        let mdat_total_size = self.current_offset.saturating_sub(self.mdat_header_offset);
        let (stts_entries, video_ticks) =
            compute_stts_entries(&self.samples, self.nominal_fps, MP4_TIMESCALE);
        let audio_track = self
            .audio_cfg
            .as_ref()
            .filter(|_| !self.audio_samples.is_empty())
            .map(|cfg| (cfg, self.audio_samples.as_slice()));
        let movie_ticks = if let Some((cfg, a_samples)) = audio_track {
            let a_ticks: u64 = a_samples
                .iter()
                .map(|s| u64::from(s.sample_duration_ticks))
                .sum();
            let a_in_movie =
                ((u128::from(a_ticks) * u128::from(MP4_TIMESCALE)) / u128::from(cfg.sample_rate))
                    .min(u128::from(u32::MAX)) as u32;
            video_ticks.max(a_in_movie)
        } else {
            video_ticks
        };
        let moov = build_moov_box(
            self.width,
            self.height,
            MP4_TIMESCALE,
            movie_ticks,
            video_ticks,
            &sps,
            &pps,
            &self.samples,
            &stts_entries,
            audio_track,
        );

        self.writer.write_all(&moov)?;
        self.writer.flush()?;

        let mut file = self
            .writer
            .into_inner()
            .map_err(|err| err.into_error())?;
        file.seek(SeekFrom::Start(self.mdat_header_offset + 8))?;
        file.write_all(&mdat_total_size.to_be_bytes())?;
        file.flush()?;
        let file_size_bytes = file.metadata()?.len();

        let duration_ms = (u64::from(movie_ticks) * 1000) / u64::from(MP4_TIMESCALE);
        let has_audio = audio_track.is_some();
        Ok(Mp4FinalizeStats {
            path: self.path,
            frame_count: self.samples.len() as u64,
            audio_frame_count: self.audio_samples.len() as u64,
            has_audio,
            duration_ms,
            file_size_bytes,
        })
    }
}

fn build_ftyp_box() -> Vec<u8> {
    let mut body = Vec::with_capacity(24);
    body.extend_from_slice(b"isom");
    body.extend_from_slice(&512u32.to_be_bytes());
    body.extend_from_slice(b"isom");
    body.extend_from_slice(b"iso2");
    body.extend_from_slice(b"avc1");
    body.extend_from_slice(b"mp41");
    wrap_box(*b"ftyp", &body)
}

fn compute_stts_entries(
    samples: &[SampleEntry],
    nominal_fps: u16,
    timescale: u32,
) -> (Vec<(u32, u32)>, u32) {
    let default_delta = (timescale / u32::from(nominal_fps.max(1))).max(1);
    let mut deltas = Vec::with_capacity(samples.len());
    for idx in 0..samples.len() {
        let delta = if idx + 1 < samples.len() {
            let dt_us = samples[idx + 1]
                .timestamp_us
                .saturating_sub(samples[idx].timestamp_us);
            let ticks = ((u128::from(dt_us) * u128::from(timescale)) / 1_000_000) as u32;
            if ticks == 0 {
                default_delta
            } else {
                ticks.min(timescale * 5)
            }
        } else {
            deltas.last().copied().unwrap_or(default_delta)
        };
        deltas.push(delta);
    }

    let mut rle: Vec<(u32, u32)> = Vec::new();
    let mut total_ticks: u64 = 0;
    for d in deltas {
        total_ticks = total_ticks.saturating_add(u64::from(d));
        if let Some(last) = rle.last_mut()
            && last.1 == d
        {
            last.0 = last.0.saturating_add(1);
        } else {
            rle.push((1, d));
        }
    }
    let total_clamped = total_ticks.clamp(1, u64::from(u32::MAX)) as u32;
    (rle, total_clamped)
}

#[allow(clippy::too_many_arguments)]
fn build_moov_box(
    width: u32,
    height: u32,
    timescale: u32,
    movie_duration_ticks: u32,
    video_duration_ticks: u32,
    sps: &[u8],
    pps: &[u8],
    samples: &[SampleEntry],
    stts_entries: &[(u32, u32)],
    audio_track: Option<(&AudioTrackConfig, &[AudioSampleEntry])>,
) -> Vec<u8> {
    let next_track_id = if audio_track.is_some() { 3 } else { 2 };
    let mvhd = build_mvhd_box(timescale, movie_duration_ticks, next_track_id);
    let trak = build_trak_box(
        width,
        height,
        timescale,
        video_duration_ticks,
        sps,
        pps,
        samples,
        stts_entries,
    );
    let audio_trak = audio_track.map(|(cfg, a_samples)| {
        build_audio_trak_box(cfg, a_samples, timescale)
    });
    let mut body = Vec::with_capacity(
        mvhd.len() + trak.len() + audio_trak.as_ref().map_or(0, Vec::len),
    );
    body.extend_from_slice(&mvhd);
    body.extend_from_slice(&trak);
    if let Some(at) = audio_trak {
        body.extend_from_slice(&at);
    }
    wrap_box(*b"moov", &body)
}

fn build_mvhd_box(timescale: u32, duration_ticks: u32, next_track_id: u32) -> Vec<u8> {
    let mut body = Vec::with_capacity(100);
    body.extend_from_slice(&0u32.to_be_bytes()); // version + flags
    body.extend_from_slice(&0u32.to_be_bytes()); // creation_time
    body.extend_from_slice(&0u32.to_be_bytes()); // modification_time
    body.extend_from_slice(&timescale.to_be_bytes());
    body.extend_from_slice(&duration_ticks.to_be_bytes());
    body.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // rate 1.0
    body.extend_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
    body.extend_from_slice(&[0u8; 10]); // reserved
    write_unity_matrix(&mut body);
    body.extend_from_slice(&[0u8; 24]); // pre_defined
    body.extend_from_slice(&next_track_id.to_be_bytes()); // next_track_id
    wrap_box(*b"mvhd", &body)
}

#[allow(clippy::too_many_arguments)]
fn build_trak_box(
    width: u32,
    height: u32,
    timescale: u32,
    duration_ticks: u32,
    sps: &[u8],
    pps: &[u8],
    samples: &[SampleEntry],
    stts_entries: &[(u32, u32)],
) -> Vec<u8> {
    let tkhd = build_tkhd_box(width, height, duration_ticks);
    let mdia = build_mdia_box(
        width,
        height,
        timescale,
        duration_ticks,
        sps,
        pps,
        samples,
        stts_entries,
    );
    let mut body = Vec::with_capacity(tkhd.len() + mdia.len());
    body.extend_from_slice(&tkhd);
    body.extend_from_slice(&mdia);
    wrap_box(*b"trak", &body)
}

fn build_tkhd_box(width: u32, height: u32, duration_ticks: u32) -> Vec<u8> {
    let mut body = Vec::with_capacity(84);
    body.extend_from_slice(&0x0000_0003u32.to_be_bytes()); // version 0, flags=enabled|in_movie
    body.extend_from_slice(&0u32.to_be_bytes()); // creation_time
    body.extend_from_slice(&0u32.to_be_bytes()); // modification_time
    body.extend_from_slice(&1u32.to_be_bytes()); // track_id
    body.extend_from_slice(&0u32.to_be_bytes()); // reserved
    body.extend_from_slice(&duration_ticks.to_be_bytes());
    body.extend_from_slice(&[0u8; 8]); // reserved
    body.extend_from_slice(&0u16.to_be_bytes()); // layer
    body.extend_from_slice(&0u16.to_be_bytes()); // alternate_group
    body.extend_from_slice(&0u16.to_be_bytes()); // volume (video = 0)
    body.extend_from_slice(&0u16.to_be_bytes()); // reserved
    write_unity_matrix(&mut body);
    body.extend_from_slice(&(width << 16).to_be_bytes()); // fixed 16.16 width
    body.extend_from_slice(&(height << 16).to_be_bytes()); // fixed 16.16 height
    wrap_box(*b"tkhd", &body)
}

#[allow(clippy::too_many_arguments)]
fn build_mdia_box(
    width: u32,
    height: u32,
    timescale: u32,
    duration_ticks: u32,
    sps: &[u8],
    pps: &[u8],
    samples: &[SampleEntry],
    stts_entries: &[(u32, u32)],
) -> Vec<u8> {
    let mdhd = build_mdhd_box(timescale, duration_ticks);
    let hdlr = build_hdlr_box();
    let minf = build_minf_box(width, height, sps, pps, samples, stts_entries);
    let mut body = Vec::with_capacity(mdhd.len() + hdlr.len() + minf.len());
    body.extend_from_slice(&mdhd);
    body.extend_from_slice(&hdlr);
    body.extend_from_slice(&minf);
    wrap_box(*b"mdia", &body)
}

fn build_mdhd_box(timescale: u32, duration_ticks: u32) -> Vec<u8> {
    let mut body = Vec::with_capacity(24);
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&timescale.to_be_bytes());
    body.extend_from_slice(&duration_ticks.to_be_bytes());
    body.extend_from_slice(&0x55C4u16.to_be_bytes()); // language = "und"
    body.extend_from_slice(&0u16.to_be_bytes());
    wrap_box(*b"mdhd", &body)
}

fn build_hdlr_box() -> Vec<u8> {
    let mut body = Vec::with_capacity(40);
    body.extend_from_slice(&0u32.to_be_bytes()); // version + flags
    body.extend_from_slice(&0u32.to_be_bytes()); // pre_defined
    body.extend_from_slice(b"vide");
    body.extend_from_slice(&[0u8; 12]); // reserved
    body.extend_from_slice(b"nnDesk Video\0");
    wrap_box(*b"hdlr", &body)
}

fn build_minf_box(
    width: u32,
    height: u32,
    sps: &[u8],
    pps: &[u8],
    samples: &[SampleEntry],
    stts_entries: &[(u32, u32)],
) -> Vec<u8> {
    let vmhd = {
        let mut b = Vec::with_capacity(12);
        b.extend_from_slice(&1u32.to_be_bytes()); // version=0, flags=1
        b.extend_from_slice(&[0u8; 8]); // graphicsmode + opcolor
        wrap_box(*b"vmhd", &b)
    };
    let dinf = {
        let url_box = wrap_box(*b"url ", &1u32.to_be_bytes()); // self-contained flag
        let mut dref_body = Vec::with_capacity(8 + url_box.len());
        dref_body.extend_from_slice(&0u32.to_be_bytes());
        dref_body.extend_from_slice(&1u32.to_be_bytes());
        dref_body.extend_from_slice(&url_box);
        let dref = wrap_box(*b"dref", &dref_body);
        wrap_box(*b"dinf", &dref)
    };
    let stbl = build_stbl_box(width, height, sps, pps, samples, stts_entries);
    let mut body = Vec::with_capacity(vmhd.len() + dinf.len() + stbl.len());
    body.extend_from_slice(&vmhd);
    body.extend_from_slice(&dinf);
    body.extend_from_slice(&stbl);
    wrap_box(*b"minf", &body)
}

fn build_stbl_box(
    width: u32,
    height: u32,
    sps: &[u8],
    pps: &[u8],
    samples: &[SampleEntry],
    stts_entries: &[(u32, u32)],
) -> Vec<u8> {
    let stsd = build_stsd_box(width, height, sps, pps);
    let stts = build_stts_box(stts_entries);
    let stss = build_stss_box(samples);
    let stsc = build_stsc_box();
    let stsz = build_stsz_box(samples);
    let chunk_offsets = build_chunk_offsets_box(samples);

    let mut body = Vec::with_capacity(
        stsd.len() + stts.len() + stss.len() + stsc.len() + stsz.len() + chunk_offsets.len(),
    );
    body.extend_from_slice(&stsd);
    body.extend_from_slice(&stts);
    if !stss.is_empty() {
        body.extend_from_slice(&stss);
    }
    body.extend_from_slice(&stsc);
    body.extend_from_slice(&stsz);
    body.extend_from_slice(&chunk_offsets);
    wrap_box(*b"stbl", &body)
}

fn build_stsd_box(width: u32, height: u32, sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let avcc = build_avcc_box(sps, pps);
    let mut avc1_body = Vec::with_capacity(78 + avcc.len());
    avc1_body.extend_from_slice(&[0u8; 6]); // reserved
    avc1_body.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
    avc1_body.extend_from_slice(&[0u8; 16]); // pre_defined + reserved
    avc1_body.extend_from_slice(&(width as u16).to_be_bytes());
    avc1_body.extend_from_slice(&(height as u16).to_be_bytes());
    avc1_body.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // horizresolution 72dpi
    avc1_body.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // vertresolution 72dpi
    avc1_body.extend_from_slice(&0u32.to_be_bytes()); // reserved
    avc1_body.extend_from_slice(&1u16.to_be_bytes()); // frame_count
    avc1_body.extend_from_slice(&[0u8; 32]); // compressorname
    avc1_body.extend_from_slice(&0x0018u16.to_be_bytes()); // depth = 24
    avc1_body.extend_from_slice(&(-1i16).to_be_bytes()); // pre_defined = -1
    avc1_body.extend_from_slice(&avcc);
    let avc1 = wrap_box(*b"avc1", &avc1_body);

    let mut stsd_body = Vec::with_capacity(8 + avc1.len());
    stsd_body.extend_from_slice(&0u32.to_be_bytes()); // version + flags
    stsd_body.extend_from_slice(&1u32.to_be_bytes()); // entry_count
    stsd_body.extend_from_slice(&avc1);
    wrap_box(*b"stsd", &stsd_body)
}

fn build_avcc_box(sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let profile_idc = sps.get(1).copied().unwrap_or(0x64);
    let profile_compat = sps.get(2).copied().unwrap_or(0x00);
    let level_idc = sps.get(3).copied().unwrap_or(0x28);
    let mut body = Vec::with_capacity(11 + sps.len() + pps.len());
    body.push(1); // configurationVersion
    body.push(profile_idc);
    body.push(profile_compat);
    body.push(level_idc);
    body.push(0xFF); // 6 reserved bits (1s) + lengthSizeMinusOne = 3 (4-byte NAL length)
    body.push(0xE1); // 3 reserved bits (1s) + numOfSequenceParameterSets = 1
    body.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    body.extend_from_slice(sps);
    body.push(1); // numOfPictureParameterSets
    body.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    body.extend_from_slice(pps);
    wrap_box(*b"avcC", &body)
}

fn build_stts_box(entries: &[(u32, u32)]) -> Vec<u8> {
    let mut body = Vec::with_capacity(8 + entries.len() * 8);
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for &(count, delta) in entries {
        body.extend_from_slice(&count.to_be_bytes());
        body.extend_from_slice(&delta.to_be_bytes());
    }
    wrap_box(*b"stts", &body)
}

fn build_stss_box(samples: &[SampleEntry]) -> Vec<u8> {
    let sync_indices: Vec<u32> = samples
        .iter()
        .enumerate()
        .filter_map(|(idx, s)| s.is_keyframe.then_some((idx + 1) as u32))
        .collect();
    if sync_indices.is_empty() {
        return Vec::new();
    }
    let mut body = Vec::with_capacity(8 + sync_indices.len() * 4);
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&(sync_indices.len() as u32).to_be_bytes());
    for idx in sync_indices {
        body.extend_from_slice(&idx.to_be_bytes());
    }
    wrap_box(*b"stss", &body)
}

fn build_stsc_box() -> Vec<u8> {
    let mut body = Vec::with_capacity(20);
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&1u32.to_be_bytes()); // entry_count = 1
    body.extend_from_slice(&1u32.to_be_bytes()); // first_chunk = 1
    body.extend_from_slice(&1u32.to_be_bytes()); // samples_per_chunk = 1
    body.extend_from_slice(&1u32.to_be_bytes()); // sample_description_index = 1
    wrap_box(*b"stsc", &body)
}

fn build_stsz_box(samples: &[SampleEntry]) -> Vec<u8> {
    let mut body = Vec::with_capacity(12 + samples.len() * 4);
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&0u32.to_be_bytes()); // sample_size = 0 (variable)
    body.extend_from_slice(&(samples.len() as u32).to_be_bytes());
    for s in samples {
        body.extend_from_slice(&s.size.to_be_bytes());
    }
    wrap_box(*b"stsz", &body)
}

fn build_chunk_offsets_box(samples: &[SampleEntry]) -> Vec<u8> {
    let needs_64 = samples.iter().any(|s| s.offset > u64::from(u32::MAX));
    if needs_64 {
        let mut body = Vec::with_capacity(8 + samples.len() * 8);
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(&(samples.len() as u32).to_be_bytes());
        for s in samples {
            body.extend_from_slice(&s.offset.to_be_bytes());
        }
        wrap_box(*b"co64", &body)
    } else {
        let mut body = Vec::with_capacity(8 + samples.len() * 4);
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(&(samples.len() as u32).to_be_bytes());
        for s in samples {
            body.extend_from_slice(&(s.offset as u32).to_be_bytes());
        }
        wrap_box(*b"stco", &body)
    }
}

fn write_unity_matrix(out: &mut Vec<u8>) {
    let matrix: [u32; 9] = [
        0x0001_0000,
        0,
        0,
        0,
        0x0001_0000,
        0,
        0,
        0,
        0x4000_0000,
    ];
    for val in matrix {
        out.extend_from_slice(&val.to_be_bytes());
    }
}

fn wrap_box(tag: [u8; 4], body: &[u8]) -> Vec<u8> {
    let total = (8 + body.len()) as u32;
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(&tag);
    out.extend_from_slice(body);
    out
}

/// 构造标准 ISO-BMFF Track 2（AAC-LC `soun` / `mp4a` + `esds`）。
fn build_audio_trak_box(
    cfg: &AudioTrackConfig,
    samples: &[AudioSampleEntry],
    movie_timescale: u32,
) -> Vec<u8> {
    let media_duration: u64 = samples
        .iter()
        .map(|s| u64::from(s.sample_duration_ticks))
        .sum();
    let media_duration_u32 = media_duration.clamp(1, u64::from(u32::MAX)) as u32;
    let movie_duration_u32 = ((u128::from(media_duration) * u128::from(movie_timescale))
        / u128::from(cfg.sample_rate.max(1)))
    .clamp(1, u128::from(u32::MAX)) as u32;

    let tkhd = {
        let mut b = Vec::with_capacity(84);
        b.extend_from_slice(&0x0000_0003u32.to_be_bytes()); // enabled | in_movie
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(&2u32.to_be_bytes()); // track_id = 2
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(&movie_duration_u32.to_be_bytes());
        b.extend_from_slice(&[0u8; 8]);
        b.extend_from_slice(&0u16.to_be_bytes()); // layer
        b.extend_from_slice(&1u16.to_be_bytes()); // alternate_group
        b.extend_from_slice(&0x0100u16.to_be_bytes()); // volume = 1.0
        b.extend_from_slice(&0u16.to_be_bytes());
        write_unity_matrix(&mut b);
        b.extend_from_slice(&0u32.to_be_bytes()); // width = 0
        b.extend_from_slice(&0u32.to_be_bytes()); // height = 0
        wrap_box(*b"tkhd", &b)
    };

    let mdhd = build_mdhd_box(cfg.sample_rate, media_duration_u32);
    let hdlr = {
        let mut b = Vec::with_capacity(40);
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(b"soun");
        b.extend_from_slice(&[0u8; 12]);
        b.extend_from_slice(b"nnDesk Audio\0");
        wrap_box(*b"hdlr", &b)
    };

    let smhd = {
        let mut b = Vec::with_capacity(8);
        b.extend_from_slice(&0u32.to_be_bytes()); // version + flags
        b.extend_from_slice(&0u32.to_be_bytes()); // balance + reserved
        wrap_box(*b"smhd", &b)
    };
    let dinf = {
        let url_box = wrap_box(*b"url ", &1u32.to_be_bytes());
        let mut dref_body = Vec::with_capacity(8 + url_box.len());
        dref_body.extend_from_slice(&0u32.to_be_bytes());
        dref_body.extend_from_slice(&1u32.to_be_bytes());
        dref_body.extend_from_slice(&url_box);
        let dref = wrap_box(*b"dref", &dref_body);
        wrap_box(*b"dinf", &dref)
    };

    let stsd = build_audio_stsd_box(cfg);
    let mut rle: Vec<(u32, u32)> = Vec::new();
    for s in samples {
        if let Some(last) = rle.last_mut()
            && last.1 == s.sample_duration_ticks
        {
            last.0 = last.0.saturating_add(1);
        } else {
            rle.push((1, s.sample_duration_ticks));
        }
    }
    let stts = build_stts_box(&rle);
    let stsc = build_stsc_box();
    let stsz = {
        let mut b = Vec::with_capacity(12 + samples.len() * 4);
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(&(samples.len() as u32).to_be_bytes());
        for s in samples {
            b.extend_from_slice(&s.size.to_be_bytes());
        }
        wrap_box(*b"stsz", &b)
    };
    let chunk_offsets = {
        let needs_64 = samples.iter().any(|s| s.offset > u64::from(u32::MAX));
        if needs_64 {
            let mut b = Vec::with_capacity(8 + samples.len() * 8);
            b.extend_from_slice(&0u32.to_be_bytes());
            b.extend_from_slice(&(samples.len() as u32).to_be_bytes());
            for s in samples {
                b.extend_from_slice(&s.offset.to_be_bytes());
            }
            wrap_box(*b"co64", &b)
        } else {
            let mut b = Vec::with_capacity(8 + samples.len() * 4);
            b.extend_from_slice(&0u32.to_be_bytes());
            b.extend_from_slice(&(samples.len() as u32).to_be_bytes());
            for s in samples {
                b.extend_from_slice(&(s.offset as u32).to_be_bytes());
            }
            wrap_box(*b"stco", &b)
        }
    };

    let mut stbl_body = Vec::with_capacity(
        stsd.len() + stts.len() + stsc.len() + stsz.len() + chunk_offsets.len(),
    );
    stbl_body.extend_from_slice(&stsd);
    stbl_body.extend_from_slice(&stts);
    stbl_body.extend_from_slice(&stsc);
    stbl_body.extend_from_slice(&stsz);
    stbl_body.extend_from_slice(&chunk_offsets);
    let stbl = wrap_box(*b"stbl", &stbl_body);

    let mut minf_body = Vec::with_capacity(smhd.len() + dinf.len() + stbl.len());
    minf_body.extend_from_slice(&smhd);
    minf_body.extend_from_slice(&dinf);
    minf_body.extend_from_slice(&stbl);
    let minf = wrap_box(*b"minf", &minf_body);

    let mut mdia_body = Vec::with_capacity(mdhd.len() + hdlr.len() + minf.len());
    mdia_body.extend_from_slice(&mdhd);
    mdia_body.extend_from_slice(&hdlr);
    mdia_body.extend_from_slice(&minf);
    let mdia = wrap_box(*b"mdia", &mdia_body);

    let mut trak_body = Vec::with_capacity(tkhd.len() + mdia.len());
    trak_body.extend_from_slice(&tkhd);
    trak_body.extend_from_slice(&mdia);
    wrap_box(*b"trak", &trak_body)
}

fn build_audio_stsd_box(cfg: &AudioTrackConfig) -> Vec<u8> {
    let esds = build_esds_box(&cfg.audio_specific_config, cfg.bitrate_bps);
    let mut mp4a_body = Vec::with_capacity(28 + esds.len());
    mp4a_body.extend_from_slice(&[0u8; 6]); // reserved
    mp4a_body.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
    mp4a_body.extend_from_slice(&[0u8; 8]); // reserved
    mp4a_body.extend_from_slice(&cfg.channels.to_be_bytes());
    mp4a_body.extend_from_slice(&16u16.to_be_bytes()); // sampleSize = 16-bit
    mp4a_body.extend_from_slice(&0u16.to_be_bytes()); // pre_defined
    mp4a_body.extend_from_slice(&0u16.to_be_bytes()); // reserved
    mp4a_body.extend_from_slice(&(cfg.sample_rate << 16).to_be_bytes()); // 16.16 fixed sampleRate
    mp4a_body.extend_from_slice(&esds);
    let mp4a = wrap_box(*b"mp4a", &mp4a_body);

    let mut stsd_body = Vec::with_capacity(8 + mp4a.len());
    stsd_body.extend_from_slice(&0u32.to_be_bytes());
    stsd_body.extend_from_slice(&1u32.to_be_bytes());
    stsd_body.extend_from_slice(&mp4a);
    wrap_box(*b"stsd", &stsd_body)
}

fn build_esds_box(asc: &[u8], bitrate_bps: u32) -> Vec<u8> {
    // ISO 14496-14 ES_Descriptor -> DecoderConfigDescriptor -> DecoderSpecificInfo
    let mut dec_spec = Vec::with_capacity(2 + asc.len());
    dec_spec.push(0x05); // DecoderSpecificInfoTag
    dec_spec.push(asc.len() as u8);
    dec_spec.extend_from_slice(asc);

    let mut dec_cfg = Vec::with_capacity(15 + dec_spec.len());
    dec_cfg.push(0x04); // DecoderConfigDescriptorTag
    dec_cfg.push((13 + dec_spec.len()) as u8);
    dec_cfg.push(0x40); // objectTypeIndication = MPEG-4 Audio
    dec_cfg.push(0x15); // streamType = 5 (Audio) << 2 | 1
    dec_cfg.extend_from_slice(&[0x00, 0x06, 0x00]); // bufferSizeDB = 1536
    dec_cfg.extend_from_slice(&bitrate_bps.to_be_bytes()); // maxBitrate
    dec_cfg.extend_from_slice(&bitrate_bps.to_be_bytes()); // avgBitrate
    dec_cfg.extend_from_slice(&dec_spec);

    let sl_cfg = [0x06u8, 0x01, 0x02]; // SLConfigDescriptor

    let mut es_desc = Vec::with_capacity(5 + dec_cfg.len() + sl_cfg.len());
    es_desc.push(0x03); // ES_DescrTag
    es_desc.push((3 + dec_cfg.len() + sl_cfg.len()) as u8);
    es_desc.extend_from_slice(&2u16.to_be_bytes()); // ES_ID = 2
    es_desc.push(0x00); // flags
    es_desc.extend_from_slice(&dec_cfg);
    es_desc.extend_from_slice(&sl_cfg);

    let mut body = Vec::with_capacity(4 + es_desc.len());
    body.extend_from_slice(&0u32.to_be_bytes()); // FullBox version + flags
    body.extend_from_slice(&es_desc);
    wrap_box(*b"esds", &body)
}
