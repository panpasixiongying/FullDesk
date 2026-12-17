//! UU `[U3]` L1 运营商 QoS 多端口无状态 UDP 探测回显器（零放大、零反射、12 字节定长报文）。
//!
//! 仅对严格满足 `len == 12 && buf[4] == 0x03` 的合法探测报文原样回显，
//! 忽略一切其它畸形或大包，彻底杜绝 UDP 反射放大攻击面。

use std::net::SocketAddr;

use tokio::{net::UdpSocket, sync::oneshot, task::JoinHandle};
use tracing::{debug, info, warn};

/// 与客户端 `nndesk-uu-engine::port_scanner` 严格一致的 12 字节探测包契约。
pub const QOS_PROBE_PACKET_LEN: usize = 12;
pub const QOS_PROBE_PACKET_TYPE: u8 = 0x03;

/// 运行中的多端口无状态 QoS UDP 探测回显器句柄。
pub struct EmbeddedQosProbe {
    ports: Vec<u16>,
    shutdown_txs: Vec<oneshot::Sender<()>>,
    tasks: Vec<JoinHandle<()>>,
}

impl EmbeddedQosProbe {
    /// 按给定本地绑定地址列表启动多端口 UDP 探测回显器；单端口绑定失败时降级跳过，不影响主服务启动。
    pub async fn start(bind_addrs: &[SocketAddr]) -> Self {
        let mut ports = Vec::new();
        let mut shutdown_txs = Vec::new();
        let mut tasks = Vec::new();

        for &addr in bind_addrs {
            match UdpSocket::bind(addr).await {
                Ok(socket) => {
                    let Ok(local_addr) = socket.local_addr() else {
                        continue;
                    };
                    ports.push(local_addr.port());
                    let (tx, mut rx) = oneshot::channel::<()>();
                    shutdown_txs.push(tx);
                    tasks.push(tokio::spawn(async move {
                        let mut buf = [0u8; 64];
                        loop {
                            tokio::select! {
                                _ = &mut rx => break,
                                recv = socket.recv_from(&mut buf) => {
                                    match recv {
                                        Ok((len, peer)) if len == QOS_PROBE_PACKET_LEN && buf[4] == QOS_PROBE_PACKET_TYPE => {
                                            let _ = socket.send_to(&buf[..QOS_PROBE_PACKET_LEN], peer).await;
                                        }
                                        Ok(_) => {}
                                        Err(err) => {
                                            debug!(%err, "QoS 探测 UDP 接收忽略瞬态错误");
                                        }
                                    }
                                }
                            }
                        }
                    }));
                }
                Err(err) => {
                    warn!(%addr, %err, "绑定 QoS 多端口探测 UDP 套接字失败，已跳过该端口");
                }
            }
        }

        if !ports.is_empty() {
            info!(qos_probe_ports = ?ports, "UU L1 多端口 QoS 探测回显器已就绪");
        }
        Self {
            ports,
            shutdown_txs,
            tasks,
        }
    }

    pub fn ports(&self) -> &[u16] {
        &self.ports
    }

    pub async fn shutdown(self) {
        for tx in self.shutdown_txs {
            let _ = tx.send(());
        }
        for task in self.tasks {
            let _ = task.await;
        }
    }
}
