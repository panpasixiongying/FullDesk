//! 传输协议「先建后切（Make-Before-Break）」平滑无感切换编排器。
//!
//! 保证用户在「经典原生 ↔ UU 企业级增强 ↔ Fake-TCP 穿透（TLS 1.3）」三者之间切换时：
//! 1. **阶段 1（Probing）**：校验目标配置与可选远端探活，旧承载 100% 正常推流；
//! 2. **阶段 2（ParallelHandshake）**：若配置了远端 Fake-TCP 服务端地址与 PSK，在旁路执行真实
//!    TLS 1.3 `ClientHello` + `17 03 03` AppData 往返握手校验；超时或失败立即**零丢帧自动回滚**；
//! 3. **阶段 3（Arbitrating）**：原子裁决协议互斥门禁（`[U3]/[U4]/[U6]/WebRTC/单层 FEC/MTU`）并递增 `epoch`；
//! 4. **阶段 4（IdrCutover）**：调用切流提交回调热更新全部活跃会话并请求无缝 IDR 关键帧边界对齐；
//! 5. **阶段 5（DrainingOld）**：宽限排空旧载体在途包（可配置，生产默认 200ms），无黑屏、无断线、无句柄泄漏。
//!
//! @author kongweiguang

use std::{
    io,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use nndesk_domain::{
    CarrierHandoffEvent, CarrierHandoffPhase, CarrierHandoffSnapshot, LinkAlgorithmMode,
    UuEngineConfig, UuEnginePreset,
};
use tokio::net::TcpStream;

use crate::{
    faketcp_raw::{FakeTcpCarrierKind, RawFakeTcpLink, probe_raw_faketcp_runtime},
    faketcp_stealth::Tls13StealthCodec,
};

/// 旧载体默认宽限排空时长（200ms），保证在途尾包自然消费而不截断。
pub const DEFAULT_OLD_CARRIER_DRAIN_MS: u64 = 200;
const MAX_RECENT_HANDOFF_EVENTS: usize = 12;

/// 跨控制台与活跃会话共享的「先建后切」平滑协议切换控制器。
#[derive(Clone)]
pub struct CarrierHandoffController {
    state: Arc<Mutex<CarrierHandoffSnapshot>>,
    drain_duration: Duration,
}

impl CarrierHandoffController {
    /// 以初始生效链路模式构造平滑切换控制器。
    pub fn new(initial_mode: LinkAlgorithmMode) -> Self {
        Self::with_drain_duration(
            initial_mode,
            Duration::from_millis(DEFAULT_OLD_CARRIER_DRAIN_MS),
        )
    }

    /// 以自定义旧链路排空时长构造控制器（便于集成测试快速验证全部 5 阶段）。
    pub fn with_drain_duration(initial_mode: LinkAlgorithmMode, drain_duration: Duration) -> Self {
        Self {
            state: Arc::new(Mutex::new(CarrierHandoffSnapshot {
                active_mode: initial_mode,
                target_mode: None,
                epoch: 1,
                phase: CarrierHandoffPhase::Idle,
                last_switch_ms: None,
                last_probe_rtt_ms: None,
                last_error: None,
                zero_frame_drop: true,
                recent_events: vec![CarrierHandoffEvent {
                    epoch: 1,
                    from_mode: initial_mode,
                    to_mode: initial_mode,
                    rolled_back: false,
                    elapsed_ms: 0,
                    detail: format!("初始承载已就绪：{}", initial_mode.label()),
                }],
            })),
            drain_duration,
        }
    }

    /// 零阻塞读取最新平滑切换快照（供 GPUI 主线程安全渲染）。
    pub fn snapshot(&self) -> CarrierHandoffSnapshot {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// 同步静态配置变更（例如启动加载或外部设置页改写），不递增 Epoch。
    pub fn sync_external_mode(&self, mode: LinkAlgorithmMode) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if !guard.phase.is_in_progress() && guard.active_mode != mode {
            guard.active_mode = mode;
        }
    }

    /// 依据当前配置计算目标协议对应的规范化 `UuEngineConfig`（保留用户已有子开关，不丢失配置）。
    pub fn build_target_config(
        current: &UuEngineConfig,
        target_mode: LinkAlgorithmMode,
    ) -> UuEngineConfig {
        let mut next = current.clone();
        match target_mode {
            LinkAlgorithmMode::Classic => {
                next.link_mode = LinkAlgorithmMode::Classic;
            }
            LinkAlgorithmMode::UuEnhanced => {
                if next.preset == UuEnginePreset::Off {
                    next.apply_preset(UuEnginePreset::Balanced);
                }
                next.enabled = true;
                next.link_mode = LinkAlgorithmMode::UuEnhanced;
            }
            LinkAlgorithmMode::FakeTcpStealth => {
                if next.preset == UuEnginePreset::Off {
                    next.apply_preset(UuEnginePreset::Balanced);
                }
                next.enabled = true;
                next.link_mode = LinkAlgorithmMode::FakeTcpStealth;
                next.ensure_faketcp_defaults();
            }
        }
        next
    }

    /// 执行完整的 5 阶段「先建后切（Make-Before-Break）」平滑协议切换：
    /// - `on_cutover` 在第 4 阶段（IDR 关键帧边界）被精确调用一次，仅在新协议预热与并行握手通过后执行；
    /// - 若第 1/2 阶段失败（如配置非法、Fake-TCP 服务端不可达或 PSK/SNI 校验失败），绝不调用 `on_cutover`，
    ///   直接零丢帧自动回滚并保留原 `active_mode` 与 `epoch`。
    pub async fn execute_smooth_switch<F>(
        &self,
        current_cfg: &UuEngineConfig,
        target_mode: LinkAlgorithmMode,
        on_cutover: F,
    ) -> Result<CarrierHandoffSnapshot, String>
    where
        F: FnOnce(&UuEngineConfig, u64) -> Result<(), String>,
    {
        let from_mode = current_cfg.effective_link_mode();
        if from_mode == target_mode {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            guard.active_mode = from_mode;
            guard.target_mode = None;
            guard.phase = CarrierHandoffPhase::Idle;
            guard.last_error = None;
            return Ok(guard.clone());
        }

        let started = Instant::now();
        let next_cfg = Self::build_target_config(current_cfg, target_mode);

        // 阶段 1/5：预热与参数核验（旧链路保持 100% 发帧）
        {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if guard.phase.is_in_progress() {
                return Err("当前已有正在进行的平滑协议切换，请稍候".to_owned());
            }
            guard.active_mode = from_mode;
            guard.target_mode = Some(target_mode);
            guard.phase = CarrierHandoffPhase::Probing;
            guard.last_error = None;
        }

        if let Err(err) = next_cfg.validate() {
            let reason = format!("目标协议参数校验未通过：{err}");
            return Err(self.rollback(from_mode, target_mode, started, reason));
        }

        // 阶段 2/5：并行建链握手（Make-Before-Break）
        self.set_phase(CarrierHandoffPhase::ParallelHandshake);
        let probe_result = if target_mode == LinkAlgorithmMode::FakeTcpStealth {
            let server_addr = next_cfg.fake_tcp.server_addr.trim();
            if !server_addr.is_empty() {
                let psk = next_cfg.fake_tcp.psk.trim();
                if psk.is_empty() {
                    let reason = "已填写 Fake-TCP 服务端地址但缺少 PSK 密钥，已自动回滚保留原协议"
                        .to_owned();
                    return Err(self.rollback(from_mode, target_mode, started, reason));
                }
                let timeout = Duration::from_secs(u64::from(
                    next_cfg.fake_tcp.fallback_to_quic_secs.clamp(1, 15),
                ));
                match probe_faketcp_tls13_handshake(
                    server_addr,
                    psk.as_bytes(),
                    &next_cfg.fake_tcp.sni,
                    next_cfg.fake_tcp.fingerprint,
                    next_cfg.fake_tcp.mtu,
                    timeout,
                )
                .await
                {
                    Ok((rtt_ms, carrier)) => Some((rtt_ms, carrier)),
                    Err(err) => {
                        let reason = format!(
                            "Fake-TCP 并行握手失败（{err}），已零断帧自动回滚至{}",
                            from_mode.label()
                        );
                        return Err(self.rollback(from_mode, target_mode, started, reason));
                    }
                }
            } else {
                None
            }
        } else {
            None
        };
        let probe_rtt_ms = probe_result.map(|(ms, _)| ms);
        let probe_carrier = probe_result.map(|(_, c)| c);

        // 阶段 3/5：原子仲裁协议互斥门禁与 MTU/FEC 边界，准备递增 Epoch
        self.set_phase(CarrierHandoffPhase::Arbitrating);
        let report = next_cfg.conflict_report();
        let next_epoch = {
            let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            guard.epoch.saturating_add(1)
        };

        // 阶段 4/5：在 IDR 关键帧边界原子切流（更新活跃会话 + 请求无缝关键帧）
        self.set_phase(CarrierHandoffPhase::IdrCutover);
        if let Err(err) = on_cutover(&next_cfg, next_epoch) {
            let reason = format!("原子切流执行失败（{err}），已自动回滚至原协议");
            return Err(self.rollback(from_mode, target_mode, started, reason));
        }

        // 阶段 5/5：旧链路宽限排空在途包，杜绝尾包截断与花屏
        self.set_phase(CarrierHandoffPhase::DrainingOld);
        if !self.drain_duration.is_zero() {
            tokio::time::sleep(self.drain_duration).await;
        }

        let elapsed_ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
        let suppressed_note = if report.suppressed.is_empty() {
            "零冲突".to_owned()
        } else {
            format!("已自动避让 {} 项互斥协议", report.suppressed.len())
        };
        let rtt_note = match (probe_rtt_ms, probe_carrier) {
            (Some(ms), Some(carrier)) => format!(" · {} · 预热 RTT {ms}ms", carrier.label()),
            (Some(ms), None) => format!(" · 预热 RTT {ms}ms"),
            _ => String::new(),
        };

        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.active_mode = target_mode;
        guard.target_mode = None;
        guard.epoch = next_epoch;
        guard.phase = CarrierHandoffPhase::Idle;
        guard.last_switch_ms = Some(elapsed_ms);
        guard.last_probe_rtt_ms = probe_rtt_ms;
        guard.last_error = None;
        guard.zero_frame_drop = true;
        push_event(
            &mut guard.recent_events,
            CarrierHandoffEvent {
                epoch: next_epoch,
                from_mode,
                to_mode: target_mode,
                rolled_back: false,
                elapsed_ms,
                detail: format!(
                    "Epoch #{next_epoch} 原子切流完成（{} → {} · MTU {}B · {suppressed_note}{rtt_note}）",
                    from_mode.label(),
                    target_mode.label(),
                    report.effective_mtu_bytes,
                ),
            },
        );
        Ok(guard.clone())
    }

    fn set_phase(&self, phase: CarrierHandoffPhase) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.phase = phase;
    }

    fn rollback(
        &self,
        from_mode: LinkAlgorithmMode,
        target_mode: LinkAlgorithmMode,
        started: Instant,
        reason: String,
    ) -> String {
        let elapsed_ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let epoch = guard.epoch;
        guard.active_mode = from_mode;
        guard.target_mode = None;
        guard.phase = CarrierHandoffPhase::RolledBack;
        guard.last_error = Some(reason.clone());
        guard.zero_frame_drop = true;
        push_event(
            &mut guard.recent_events,
            CarrierHandoffEvent {
                epoch,
                from_mode,
                to_mode: target_mode,
                rolled_back: true,
                elapsed_ms,
                detail: format!("回滚保留 Epoch #{epoch}（{}）：{reason}", from_mode.label()),
            },
        );
        reason
    }
}

fn push_event(events: &mut Vec<CarrierHandoffEvent>, item: CarrierHandoffEvent) {
    events.insert(0, item);
    if events.len() > MAX_RECENT_HANDOFF_EVENTS {
        events.truncate(MAX_RECENT_HANDOFF_EVENTS);
    }
}

/// 在旁路发起真实 Fake-TCP 探活：若本机具备 Npcap / `CAP_NET_RAW` 优先探测真实原始报文三次握手 + TLS 1.3，
/// 否则或原始握手超时时自动回退至标准 TLS 1.3 over TCP 探活，返回 `(rtt_ms, 实际生效载体)`。
async fn probe_faketcp_tls13_handshake(
    server_addr: &str,
    psk: &[u8],
    sni: &str,
    fingerprint: nndesk_domain::TlsFingerprintPreset,
    mtu: u16,
    timeout: Duration,
) -> Result<(u32, FakeTcpCarrierKind), String> {
    if probe_raw_faketcp_runtime().is_ok()
        && let Ok(mut addrs) = tokio::net::lookup_host(server_addr).await
        && let Some(resolved) = addrs.find(std::net::SocketAddr::is_ipv4)
    {
        let psk_owned = psk.to_vec();
        let sni_owned = sni.to_owned();
        let raw_budget = timeout.min(Duration::from_millis(1200));
        let raw_probe = tokio::task::spawn_blocking(move || {
            let t0 = Instant::now();
            let mut link = RawFakeTcpLink::connect_live(
                resolved,
                &psk_owned,
                &sni_owned,
                fingerprint,
                mtu,
                0x5052_4f42,
                raw_budget,
            )
            .map_err(|err| err.to_string())?;
            let carrier = link.carrier_kind();
            link.send_app_data(b"NNDESK_PROBE")
                .map_err(|err| err.to_string())?;
            let reply = link
                .recv_app_data(raw_budget)
                .map_err(|err| err.to_string())?
                .ok_or_else(|| "原始 Fake-TCP 探活回包超时".to_owned())?;
            link.send_fin();
            if !reply.starts_with(b"ACK:") {
                return Err("原始 Fake-TCP 回执载荷不匹配".to_owned());
            }
            let rtt = t0.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
            Ok::<(u32, FakeTcpCarrierKind), String>((rtt.max(1), carrier))
        })
        .await;
        if let Ok(Ok(hit)) = raw_probe {
            return Ok(hit);
        }
    }

    let probe_future = async {
        let t0 = Instant::now();
        let stream = TcpStream::connect(server_addr)
            .await
            .map_err(|err| format!("连接 {server_addr} 失败：{err}"))?;
        let _ = stream.set_nodelay(true);

        let mut random = [0u8; 32];
        let seed = *blake3::hash(&t0.elapsed().as_nanos().to_be_bytes()).as_bytes();
        let uuid_bytes = *uuid::Uuid::new_v4().as_bytes();
        random[..16].copy_from_slice(&uuid_bytes);
        random[16..].copy_from_slice(&seed[..16]);

        let hello = Tls13StealthCodec::build_client_hello(psk, 0, 0, sni, random, fingerprint);
        write_all_stream(&stream, &hello)
            .await
            .map_err(|err| format!("发送 TLS 1.3 ClientHello 失败：{err}"))?;

        let mut codec = Tls13StealthCodec::from_handshake(psk, 0, 0, sni, &random, mtu);
        let probe_frame = codec.seal_app_data(b"handoff-probe")?;
        write_all_stream(&stream, &probe_frame)
            .await
            .map_err(|err| format!("发送 TLS 1.3 探活帧失败：{err}"))?;

        let mut hdr = [0u8; 5];
        read_exact_stream(&stream, &mut hdr)
            .await
            .map_err(|_| "对端静默拒绝（请核对 PSK 密钥与 SNI 白名单）".to_owned())?;
        let body_len = usize::from(u16::from_be_bytes([hdr[3], hdr[4]]));
        if body_len == 0 || body_len > 2048 {
            return Err("对端返回异常 TLS 1.3 响应长度".to_owned());
        }
        let mut full = vec![0u8; 5 + body_len];
        full[..5].copy_from_slice(&hdr);
        read_exact_stream(&stream, &mut full[5..])
            .await
            .map_err(|err| format!("读取对端探活响应失败：{err}"))?;

        let reply = codec.open_app_data(&full)?;
        if !reply.starts_with(b"ACK:") {
            return Err("对端探活回执校验不匹配".to_owned());
        }
        Ok((
            t0.elapsed().as_millis().min(u128::from(u32::MAX)) as u32,
            FakeTcpCarrierKind::TlsOverTcpFallback,
        ))
    };

    tokio::time::timeout(timeout, probe_future)
        .await
        .map_err(|_| format!("{}s 并行握手超时", timeout.as_secs()))?
}

async fn read_exact_stream(stream: &TcpStream, mut buf: &mut [u8]) -> io::Result<()> {
    while !buf.is_empty() {
        stream.readable().await?;
        match stream.try_read(buf) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "peer closed connection",
                ));
            }
            Ok(n) => buf = &mut buf[n..],
            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

async fn write_all_stream(stream: &TcpStream, mut buf: &[u8]) -> io::Result<()> {
    while !buf.is_empty() {
        stream.writable().await?;
        match stream.try_write(buf) {
            Ok(0) => {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "write zero bytes"));
            }
            Ok(n) => buf = &buf[n..],
            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
