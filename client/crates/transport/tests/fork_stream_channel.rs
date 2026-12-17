//! Fork `0x80` Bi-Stream 收发契约测试：真实回环 Iroh 连接双向传输，且不影响 Plane 0。

use std::time::{Duration, Instant};

use nndesk_application::ports::transport::{PeerTransport, TransportEndpoint};
use nndesk_protocol::{ControlMessage, ForkStreamFrame};
use nndesk_transport::{EndpointConfig, IrohTransportEndpoint};

async fn connect_loopback_pair() -> Result<
    (
        IrohTransportEndpoint,
        IrohTransportEndpoint,
        Box<dyn PeerTransport>,
        Box<dyn PeerTransport>,
    ),
    Box<dyn std::error::Error>,
> {
    let host_ep = IrohTransportEndpoint::bind(EndpointConfig::loopback()).await?;
    let viewer_ep = IrohTransportEndpoint::bind(EndpointConfig::loopback()).await?;
    let host_addr = host_ep.local_peer_address()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let (viewer_res, host_res) =
        tokio::join!(viewer_ep.connect(host_addr, deadline), host_ep.accept());
    Ok((host_ep, viewer_ep, host_res?, viewer_res?))
}

#[tokio::test]
async fn fork_stream_frames_round_trip_without_affecting_control_plane()
-> Result<(), Box<dyn std::error::Error>> {
    let (host_ep, viewer_ep, host_conn, viewer_conn) = connect_loopback_pair().await?;

    let request = ForkStreamFrame::new(0x0006, 0, vec![1, 2, 3, 4]);
    viewer_conn.send_fork_stream_frame(&request).await?;
    let received =
        tokio::time::timeout(Duration::from_secs(5), host_conn.recv_fork_stream_frame()).await??;
    assert_eq!(received, Some(request));

    let response = ForkStreamFrame::new(0x0007, 1, vec![9, 8, 7]);
    host_conn.send_fork_stream_frame(&response).await?;
    let received =
        tokio::time::timeout(Duration::from_secs(5), viewer_conn.recv_fork_stream_frame())
            .await??;
    assert_eq!(received, Some(response));

    // Fork 流与 Plane 0 相互隔离：Fork 帧之后普通控制消息仍正常到达。
    let control = ControlMessage::SetForceRelay { enabled: true };
    viewer_conn.send_control(&control).await?;
    assert_eq!(host_conn.recv_control().await?, Some(control));

    let deadline = Instant::now() + Duration::from_secs(5);
    host_conn.close("test complete", deadline).await?;
    viewer_conn.close("test complete", deadline).await?;
    let deadline = Instant::now() + Duration::from_secs(5);
    host_ep.shutdown(deadline).await?;
    viewer_ep.shutdown(deadline).await?;
    Ok(())
}
