//! 无头宿主 `SharedPeerTransport` 的 Fork 控制流转发回归测试：真实回环 Iroh 连接。
//!
//! @author kongweiguang

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use nndesk_application::ports::transport::{PeerTransport, TransportEndpoint};
use nndesk_host::shared_peer::SharedPeerTransport;
use nndesk_protocol::ForkMessage;
use nndesk_transport::{EndpointConfig, IrohTransportEndpoint};

#[tokio::test]
async fn headless_shared_peer_transport_forwards_fork_frames()
-> Result<(), Box<dyn std::error::Error>> {
    let host_ep = IrohTransportEndpoint::bind(EndpointConfig::loopback()).await?;
    let viewer_ep = IrohTransportEndpoint::bind(EndpointConfig::loopback()).await?;
    let host_addr = host_ep.local_peer_address()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let (viewer_res, host_res) = tokio::join!(
        viewer_ep.connect_peer(host_addr, deadline),
        host_ep.accept_peer()
    );
    let viewer = SharedPeerTransport::new(Arc::new(viewer_res?));
    let host = SharedPeerTransport::new(Arc::new(host_res?));

    let request = ForkMessage::ThumbnailRequest {
        width: 320,
        height: 180,
        quality: 72,
    }
    .to_frame()?;
    viewer.send_fork_stream_frame(&request).await?;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), host.recv_fork_stream_frame()).await??,
        Some(request)
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    viewer.close("test complete", deadline).await?;
    host.close("test complete", deadline).await?;
    let deadline = Instant::now() + Duration::from_secs(5);
    host_ep.shutdown(deadline).await?;
    viewer_ep.shutdown(deadline).await?;
    Ok(())
}
