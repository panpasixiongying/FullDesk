//! 跟鼠 MP4 录屏实时双源混音与 Windows 原生 Media Foundation AAC-LC 音频编码器。
//!
//! - 零新增外部依赖：Windows 下直接调用系统内置 `CLSID_AACMFTEncoder` (`IMFTransform`) 将 48kHz 立体声
//!   PCM 实时编码为 128kbps 裸 AAC-LC 帧（`AudioSpecificConfig = [0x11, 0x90]`）；
//! - 音频采集直接复用现有 `AudioCapturerFactory::create_microphone_input()`（带 WebRTC AEC3）与
//!   `create_system_loopback()`（带 WASAPI Process Loopback），支持双源软限幅混音；
//! - 任一音频端点缺失或编码器初始化失败时安全降级为纯画面 MP4，绝不阻断用户录屏。
//!
//! @author kongweiguang

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use crossbeam_channel::{Receiver, Sender, bounded};
use tracing::warn;

use crate::{
    audio::{
        OpusAudioDecoder, STREAM_AUDIO_CHANNELS, STREAM_AUDIO_SAMPLE_RATE,
        capture::AudioCapturerFactory,
    },
    recorder::mp4_muxer::AAC_LC_48K_STEREO_ASC,
};

/// 单帧 AAC-LC 对应的每声道 PCM 样本数。
pub const AAC_FRAME_SAMPLES_PER_CH: usize = 1024;
/// 录屏 AAC 目标码率（128 kbps 立体声，兼顾旁白清晰与体积紧凑）。
pub const AAC_TARGET_BITRATE_BPS: u32 = 128_000;

/// 实时混音 + AAC 编码后台管线句柄。
pub struct RecorderAudioPipeline {
    stop: Arc<AtomicBool>,
    rx: Receiver<Vec<u8>>,
    summary: String,
    worker: Option<JoinHandle<()>>,
}

impl RecorderAudioPipeline {
    /// 按用户勾选的麦克风/系统声开关启动后台混音 AAC 编码管线；若无可用源或当前平台不支持 AAC 编码则返回 `None`。
    pub fn try_start(
        record_mic: bool,
        record_system: bool,
        paused: Arc<AtomicBool>,
    ) -> Option<Self> {
        if !record_mic && !record_system {
            return None;
        }
        #[cfg(not(windows))]
        {
            let _ = paused;
            None
        }
        #[cfg(windows)]
        {
            // 先验证至少能打开一个所选音频源，避免空跑线程
            let mic_cap = if record_mic {
                match AudioCapturerFactory::create_microphone_input() {
                    Ok(cap) => Some(cap),
                    Err(err) => {
                        warn!(error = %err, "MP4 录屏麦克风打开失败，跳过麦克风轨");
                        None
                    }
                }
            } else {
                None
            };
            let sys_cap = if record_system {
                match AudioCapturerFactory::create_system_loopback() {
                    Ok(cap) => Some(cap),
                    Err(err) => {
                        warn!(error = %err, "MP4 录屏系统声音环回打开失败，跳过系统声轨");
                        None
                    }
                }
            } else {
                None
            };
            if mic_cap.is_none() && sys_cap.is_none() {
                return None;
            }
            let summary = match (mic_cap.is_some(), sys_cap.is_some()) {
                (true, true) => "麦克风 + 系统声 (AAC 128k)".to_owned(),
                (true, false) => "麦克风旁白 (AAC 128k)".to_owned(),
                (false, true) => "系统声音 (AAC 128k)".to_owned(),
                (false, false) => return None,
            };

            let stop = Arc::new(AtomicBool::new(false));
            let worker_stop = Arc::clone(&stop);
            let (tx, rx) = bounded::<Vec<u8>>(256);
            let handle = thread::Builder::new()
                .name("nndesk-mp4-aac-audio".to_owned())
                .spawn(move || {
                    run_audio_mixer_loop(mic_cap, sys_cap, paused, worker_stop, tx);
                })
                .ok()?;

            Some(Self {
                stop,
                rx,
                summary,
                worker: Some(handle),
            })
        }
    }

    pub fn sample_rate(&self) -> u32 {
        STREAM_AUDIO_SAMPLE_RATE
    }

    pub fn channels(&self) -> u16 {
        u16::from(STREAM_AUDIO_CHANNELS)
    }

    pub fn bitrate_bps(&self) -> u32 {
        AAC_TARGET_BITRATE_BPS
    }

    pub fn audio_specific_config(&self) -> Vec<u8> {
        AAC_LC_48K_STEREO_ASC.to_vec()
    }

    pub fn summary(&self) -> &str {
        &self.summary
    }

    /// 非阻塞拉取当前已编码好的 AAC-LC 帧。
    pub fn drain_packets(&self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        while let Ok(pkt) = self.rx.try_recv() {
            out.push(pkt);
        }
        out
    }

    /// 优雅停止音频线程并排空最后一批刷新出的 AAC 帧。
    pub fn stop_and_drain(mut self) -> Vec<Vec<u8>> {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        self.drain_packets()
    }
}

impl Drop for RecorderAudioPipeline {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(windows)]
fn run_audio_mixer_loop(
    mut mic_cap: Option<Box<dyn nndesk_application::ports::media::AudioCapturer>>,
    mut sys_cap: Option<Box<dyn nndesk_application::ports::media::AudioCapturer>>,
    paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    tx: Sender<Vec<u8>>,
) {
    let mut encoder = match MfAacEncoder::new_48k_stereo_128k() {
        Ok(enc) => enc,
        Err(err) => {
            warn!(error = %err, "初始化 Windows Media Foundation AAC 编码器失败，降级为纯画面 MP4");
            return;
        }
    };
    let mut mic_dec = mic_cap
        .as_ref()
        .and_then(|cap| OpusAudioDecoder::new(cap.channels().clamp(1, 2)).ok());
    let mut sys_dec = sys_cap
        .as_ref()
        .and_then(|cap| OpusAudioDecoder::new(cap.channels().clamp(1, 2)).ok());

    const FRAME_10MS_SAMPLES: usize = 480; // 48kHz * 10ms
    let mut mic_stereo = vec![0.0_f32; FRAME_10MS_SAMPLES * 2];
    let mut sys_stereo = vec![0.0_f32; FRAME_10MS_SAMPLES * 2];
    let mut pcm_i16_accum: Vec<i16> = Vec::with_capacity(AAC_FRAME_SAMPLES_PER_CH * 2 * 2);

    while !stop.load(Ordering::Acquire) {
        if paused.load(Ordering::Acquire) {
            // 暂停期间仅排空采集缓冲，不推入编码器，保持与视频暂停扣时完全同步
            if let Some(cap) = mic_cap.as_mut() {
                let _ = cap.capture_next(10);
            }
            if let Some(cap) = sys_cap.as_mut() {
                let _ = cap.capture_next(10);
            }
            thread::sleep(Duration::from_millis(10));
            continue;
        }

        let mut got_any = false;
        mic_stereo.fill(0.0);
        sys_stereo.fill(0.0);

        if let (Some(cap), Some(dec)) = (mic_cap.as_mut(), mic_dec.as_mut())
            && let Ok(Some(frame)) = cap.capture_next(12)
        {
            let mut decoded = Vec::with_capacity(FRAME_10MS_SAMPLES * usize::from(dec.channels()));
            if dec.decode(&frame.payload, &mut decoded).is_ok() {
                if dec.channels() == 1 {
                    for (i, &s) in decoded.iter().take(FRAME_10MS_SAMPLES).enumerate() {
                        mic_stereo[i * 2] = s;
                        mic_stereo[i * 2 + 1] = s;
                    }
                } else {
                    let n = decoded.len().min(FRAME_10MS_SAMPLES * 2);
                    mic_stereo[..n].copy_from_slice(&decoded[..n]);
                }
                got_any = true;
            }
        }
        if let (Some(cap), Some(dec)) = (sys_cap.as_mut(), sys_dec.as_mut())
            && let Ok(Some(frame)) = cap.capture_next(if got_any { 2 } else { 12 })
        {
            let mut decoded = Vec::with_capacity(FRAME_10MS_SAMPLES * usize::from(dec.channels()));
            if dec.decode(&frame.payload, &mut decoded).is_ok() {
                if dec.channels() == 1 {
                    for (i, &s) in decoded.iter().take(FRAME_10MS_SAMPLES).enumerate() {
                        sys_stereo[i * 2] = s;
                        sys_stereo[i * 2 + 1] = s;
                    }
                } else {
                    let n = decoded.len().min(FRAME_10MS_SAMPLES * 2);
                    sys_stereo[..n].copy_from_slice(&decoded[..n]);
                }
                got_any = true;
            }
        }

        if !got_any {
            thread::sleep(Duration::from_millis(4));
            continue;
        }

        for i in 0..FRAME_10MS_SAMPLES {
            let l = (sys_stereo[i * 2] + mic_stereo[i * 2]).clamp(-1.0, 1.0);
            let r = (sys_stereo[i * 2 + 1] + mic_stereo[i * 2 + 1]).clamp(-1.0, 1.0);
            pcm_i16_accum.push((l * 32767.0).round() as i16);
            pcm_i16_accum.push((r * 32767.0).round() as i16);
        }

        let chunk_i16 = AAC_FRAME_SAMPLES_PER_CH * 2;
        while pcm_i16_accum.len() >= chunk_i16 {
            let chunk: Vec<i16> = pcm_i16_accum.drain(..chunk_i16).collect();
            if let Ok(packets) = encoder.encode_pcm_i16(&chunk) {
                for pkt in packets {
                    if !pkt.is_empty() {
                        let _ = tx.try_send(pkt);
                    }
                }
            }
        }
    }

    if let Ok(tail) = encoder.drain_remaining() {
        for pkt in tail {
            if !pkt.is_empty() {
                let _ = tx.try_send(pkt);
            }
        }
    }
}

/// Windows 原生 Media Foundation AAC-LC 编码器封装（`CLSID_AACMFTEncoder`）。
#[cfg(windows)]
pub struct MfAacEncoder {
    /// 必须在 `MFShutdown()` / `CoUninitialize()` 之前显式释放，否则 COM 对象析构会触发 AV。
    mft: Option<windows::Win32::Media::MediaFoundation::IMFTransform>,
    sample_time_100ns: i64,
    mf_started: bool,
    com_inited: bool,
}

#[cfg(windows)]
impl MfAacEncoder {
    /// 初始化 48kHz 立体声 128kbps 裸帧 AAC-LC 编码器（无 ADTS 头，直接进 MP4 `mdat`）。
    pub fn new_48k_stereo_128k() -> Result<Self, String> {
        use windows::{
            Win32::{
                Media::MediaFoundation::{
                    IMFTransform, MF_MT_AAC_PAYLOAD_TYPE, MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                    MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT,
                    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE,
                    MF_MT_SUBTYPE, MF_VERSION, MFAudioFormat_AAC, MFAudioFormat_PCM,
                    MFCreateMediaType, MFMediaType_Audio, MFSTARTUP_LITE, MFStartup,
                    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
                },
                System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx},
            },
            core::GUID,
        };

        // Microsoft 官方文档定义的 AAC Encoder MFT CLSID
        const CLSID_AAC_MFT_ENCODER: GUID =
            GUID::from_u128(0x93AF0C51_2275_45D2_A35B_F2BA21CAED00);

        // SAFETY: 在专用工作线程初始化 COM/Media Foundation 并配置标准音频 IMFTransform。
        unsafe {
            let com_inited = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            MFStartup(MF_VERSION, MFSTARTUP_LITE)
                .map_err(|err| format!("MFStartup 失败：{err}"))?;
            let mft: IMFTransform =
                CoCreateInstance(&CLSID_AAC_MFT_ENCODER, None, CLSCTX_INPROC_SERVER)
                    .map_err(|err| format!("创建 AAC MFT 失败：{err}"))?;

            let in_type = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType(in): {e}"))?;
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(|e| e.to_string())?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).map_err(|e| e.to_string())?;
            in_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).map_err(|e| e.to_string())?;
            in_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000).map_err(|e| e.to_string())?;
            in_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).map_err(|e| e.to_string())?;
            in_type.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4).map_err(|e| e.to_string())?;
            in_type
                .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 48_000 * 4)
                .map_err(|e| e.to_string())?;
            mft.SetInputType(0, &in_type, 0)
                .map_err(|e| format!("AAC MFT SetInputType 失败：{e}"))?;

            let out_type =
                MFCreateMediaType().map_err(|e| format!("MFCreateMediaType(out): {e}"))?;
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(|e| e.to_string())?;
            out_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC).map_err(|e| e.to_string())?;
            out_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).map_err(|e| e.to_string())?;
            out_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000).map_err(|e| e.to_string())?;
            out_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).map_err(|e| e.to_string())?;
            out_type
                .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AAC_TARGET_BITRATE_BPS / 8)
                .map_err(|e| e.to_string())?;
            out_type.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0).map_err(|e| e.to_string())?;
            mft.SetOutputType(0, &out_type, 0)
                .map_err(|e| format!("AAC MFT SetOutputType 失败：{e}"))?;

            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);

            Ok(Self {
                mft: Some(mft),
                sample_time_100ns: 0,
                mf_started: true,
                com_inited,
            })
        }
    }

    /// 喂入一段 48kHz 立体声交错 `i16` PCM，并收集全部已就绪的裸 AAC-LC 帧。
    pub fn encode_pcm_i16(&mut self, pcm_interleaved: &[i16]) -> Result<Vec<Vec<u8>>, String> {
        use windows::Win32::Media::MediaFoundation::{MFCreateMemoryBuffer, MFCreateSample};

        if pcm_interleaved.is_empty() {
            return Ok(Vec::new());
        }
        let byte_len = std::mem::size_of_val(pcm_interleaved);
        let frames = (pcm_interleaved.len() / 2) as i64;
        let duration_100ns = (frames * 10_000_000) / 48_000;

        // SAFETY: 锁定临时 IMFMediaBuffer 拷贝输入 PCM 并立即 Unlock，再送入 IMFTransform。
        unsafe {
            let buf = MFCreateMemoryBuffer(byte_len as u32).map_err(|e| e.to_string())?;
            let mut dst_ptr: *mut u8 = std::ptr::null_mut();
            buf.Lock(&mut dst_ptr, None, None).map_err(|e| e.to_string())?;
            std::ptr::copy_nonoverlapping(pcm_interleaved.as_ptr().cast::<u8>(), dst_ptr, byte_len);
            buf.Unlock().map_err(|e| e.to_string())?;
            buf.SetCurrentLength(byte_len as u32).map_err(|e| e.to_string())?;

            let sample = MFCreateSample().map_err(|e| e.to_string())?;
            sample.AddBuffer(&buf).map_err(|e| e.to_string())?;
            sample.SetSampleTime(self.sample_time_100ns).map_err(|e| e.to_string())?;
            sample.SetSampleDuration(duration_100ns).map_err(|e| e.to_string())?;
            self.sample_time_100ns = self.sample_time_100ns.saturating_add(duration_100ns);

            let Some(mft) = self.mft.as_ref() else {
                return Err("AAC MFT 已释放".to_owned());
            };
            mft.ProcessInput(0, &sample, 0)
                .map_err(|e| format!("AAC ProcessInput: {e}"))?;
        }

        self.collect_ready_outputs()
    }

    /// 结束编码时刷新排空 AAC MFT 内部延迟缓冲。
    pub fn drain_remaining(&mut self) -> Result<Vec<Vec<u8>>, String> {
        use windows::Win32::Media::MediaFoundation::MFT_MESSAGE_COMMAND_DRAIN;
        // SAFETY: 向有效 MFT 发送标准排空指令后拉取剩余输出样本。
        unsafe {
            if let Some(mft) = self.mft.as_ref() {
                let _ = mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
            }
        }
        self.collect_ready_outputs()
    }

    fn collect_ready_outputs(&mut self) -> Result<Vec<Vec<u8>>, String> {
        use std::mem::ManuallyDrop;
        use windows::Win32::Media::MediaFoundation::{
            MFCreateMemoryBuffer, MFCreateSample, MFT_OUTPUT_DATA_BUFFER,
        };

        let mut packets = Vec::new();
        let Some(mft) = self.mft.as_ref() else {
            return Ok(packets);
        };
        // SAFETY: 每次循环创建独立输出样本接收 MFT 输出字节并安全释放。
        unsafe {
            let out_info = mft
                .GetOutputStreamInfo(0)
                .map_err(|e| format!("AAC GetOutputStreamInfo: {e}"))?;
            let min_size = out_info.cbSize.max(4096);

            loop {
                let out_sample = MFCreateSample().map_err(|e| e.to_string())?;
                let out_buf = MFCreateMemoryBuffer(min_size).map_err(|e| e.to_string())?;
                out_sample.AddBuffer(&out_buf).map_err(|e| e.to_string())?;

                let mut odb = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: ManuallyDrop::new(Some(out_sample)),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                }];
                let mut status = 0u32;
                let res = mft.ProcessOutput(0, &mut odb, &mut status);
                let sample_opt = ManuallyDrop::take(&mut odb[0].pSample);
                let _events_opt = ManuallyDrop::take(&mut odb[0].pEvents);

                if res.is_err() {
                    break;
                }
                if let Some(sample) = sample_opt
                    && let Ok(contig) = sample.ConvertToContiguousBuffer()
                {
                    let mut ptr: *mut u8 = std::ptr::null_mut();
                    let mut cur_len = 0u32;
                    if contig.Lock(&mut ptr, None, Some(&mut cur_len)).is_ok() {
                        if !ptr.is_null() && cur_len > 0 {
                            let bytes = std::slice::from_raw_parts(ptr, cur_len as usize).to_vec();
                            packets.push(bytes);
                        }
                        let _ = contig.Unlock();
                    }
                }
            }
        }
        Ok(packets)
    }
}

#[cfg(windows)]
impl Drop for MfAacEncoder {
    fn drop(&mut self) {
        // 必须先释放 IMFTransform COM 接口，再调用 MFShutdown / CoUninitialize！
        drop(self.mft.take());
        // SAFETY: 与 `new_48k_stereo_128k` 成对释放 Media Foundation 与 COM。
        unsafe {
            if self.mf_started {
                let _ = windows::Win32::Media::MediaFoundation::MFShutdown();
            }
            if self.com_inited {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}
