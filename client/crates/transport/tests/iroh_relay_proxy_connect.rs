//! 验证 Iroh 中继客户端在配置 `proxy_url` 后确实向本机 HTTP 代理发送
//! `CONNECT host:port`，证明 Fake-TCP 本机 CONNECT 代理能被 Iroh 中继路径复用。

use std::time::Duration;

use nndesk_application::ports::transport::RelayPolicy;
use nndesk_transport::{EndpointConfig, IrohTransportEndpoint};
use tokio::{io::AsyncReadExt, net::TcpListener};

#[tokio::test]
async fn iroh_relay_client_sends_connect_to_configured_proxy() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind proxy");
    let proxy_addr = listener.local_addr().expect("proxy addr");
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0u8; 2048];
            if let Ok(n) = stream.read(&mut buf).await {
                let _ = tx.send(String::from_utf8_lossy(&buf[..n]).to_string());
            }
        }
    });

    let mut cfg = EndpointConfig::loopback();
    cfg.relay_policy = RelayPolicy::Custom(vec!["https://relay.example.com:443".to_owned()]);
    cfg.proxy_url = Some(format!("http://{proxy_addr}"));
    cfg.online_timeout = Duration::from_millis(500);
    cfg.strict_online_check = false;
    cfg.enable_domestic_stun_probe = false;
    cfg.enable_mdns = false;
    let _endpoint = IrohTransportEndpoint::bind(cfg).await;

    let request = tokio::time::timeout(Duration::from_secs(3), rx)
        .await
        .expect("等待 CONNECT 请求超时")
        .expect("代理监听任务提前退出");
    assert!(
        request.starts_with("CONNECT relay.example.com:443 HTTP/1.1"),
        "Iroh 中继客户端应通过 proxy_url 发送 CONNECT，实际请求：{request:?}"
    );
}
