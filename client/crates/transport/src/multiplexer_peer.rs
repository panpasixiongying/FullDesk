//! `IrohPeerTransport` 的 `PeerTransport` 端口实现、Plane 0 未知扩展控制帧容错读取与有界关闭流程。
//!
//! @author kongweiguang

use std::time::{Duration, Instant};

use bytes::Bytes;
use iroh::endpoint::VarInt;
use nndesk_application::{
    AppError,
    executor::ShutdownDeadline,
    ports::transport::{BulkStream, IncomingVideoFrame, PeerConnectionStats, PeerTransport},
};
use nndesk_domain::EndpointIdentity;
use nndesk_protocol::{
    BulkChannelKind, ControlMessage, DatagramPacket, ForkStreamFrame, VideoFrameHeader,
};
use tokio::task::JoinHandle;

use crate::{
    bulk_stream::IrohBulkStream,
    control_plane::{
        BULK_STREAM_PRIORITY, FORK_STREAM_PRIORITY, await_or_abort_tasks, truncate_utf8_bytes,
    },
    multiplexer::IrohPeerTransport,
};

const CONTROL_CLOSE_FLUSH_BUDGET: Duration = Duration::from_millis(250);
const MAX_CLOSE_REASON_BYTES: usize = 512;

impl Drop for IrohPeerTransport {
    /// 兜底释放后台任务句柄并取消令牌，防止上层直接丢弃连接对象时泄漏协程。
    fn drop(&mut self) {
        self.shutdown.cancel();
        self.control.mark_closed_if_pending();
        self.incoming_video.close();
        self.video_hub.abort_all();
        if let Ok(mut guard) = self.tasks.try_lock() {
            for handle in guard.drain(..) {
                handle.abort();
            }
        }
    }
}

#[async_trait::async_trait]
impl PeerTransport for IrohPeerTransport {
    /// 主连接的用途不受媒体链路切换影响。
    fn connection_purpose(&self) -> nndesk_application::ports::transport::ConnectionPurpose {
        crate::quic_adapter::negotiated_purpose(&self.conn).expect("validated NNDesk ALPN")
    }

    /// 手动强制中继会撤销在途探测并使已发布的直连进入回退。
    fn set_p2p_force_relay(&self, enabled: bool) {
        if let Some(actor) = &self.upgrade {
            actor.force_relay(enabled);
        }
    }
    /// 将动态端口调用分派至同一具象会话控制器；处于 Fake-TCP 穿透模式时自动屏蔽 UDP P2P 升级位防回退被封路径。
    fn configure_p2p_upgrade(&self, bits: u64) {
        let effective_bits = {
            let dp = self.uu_dataplane.lock().unwrap_or_else(|p| p.into_inner());
            if dp.config().effective_webrtc_p2p_upgrade() {
                bits
            } else {
                bits & !(nndesk_protocol::FEAT_OOB_P2P_UPGRADE
                    | nndesk_protocol::FEAT_WEBRTC_SIGNAL)
            }
        };
        IrohPeerTransport::configure_p2p_upgrade(self, effective_bits);
    }
    /// 只通过本会话信令队列驱动探测。
    fn handle_p2p_upgrade_signal(&self, msg: nndesk_protocol::P2pUpgradeMessage) {
        IrohPeerTransport::handle_p2p_upgrade_signal(self, msg);
    }
    /// UI 只读取本连接 actor 的状态，能力尚未协商时隐藏升级入口。
    fn p2p_upgrade_phase(&self) -> nndesk_domain::P2pUpgradePhase {
        self.upgrade
            .as_ref()
            .map_or(nndesk_domain::P2pUpgradePhase::Unavailable, |actor| {
                actor.phase()
            })
    }

    /// 请求通过同步单飞门闩，避免用户连点创建多轮套接字。
    fn trigger_p2p_upgrade(&self) -> bool {
        self.upgrade.as_ref().is_some_and(|actor| actor.trigger())
    }
    fn remote_endpoint_id(&self) -> EndpointIdentity {
        self.remote_id.clone()
    }

    /// 使用与 ABR 一致的当前路由采样。
    fn stats(&self) -> PeerConnectionStats {
        let mut tracker = self
            .stats_tracker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.sample_active(&mut tracker)
    }

    /// 所有业务发送入口与切换标记共用一把顺序锁。
    async fn send_control(&self, message: &ControlMessage) -> Result<(), AppError> {
        self.mux.writer.write(message.clone()).await
    }

    /// 读取下一条已知控制消息：对端新版本末尾追加的未知变体记录 `warn!` 后跳过继续读取，
    /// 绝不因前向扩展炸断整条会话；帧长超限、已知变体畸形与流 EOF 保持原有报错/结束语义。
    async fn recv_control(&self) -> Result<Option<ControlMessage>, AppError> {
        let mut rx = self.control_rx.lock().await;
        let next = tokio::select! {biased; next=rx.recv()=>next.unwrap_or(Ok(None)),_=self.shutdown.cancelled()=>Ok(None)};
        if !matches!(next, Ok(Some(_))) {
            rx.close();
        }
        next
    }

    /// 通过当前活跃路径的 `0x80` Fork Bi-Stream 发送一帧协议扩展消息。
    /// 每次发送使用独立短流并在写完单帧后 FIN；OOB 切流后自动走新路径。
    async fn send_fork_stream_frame(&self, frame: &ForkStreamFrame) -> Result<(), AppError> {
        let encoded = frame
            .encode()
            .map_err(|err| AppError::Transport(format!("Fork 控制流编码失败：{err}")))?;
        let mut wire = Vec::with_capacity(1 + encoded.len());
        wire.push(nndesk_protocol::FORK_STREAM_TAG);
        wire.extend_from_slice(&encoded);
        let mut path_retry_used = false;
        loop {
            let (epoch, conn) = self.mux.route.snapshot();
            let result = async {
                let (mut send, _recv) =
                    tokio::time::timeout(Duration::from_secs(3), conn.open_bi())
                        .await
                        .map_err(|_| AppError::Timeout("打开 Fork 控制流超时".to_owned()))?
                        .map_err(|err| {
                            AppError::Transport(format!("打开 Fork 控制流失败：{err}"))
                        })?;
                let _ = send.set_priority(FORK_STREAM_PRIORITY);
                send.write_all(&wire)
                    .await
                    .map_err(|err| AppError::Transport(format!("写入 Fork 控制流失败：{err}")))?;
                send.finish()
                    .map_err(|err| AppError::Transport(format!("结束 Fork 控制流失败：{err}")))?;
                Ok::<(), AppError>(())
            }
            .await;
            match result {
                Ok(()) => return Ok(()),
                Err(err) => {
                    // OOB 切流可能恰好发生在打开/写入期间：路径代次变化时在新路径重试一次，
                    // 业务层用 request/stroke 标识做幂等去重，避免旧路径半帧被重复消费。
                    let (next_epoch, _) = self.mux.route.snapshot();
                    if !path_retry_used
                        && next_epoch != epoch
                        && frame.flags & nndesk_protocol::FORK_STREAM_FLAG_IDEMPOTENT != 0
                    {
                        path_retry_used = true;
                        continue;
                    }
                    return Err(err);
                }
            }
        }
    }

    /// 接收一帧 Fork 控制流消息；连接关闭或取消时返回 `Ok(None)`。
    async fn recv_fork_stream_frame(&self) -> Result<Option<ForkStreamFrame>, AppError> {
        let mut rx = self.fork_rx.lock().await;
        let next = tokio::select! {
            biased;
            item = rx.recv() => item,
            _ = self.shutdown.cancelled() => None,
            _ = self.conn.closed() => None,
        };
        Ok(next)
    }

    /// 报文整体写入；若直连已关闭可安全地在主路径重试失败的提交。
    /// 在 `UuEnhanced` 模式下透明叠加 `[U6]` 首包填充混淆与 `[U8]` 公网弱网（丢包 ≥3%）自适应 FEC 冗余分片。
    async fn send_datagram(&self, packet: &DatagramPacket) -> Result<(), AppError> {
        let (_, conn) = self.mux.route.snapshot();
        let encoded = packet.to_bytes()?;
        let peer_stats = self.stats();
        let max_dgram = conn.max_datagram_size();
        let outbound_frames: Vec<Vec<u8>> = {
            let mut dp = self.uu_dataplane.lock().unwrap_or_else(|p| p.into_inner());
            let mode = dp.effective_mode();
            let mtu_cap = usize::from(dp.config().effective_mtu_bytes());
            let effective_max = max_dgram.map_or(mtu_cap, |m| m.min(mtu_cap));
            if matches!(
                mode,
                nndesk_domain::LinkAlgorithmMode::UuEnhanced
                    | nndesk_domain::LinkAlgorithmMode::FakeTcpStealth
            ) {
                // Fake-TCP 模式下 `effective_qos_first_packet_obfs()` 恒为 false，自动跳过 `[U6]` 防止破坏 TLS 1.3 记录头。
                let candidate = dp.wrap_outbound_datagram(&encoded);
                let base = if candidate.len() <= effective_max {
                    candidate
                } else {
                    encoded.clone()
                };
                if peer_stats.packet_loss_pct >= 3.0
                    && !matches!(
                        peer_stats.path_kind,
                        nndesk_domain::TransportPathKind::DirectLan
                    )
                {
                    let protected = dp.encode_media_group(
                        peer_stats.path_kind,
                        peer_stats.packet_loss_pct,
                        false,
                        std::slice::from_ref(&base),
                    );
                    if protected.iter().all(|p| p.len() <= effective_max) {
                        protected
                    } else {
                        vec![base]
                    }
                } else {
                    vec![base]
                }
            } else {
                vec![encoded]
            }
        };
        for frame in outbound_frames {
            if let Some(max_size) = max_dgram
                && frame.len() > max_size
            {
                return Err(AppError::Transport(format!(
                    "Datagram 长度 {} 超过当前连接 Path MTU 上限 {}",
                    frame.len(),
                    max_size
                )));
            }
            let bytes = Bytes::from(frame);
            conn.send_datagram(bytes.clone())
                .or_else(|err| {
                    if matches!(conn, crate::quic_adapter::QuicConn::Noq(_))
                        && conn.close_reason().is_some()
                    {
                        self.conn.send_datagram(bytes)
                    } else {
                        Err(err)
                    }
                })
                .map_err(|err| AppError::Transport(format!("发送 Plane 1 Datagram 失败：{err}")))?;
        }
        Ok(())
    }

    /// 单个消费者可同时收到两个端点的数据报。
    async fn recv_datagram(&self) -> Result<Option<DatagramPacket>, AppError> {
        let mut rx = self.datagram_rx.lock().await;
        let next = tokio::select! {biased; next=rx.recv()=>next.unwrap_or(Ok(None)),_=self.shutdown.cancelled()=>Ok(None)};
        if matches!(next, Ok(None)) {
            rx.close();
        }
        next
    }

    async fn send_video_frame(
        &self,
        header: &VideoFrameHeader,
        payload: &[u8],
    ) -> Result<(), AppError> {
        self.enqueue_video_frame(header, payload, false)
    }

    async fn recv_video_frame(&self) -> Result<Option<IncomingVideoFrame>, AppError> {
        Ok(self.incoming_video.pop().await)
    }

    /// 流在打开时固定路由，切换不会迁移已打开的双工流。
    async fn open_bulk_stream(
        &self,
        kind: BulkChannelKind,
    ) -> Result<Box<dyn BulkStream>, AppError> {
        let (mut send, recv) = self
            .mux
            .route
            .snapshot()
            .1
            .open_bi()
            .await
            .map_err(|err| AppError::Transport(format!("打开 Plane 3 批量子流失败：{err}")))?;
        let _ = send.set_priority(BULK_STREAM_PRIORITY);
        send.write_all(&[kind as u8])
            .await
            .map_err(|err| AppError::Transport(format!("写入 Plane 3 子通道标识失败：{err}")))?;
        Ok(Box::new(IrohBulkStream::new(send, recv)))
    }

    async fn accept_bulk_stream(
        &self,
    ) -> Result<Option<(BulkChannelKind, Box<dyn BulkStream>)>, AppError> {
        let mut rx = self.bulk_rx.lock().await;
        tokio::select! {biased; item=rx.recv()=>Ok(item),_=self.conn.closed()=>Ok(None),_=self.shutdown.cancelled()=>Ok(None)}
    }

    /// 在同一截止时间内等待升级演员释放直连套接字及四平面任务。
    async fn close(&self, reason: &str, deadline: Instant) -> Result<(), AppError> {
        let budget = ShutdownDeadline::at(deadline);
        let flush_deadline =
            ShutdownDeadline::from_timeout(CONTROL_CLOSE_FLUSH_BUDGET).earlier(budget);
        if !flush_deadline.is_expired()
            && let Ok(mut send_guard) =
                tokio::time::timeout(flush_deadline.remaining(), self.control.send.lock()).await
            && let Some(send) = send_guard.as_mut()
        {
            let _ = send.finish();
            let stopped_budget = flush_deadline.remaining();
            if !stopped_budget.is_zero() {
                let _ = tokio::time::timeout(stopped_budget, send.stopped()).await;
            }
        }

        self.shutdown.cancel();
        self.control.mark_closed_if_pending();
        self.incoming_video.close();

        let reason_bytes = truncate_utf8_bytes(reason, MAX_CLOSE_REASON_BYTES);
        self.conn.close(VarInt::from_u32(0), reason_bytes);

        let upgrade_result = if let Some(actor) = &self.upgrade {
            actor.join(budget).await
        } else {
            Ok(())
        };

        let mut handles: Vec<JoinHandle<()>> = {
            let mut guard = self.tasks.lock().await;
            std::mem::take(&mut *guard)
        };
        handles.extend(self.video_hub.drain_tasks());
        if await_or_abort_tasks(handles, budget).await {
            return Err(AppError::Timeout("关闭四平面复用后台任务超时".to_owned()));
        }
        upgrade_result
    }
}
