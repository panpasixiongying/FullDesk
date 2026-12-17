//! 开发者实时日志转发（UDP NDJSON）与全操作审计轨迹环形缓冲回归测试。

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, UdpSocket},
    thread,
    time::Duration,
};

use nndesk_application::{
    fork::{
        DevLogTargetMode, ForkSettings, derive_cloud_dev_log_sink_from_url,
        resolve_effective_dev_log_sink,
    },
    ports::transport::RelayPolicy,
};
use nndesk_infrastructure::{
    ActionTraceInput, ActionTraceStatus, DEFAULT_DEV_LOG_HTTP_PORT, DEFAULT_DEV_LOG_PORT,
    DEV_LOG_PING_ACK, DevLogEnvelope, configure_dev_log_stream,
    configure_dev_log_stream_with_token, dev_log_stream_config_snapshot,
    normalize_dev_log_sink_addr, recent_action_traces, record_action_trace, test_dev_log_sink,
    test_dev_log_sink_with_token,
};

/// 验证地址规整化支持裸 IPv4、显式 `ip:port`、IPv6、HTTP URL 及云端目标推导。
#[test]
fn normalize_dev_log_sink_addr_handles_default_port_and_ipv6() {
    assert_eq!(normalize_dev_log_sink_addr(""), None);
    assert_eq!(normalize_dev_log_sink_addr("   "), None);
    assert_eq!(
        normalize_dev_log_sink_addr("192.168.88.121"),
        Some(format!("192.168.88.121:{DEFAULT_DEV_LOG_PORT}"))
    );
    assert_eq!(
        normalize_dev_log_sink_addr("192.168.88.121:20001"),
        Some("192.168.88.121:20001".to_owned())
    );
    assert_eq!(
        normalize_dev_log_sink_addr("::1"),
        Some(format!("[::1]:{DEFAULT_DEV_LOG_PORT}"))
    );
    assert_eq!(
        normalize_dev_log_sink_addr("HTTP://203.0.113.65:19889/"),
        Some("http://203.0.113.65:19889".to_owned())
    );
    assert_eq!(
        derive_cloud_dev_log_sink_from_url("http://203.0.113.65:3340/"),
        Some(format!("http://203.0.113.65:{DEFAULT_DEV_LOG_HTTP_PORT}"))
    );
    assert_eq!(
        derive_cloud_dev_log_sink_from_url("https://relay.example.com:21116"),
        Some(format!(
            "http://relay.example.com:{DEFAULT_DEV_LOG_HTTP_PORT}"
        ))
    );

    let cloud_fork = ForkSettings {
        dev_log_target_mode: DevLogTargetMode::CloudServer,
        dev_log_sink_addr: "192.168.88.121:19888".to_owned(),
        ..ForkSettings::default()
    };
    assert_eq!(
        resolve_effective_dev_log_sink(
            &RelayPolicy::Custom(vec!["http://203.0.113.65:3340".to_owned()]),
            &cloud_fork,
            None
        ),
        format!("http://203.0.113.65:{DEFAULT_DEV_LOG_HTTP_PORT}")
    );
    assert_eq!(
        resolve_effective_dev_log_sink(
            &RelayPolicy::DefaultN0,
            &cloud_fork,
            Some("http://203.0.113.65:21116")
        ),
        format!("http://203.0.113.65:{DEFAULT_DEV_LOG_HTTP_PORT}")
    );
}

/// 验证本地模拟收集端可真实接收 `Ping` 回包确认，并实时收到 `ActionTrace` 与落盘环形缓冲。
#[test]
fn dev_log_stream_ping_ack_and_realtime_action_trace_loopback() {
    let collector = UdpSocket::bind("127.0.0.1:0").expect("bind loopback collector");
    collector
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("set collector timeout");
    let collector_addr = collector.local_addr().expect("collector local addr");

    let recv_handle = thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut saw_ping = false;
        let mut saw_action = false;
        for _ in 0..8 {
            let Ok((n, src)) = collector.recv_from(&mut buf) else {
                break;
            };
            if let Ok(env) = serde_json::from_slice::<DevLogEnvelope>(&buf[..n]) {
                match env {
                    DevLogEnvelope::Ping { .. } => {
                        saw_ping = true;
                        let _ = collector.send_to(DEV_LOG_PING_ACK, src);
                    }
                    DevLogEnvelope::ActionTrace { record, .. }
                        if record.action == "negotiate_profile_test"
                            && record.status == ActionTraceStatus::Fallback =>
                    {
                        saw_action = true;
                        break;
                    }
                    _ => {}
                }
            }
        }
        (saw_ping, saw_action)
    });

    let addr_str = collector_addr.to_string();
    let ping_msg = test_dev_log_sink(&addr_str, "desktop").expect("ping must receive ACK");
    assert!(ping_msg.contains("连通正常"));

    configure_dev_log_stream(true, &addr_str, "desktop");
    let (active, saved_addr) = dev_log_stream_config_snapshot();
    assert!(active);
    assert_eq!(saved_addr, addr_str);

    record_action_trace(ActionTraceInput {
        session_id: Some("test-sid-001".to_owned()),
        category: "codec",
        action: "negotiate_profile_test",
        requested: "Av1".to_owned(),
        applied: "Hevc".to_owned(),
        status: ActionTraceStatus::Fallback,
        reason: Some("模拟 GPU 不支持 AV1 回退 HEVC".to_owned()),
        link_context: Some("DirectLan/Hevc/60fps".to_owned()),
    });

    let traces = recent_action_traces(20);
    assert!(
        traces
            .iter()
            .any(|t| t.action == "negotiate_profile_test" && t.status == ActionTraceStatus::Fallback)
    );

    let (saw_ping, saw_action) = recv_handle.join().expect("collector thread joined");
    configure_dev_log_stream(false, "", "desktop");
    assert!(saw_ping);
    assert!(saw_action);

    // 验证 HTTP 批量模式：带 X-Log-Token 鉴权的 /ping 探测与 /ingest 批量写入。
    let http_listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback http collector");
    let http_addr = http_listener.local_addr().expect("http local addr");
    let http_url = format!("http://{http_addr}");
    let http_thread = thread::spawn(move || {
        let mut saw_http_ping = false;
        let mut saw_http_ingest_action = false;
        let mut saw_valid_token = false;
        for _ in 0..4 {
            let Ok((mut stream, _)) = http_listener.accept() else {
                break;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
            let mut req_line = String::new();
            if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                continue;
            }
            let path = req_line.split_whitespace().nth(1).unwrap_or("").to_owned();
            let mut content_len = 0usize;
            let mut token = String::new();
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h).unwrap_or(0) == 0 {
                    break;
                }
                let t = h.trim();
                if t.is_empty() {
                    break;
                }
                if let Some((k, v)) = t.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        content_len = v.trim().parse().unwrap_or(0);
                    } else if k.eq_ignore_ascii_case("x-log-token") {
                        token = v.trim().to_owned();
                    }
                }
            }
            let mut body = vec![0u8; content_len];
            if content_len > 0 {
                let _ = reader.read_exact(&mut body);
            }
            if token != "secret-tok-42" {
                let _ = stream.write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                );
                continue;
            }
            saw_valid_token = true;
            if path == "/ping" {
                saw_http_ping = true;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    DEV_LOG_PING_ACK.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(DEV_LOG_PING_ACK);
            } else if path == "/ingest" {
                if let Ok(batch) = serde_json::from_slice::<Vec<DevLogEnvelope>>(&body)
                    && batch.iter().any(|env| {
                        matches!(
                            env,
                            DevLogEnvelope::ActionTrace { record, .. }
                                if record.action == "http_batch_trace_test"
                        )
                    })
                {
                    saw_http_ingest_action = true;
                }
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}",
                );
                if saw_http_ingest_action {
                    break;
                }
            }
        }
        (saw_valid_token, saw_http_ping, saw_http_ingest_action)
    });

    // 错误令牌必须明确返回 401 提示。
    let bad_tok_err = test_dev_log_sink_with_token(&http_url, Some("wrong-token"), "desktop")
        .expect_err("wrong token must return 401");
    assert!(bad_tok_err.contains("401"));

    // 正确令牌探测必须返回连通正常。
    let http_ping_msg = test_dev_log_sink_with_token(&http_url, Some("secret-tok-42"), "desktop")
        .expect("http ping with valid token must succeed");
    assert!(http_ping_msg.contains("连通正常"));

    configure_dev_log_stream_with_token(true, &http_url, Some("secret-tok-42"), "desktop");
    record_action_trace(ActionTraceInput {
        session_id: Some("test-sid-http".to_owned()),
        category: "transport",
        action: "http_batch_trace_test",
        requested: "CloudServer".to_owned(),
        applied: "HttpBatch".to_owned(),
        status: ActionTraceStatus::Applied,
        reason: None,
        link_context: Some("Relay/Hevc/60fps".to_owned()),
    });

    let (saw_valid_token, saw_http_ping, saw_http_ingest_action) =
        http_thread.join().expect("http collector thread joined");
    configure_dev_log_stream(false, "", "desktop");
    assert!(saw_valid_token);
    assert!(saw_http_ping);
    assert!(saw_http_ingest_action);
}

#[test]
fn handle_alert_suppresses_startup_delta_warmup_but_keeps_abs_and_steady_leak_alerts() {
    use nndesk_infrastructure::{
        HANDLE_ALERT_ABS_THRESHOLD, HANDLE_ALERT_DELTA_60S_THRESHOLD, HANDLE_ALERT_STARTUP_WARMUP,
        ProcessHealthSnapshot,
    };

    let startup_climb = ProcessHealthSnapshot {
        handle_count: 1_450,
        handle_delta_60s: 1_100,
        ..Default::default()
    };
    // 冷启动 45s 预热期内的一次性线程池建池不应误报
    assert!(!startup_climb.is_handle_alert_at(Duration::from_secs(30)));
    // 超过预热期后，同等 60s 净增必须立即告警
    assert!(startup_climb.is_handle_alert_at(HANDLE_ALERT_STARTUP_WARMUP));

    // 绝对句柄数超限（>= 2500）即使在启动 0 秒也必须立即告警
    let abs_high = ProcessHealthSnapshot {
        handle_count: HANDLE_ALERT_ABS_THRESHOLD,
        handle_delta_60s: 0,
        ..Default::default()
    };
    assert!(abs_high.is_handle_alert_at(Duration::ZERO));

    // 稳态微小波动不触发告警
    let steady = ProcessHealthSnapshot {
        handle_count: 960,
        handle_delta_60s: HANDLE_ALERT_DELTA_60S_THRESHOLD - 1,
        ..Default::default()
    };
    assert!(!steady.is_handle_alert_at(Duration::from_secs(600)));
}
