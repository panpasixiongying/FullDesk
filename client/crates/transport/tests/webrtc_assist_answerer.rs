//! P0-1：Web 触控端 ↔ 被控端 `str0m` WebRTC 协助信令应答与 `nndesk-ctrl` 解析回归测试。

#![cfg(feature = "webrtc-host")]

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use nndesk_transport::webrtc_assist_answerer::{
    MAX_WEB_CTRL_BYTES, WebAssistAnswererConfig, WebAssistCtrlCommand, WebKeyModifiers,
    parse_web_assist_ctrl_command, spawn_web_assist_answerer,
};
use str0m::{
    Candidate, Event, Input, Output, RtcConfig,
    change::SdpAnswer,
    net::{Protocol, Receive},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, UdpSocket},
};
use tokio_util::sync::CancellationToken;

#[test]
fn web_assist_ctrl_parser_accepts_valid_commands_and_rejects_malicious_payloads() {
    let click = parse_web_assist_ctrl_command(
        br#"{"type":"mouse_click","button":"LEFT","x_norm":32768,"y_norm":16384}"#,
    )
    .expect("valid mouse click");
    assert_eq!(
        click,
        WebAssistCtrlCommand::MouseClick {
            button: "left".to_owned(),
            x_norm: 32768,
            y_norm: 16384,
        }
    );

    let win_combo = parse_web_assist_ctrl_command(
        br#"{"type":"combo_key","key":"Win+E","modifiers":{"meta":true,"ctrl":false,"alt":false,"shift":false}}"#,
    )
    .expect("valid win combo");
    assert_eq!(
        win_combo,
        WebAssistCtrlCommand::ComboKey {
            key: "Win+E".to_owned(),
            modifiers: WebKeyModifiers {
                meta: true,
                ctrl: false,
                alt: false,
                shift: false,
            },
        }
    );

    let pf = parse_web_assist_ctrl_command(
        br#"{"type":"port_forward_upsert","rule":{"id":"pf1","name":"SSH","localPort":2222,"remoteHost":"127.0.0.1","remotePort":22,"enabled":true}}"#,
    )
    .expect("valid port forward");
    assert!(matches!(
        pf,
        WebAssistCtrlCommand::PortForwardUpsert {
            local_port: 2222,
            remote_port: 22,
            ..
        }
    ));

    // 安全边界校验：超长载荷、非法按钮、0 端口、越界白板坐标一律拒绝
    let oversized = vec![b'a'; MAX_WEB_CTRL_BYTES + 1];
    assert!(parse_web_assist_ctrl_command(&oversized).is_err());
    assert!(
        parse_web_assist_ctrl_command(
            br#"{"type":"mouse_click","button":"shell_exec","x_norm":0,"y_norm":0}"#
        )
        .is_err()
    );
    assert!(
        parse_web_assist_ctrl_command(
            br#"{"type":"port_forward_upsert","rule":{"id":"x","name":"bad","localPort":0,"remoteHost":"127.0.0.1","remotePort":22,"enabled":true}}"#
        )
        .is_err()
    );
    assert!(
        parse_web_assist_ctrl_command(br#"{"type":"whiteboard_point","x_norm":10001,"y_norm":50}"#)
            .is_err()
    );
}

#[derive(Clone, serde::Serialize)]
struct MockSig {
    seq: u64,
    role: String,
    kind: String,
    payload: String,
}

#[tokio::test]
async fn web_assist_answerer_completes_loopback_str0m_handshake_and_receives_commands() {
    let signals: Arc<Mutex<Vec<MockSig>>> = Arc::new(Mutex::new(Vec::new()));
    let sig_store = Arc::clone(&signals);

    // 启动轻量本机环回 HTTP 信令桩（实现 GET/POST /api/v1/webrtc/signal/{room}）
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind signal");
    let sig_addr = listener.local_addr().expect("signal addr");
    let server_cancel = CancellationToken::new();
    let srv_tok = server_cancel.clone();
    tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                _ = srv_tok.cancelled() => break,
                res = listener.accept() => res,
            };
            let Ok((mut stream, _)) = accepted else {
                break;
            };
            let store = Arc::clone(&sig_store);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 32 * 1024];
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let raw = String::from_utf8_lossy(&buf[..n]);
                let first_line = raw.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("");
                let target = parts.next().unwrap_or("");
                let body_str = raw.split("\r\n\r\n").nth(1).unwrap_or("");

                let resp_json = if method == "POST" {
                    let v: serde_json::Value =
                        serde_json::from_str(body_str).unwrap_or(serde_json::Value::Null);
                    let mut guard = store.lock().unwrap_or_else(|p| p.into_inner());
                    let seq = (guard.len() as u64) + 1;
                    guard.push(MockSig {
                        seq,
                        role: v["role"].as_str().unwrap_or("").to_owned(),
                        kind: v["kind"].as_str().unwrap_or("").to_owned(),
                        payload: v["payload"].as_str().unwrap_or("").to_owned(),
                    });
                    format!(r#"{{"seq":{seq}}}"#)
                } else {
                    let mut role = String::new();
                    let mut after = 0u64;
                    if let Some((_, q)) = target.split_once('?') {
                        for kv in q.split('&') {
                            if let Some((k, v)) = kv.split_once('=') {
                                if k == "role" {
                                    role = v.to_owned();
                                } else if k == "after" {
                                    after = v.parse().unwrap_or(0);
                                }
                            }
                        }
                    }
                    let guard = store.lock().unwrap_or_else(|p| p.into_inner());
                    let list: Vec<MockSig> = guard
                        .iter()
                        .filter(|s| s.seq > after && s.role != role)
                        .cloned()
                        .collect();
                    serde_json::json!({ "signals": list }).to_string()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_json.len(),
                    resp_json
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    // 启动被控端 Web 协助 str0m 应答器
    let received: Arc<Mutex<Vec<WebAssistCtrlCommand>>> = Arc::new(Mutex::new(Vec::new()));
    let rx_capture = Arc::clone(&received);
    let host_cancel = CancellationToken::new();
    let _host_handle = spawn_web_assist_answerer(
        WebAssistAnswererConfig {
            server_url: format!("http://{sig_addr}"),
            room_code: "room-e2e-test".to_owned(),
            stealth_knock_token: None,
            signal_token: String::new(),
            enable_stun: false,
            ttl: Duration::from_secs(15),
            screen_frame_source: None,
        },
        Arc::new(move |cmd| {
            rx_capture
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(cmd);
        }),
        host_cancel.clone(),
    );

    // 构造模拟浏览器 Offer 端（str0m::Rtc + nndesk-ctrl DataChannel）
    let now = Instant::now();
    let crypto = Arc::new(str0m::crypto::from_feature_flags());
    let mut browser = RtcConfig::new().set_crypto_provider(crypto).build(now);
    let browser_sock = UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
        .await
        .expect("bind browser udp");
    let browser_addr = browser_sock.local_addr().expect("browser addr");
    browser.add_local_candidate(Candidate::host(browser_addr, Protocol::Udp).expect("cand"));

    let mut change = browser.sdp_api();
    let dc_id = change.add_channel("nndesk-ctrl".to_owned());
    let (offer, pending) = change.apply().expect("apply offer");

    // 浏览器写入 Offer 到信令桩
    {
        let mut guard = signals.lock().unwrap_or_else(|p| p.into_inner());
        guard.push(MockSig {
            seq: 1,
            role: "viewer".to_owned(),
            kind: "offer".to_owned(),
            payload: offer.to_sdp_string(),
        });
    }

    // 等待被控端产出 Answer SDP
    let answer_sdp = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(ans) = signals
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .iter()
                .find(|s| s.role == "host" && s.kind == "answer")
                .map(|s| s.payload.clone())
            {
                return ans;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("host answer should arrive within 5s");

    let answer = SdpAnswer::from_sdp_string(&answer_sdp).expect("valid answer sdp");
    browser
        .sdp_api()
        .accept_answer(pending, answer)
        .expect("accept answer");

    // 驱动浏览器侧 str0m 环回收发，DataChannel 打开后发送 Win+E 与 Unicode 中文文本
    let mut sent_cmds = false;
    let mut buf = vec![0u8; 2048];
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        let next_at = loop {
            match browser.poll_output().expect("poll browser") {
                Output::Timeout(at) => break at,
                Output::Transmit(tx) => {
                    let _ = browser_sock.send_to(&tx.contents, tx.destination).await;
                }
                Output::Event(Event::ChannelOpen(cid, _)) if cid == dc_id && !sent_cmds => {
                    if let Some(mut ch) = browser.channel(dc_id) {
                        let _ = ch.write(
                            false,
                            br#"{"type":"combo_key","key":"Win+E","modifiers":{"meta":true}}"#,
                        );
                        let _ = ch.write(
                            false,
                            r#"{"type":"unicode_text","text":"你好nnDesk"}"#.as_bytes(),
                        );
                        sent_cmds = true;
                    }
                }
                Output::Event(_) => {}
            }
        };

        if received.lock().unwrap_or_else(|p| p.into_inner()).len() >= 2 {
            break;
        }

        let wait = next_at
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(25));
        tokio::select! {
            _ = tokio::time::sleep(wait) => {
                let _ = browser.handle_input(Input::Timeout(Instant::now()));
            }
            Ok((n, src)) = browser_sock.recv_from(&mut buf) => {
                if let Ok(contents) = buf[..n].try_into() {
                    let _ = browser.handle_input(Input::Receive(
                        Instant::now(),
                        Receive {
                            proto: Protocol::Udp,
                            source: src,
                            destination: browser_addr,
                            contents,
                        },
                    ));
                }
            }
        }
    }

    host_cancel.cancel();
    server_cancel.cancel();

    let got = received.lock().unwrap_or_else(|p| p.into_inner()).clone();
    assert!(
        got.len() >= 2,
        "被控端应通过真实 WebRTC DataChannel 收到至少 2 条 Web 控制指令，实际收到：{got:?}"
    );
    assert!(matches!(
        &got[0],
        WebAssistCtrlCommand::ComboKey { key, modifiers } if key == "Win+E" && modifiers.meta
    ));
    assert!(matches!(
        &got[1],
        WebAssistCtrlCommand::UnicodeText { text } if text == "你好nnDesk"
    ));
    let _unused: HashMap<u8, u8> = HashMap::new();
}
