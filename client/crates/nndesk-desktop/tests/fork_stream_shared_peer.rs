//! `SharedPeerTransport` 的 Fork 控制流转发回归测试：真实回环 Iroh 连接双向传输。
//!
//! @author kongweiguang

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use nndesk_application::ports::transport::{PeerTransport, TransportEndpoint};
use nndesk_desktop::shared_peer::SharedPeerTransport;
use nndesk_protocol::{ForkMessage, ForkStreamFrame};
use nndesk_transport::{EndpointConfig, IrohTransportEndpoint};

#[tokio::test]
async fn shared_peer_transport_forwards_fork_frames_both_directions()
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

    let request = ForkMessage::UiTreeRequest {
        request_id: 77,
        max_nodes: 16,
    }
    .to_frame()?;
    viewer.send_fork_stream_frame(&request).await?;
    let received =
        tokio::time::timeout(Duration::from_secs(5), host.recv_fork_stream_frame()).await??;
    assert_eq!(received, Some(request));

    let response = ForkMessage::UiTreeResponse {
        request_id: 77,
        window_title: "fork".to_owned(),
        screen_width: 1920,
        screen_height: 1080,
        nodes_json: "[]".to_owned(),
    }
    .to_frame()?;
    host.send_fork_stream_frame(&response).await?;
    let received =
        tokio::time::timeout(Duration::from_secs(5), viewer.recv_fork_stream_frame()).await??;
    assert_eq!(received, Some(response));

    let frame = ForkStreamFrame::new(0x0007, 0, b"raw".to_vec());
    viewer.send_fork_stream_frame(&frame).await?;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), host.recv_fork_stream_frame()).await??,
        Some(frame)
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    viewer.close("test complete", deadline).await?;
    host.close("test complete", deadline).await?;
    let deadline = Instant::now() + Duration::from_secs(5);
    host_ep.shutdown(deadline).await?;
    viewer_ep.shutdown(deadline).await?;
    Ok(())
}
