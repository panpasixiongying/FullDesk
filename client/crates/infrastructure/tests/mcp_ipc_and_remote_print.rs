//! 本地认证 MCP IPC 桥、人工接管熔断、像素 `dhash64` 与安全远程打印落盘集成测试。

use std::{
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

use nndesk_domain::{
    LinkAlgorithmMode, McpBridgeDescriptor, McpBridgeDeviceSummary, McpBridgeOp, McpBridgeRequest,
    McpBridgeResponse, McpBridgeRole, UuEngineConfig, UuEngineTelemetry,
};
use nndesk_infrastructure::{
    HumanPauseTracker, MAX_REMOTE_PRINT_BYTES, McpBridgeHandler, McpBridgeServer,
    compute_dhash64_pixels, sanitize_print_file_name, stage_remote_print_job,
};

struct TestMcpHandler {
    pause: Arc<HumanPauseTracker>,
    clicks: Arc<AtomicU32>,
}

impl McpBridgeHandler for TestMcpHandler {
    fn role(&self) -> McpBridgeRole {
        McpBridgeRole::Desktop
    }

    fn handle(&self, op: McpBridgeOp) -> McpBridgeResponse {
        match op {
            McpBridgeOp::Ping => McpBridgeResponse::Pong {
                role: McpBridgeRole::Desktop,
                pid: 42,
            },
            McpBridgeOp::GetHumanInputState => McpBridgeResponse::HumanInputState {
                paused_by_human: self.pause.is_paused(),
                last_human_input_ms: self.pause.last_human_input_ms(),
                authorized_mode: self.pause.authorized_mode(),
            },
            McpBridgeOp::ListDevices => McpBridgeResponse::Devices {
                devices: vec![McpBridgeDeviceSummary {
                    device_id: "dev-1".to_owned(),
                    name: "Prod-Workstation".to_owned(),
                    os: "Windows".to_owned(),
                    online: true,
                    active_sessions: 1,
                }],
            },
            McpBridgeOp::GetUuEngineStatus => {
                let cfg = UuEngineConfig::balanced();
                let tele = UuEngineTelemetry {
                    enabled: cfg.is_uu_link_active(),
                    link_mode: cfg.effective_link_mode(),
                    active_count: cfg.active_algorithm_count(),
                    ..UuEngineTelemetry::default()
                };
                McpBridgeResponse::UuStatus {
                    config: cfg,
                    telemetry: tele,
                }
            }
            McpBridgeOp::SetUuEngineMode { link_mode, .. } => {
                let mut cfg = UuEngineConfig::balanced();
                cfg.link_mode = link_mode;
                McpBridgeResponse::UuStatus {
                    telemetry: UuEngineTelemetry {
                        enabled: cfg.is_uu_link_active(),
                        link_mode: cfg.effective_link_mode(),
                        active_count: cfg.active_algorithm_count(),
                        ..UuEngineTelemetry::default()
                    },
                    config: cfg,
                }
            }
            McpBridgeOp::CaptureSnapshot { device_id, .. } => McpBridgeResponse::Snapshot {
                device_id,
                width: 1920,
                height: 1080,
                dhash64: 0xABCD_1234_5678_90EF,
                frame_age_ms: 4,
                paused_by_human: self.pause.is_paused(),
                display_label: "display-0".to_owned(),
                png_base64: None,
            },
            McpBridgeOp::InspectUiTree { .. } => McpBridgeResponse::UiTree {
                window_title: "TestWindow".to_owned(),
                screen_width: 1920,
                screen_height: 1080,
                nodes: Vec::new(),
            },
            McpBridgeOp::InputClick { .. } => {
                if self.pause.is_paused() {
                    return McpBridgeResponse::Error {
                        code: "HUMAN_PAUSED".to_owned(),
                        message: "blocked by physical human input".to_owned(),
                    };
                }
                self.clicks.fetch_add(1, Ordering::SeqCst);
                McpBridgeResponse::Ack {
                    message: "clicked".to_owned(),
                }
            }
            McpBridgeOp::TerminalExec { command, .. } => McpBridgeResponse::TerminalOutput {
                exit_code: 0,
                stdout: format!("ran: {command}"),
                stderr: String::new(),
            },
            McpBridgeOp::InputType { .. }
            | McpBridgeOp::InputKey { .. }
            | McpBridgeOp::InputScroll { .. }
            | McpBridgeOp::InputDrag { .. }
            | McpBridgeOp::DisconnectDevice { .. } => McpBridgeResponse::Ack {
                message: "ok".to_owned(),
            },
            McpBridgeOp::ConnectDevice { device_id, .. } => McpBridgeResponse::SessionConnected {
                device_id,
                session_id: "mock-sess-1".to_owned(),
                already_connected: false,
                has_frame: true,
                width: 1920,
                height: 1080,
            },
            McpBridgeOp::SaveScreenshot { device_id, .. } => McpBridgeResponse::ScreenshotSaved {
                device_id,
                path: "mock_screenshot.png".to_owned(),
                width: 1920,
                height: 1080,
                file_size_bytes: 1234,
                dhash64: 0xfeed_face,
            },
            McpBridgeOp::GenerateInspectionReport { format, items, .. } => {
                McpBridgeResponse::InspectionReportGenerated {
                    path: "mock_report.docx".to_owned(),
                    format,
                    item_count: items.len(),
                    file_size_bytes: 4096,
                }
            }
        }
    }
}

fn send_ipc(addr: &str, token: &str, op: McpBridgeOp) -> McpBridgeResponse {
    let mut stream = TcpStream::connect(addr).expect("connect ipc");
    let mut req = serde_json::to_string(&McpBridgeRequest {
        token: token.to_owned(),
        op,
    })
    .expect("encode req");
    req.push('\n');
    stream.write_all(req.as_bytes()).expect("write req");
    stream.flush().expect("flush");
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).expect("read resp");
    serde_json::from_str(line.trim()).expect("decode resp")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_ipc_server_enforces_token_and_human_pause() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let pause = Arc::new(HumanPauseTracker::new());
    let clicks = Arc::new(AtomicU32::new(0));
    let handler = Arc::new(TestMcpHandler {
        pause: Arc::clone(&pause),
        clicks: Arc::clone(&clicks),
    });

    let server = McpBridgeServer::start(tmp.path(), handler)
        .await
        .expect("start mcp ipc server");
    let desc_raw = std::fs::read_to_string(server.descriptor_path()).expect("read descriptor");
    let desc: McpBridgeDescriptor = serde_json::from_str(&desc_raw).expect("parse descriptor");
    assert_eq!(desc.role, McpBridgeRole::Desktop);
    assert_eq!(desc.token.len(), 64);

    // 1) 错误令牌必须被安全拒绝
    let unauth = send_ipc(&desc.addr, "deadbeef", McpBridgeOp::ListDevices);
    assert!(matches!(
        unauth,
        McpBridgeResponse::Error { ref code, .. } if code == "UNAUTHORIZED"
    ));

    // 2) 合法令牌可拉取真实设备并执行点击
    let listed = send_ipc(&desc.addr, &desc.token, McpBridgeOp::ListDevices);
    assert!(matches!(
        listed,
        McpBridgeResponse::Devices { ref devices } if devices.len() == 1 && devices[0].name == "Prod-Workstation"
    ));
    let click_ok = send_ipc(
        &desc.addr,
        &desc.token,
        McpBridgeOp::InputClick {
            device_id: "dev-1".to_owned(),
            x_norm: 32000,
            y_norm: 16000,
            button: 0,
        },
    );
    assert!(matches!(click_ok, McpBridgeResponse::Ack { .. }));
    assert_eq!(clicks.load(Ordering::SeqCst), 1);

    // 3) 物理动鼠即刻触发 HUMAN_PAUSED 熔断
    pause.mark_human_input();
    let blocked = send_ipc(
        &desc.addr,
        &desc.token,
        McpBridgeOp::InputClick {
            device_id: "dev-1".to_owned(),
            x_norm: 32000,
            y_norm: 16000,
            button: 0,
        },
    );
    assert!(matches!(
        blocked,
        McpBridgeResponse::Error { ref code, .. } if code == "HUMAN_PAUSED"
    ));
    assert_eq!(clicks.load(Ordering::SeqCst), 1);

    // 4) 链路模式切换验证
    let mode_resp = send_ipc(
        &desc.addr,
        &desc.token,
        McpBridgeOp::SetUuEngineMode {
            link_mode: LinkAlgorithmMode::Classic,
            preset: None,
        },
    );
    assert!(matches!(
        mode_resp,
        McpBridgeResponse::UuStatus { ref telemetry, .. }
            if telemetry.link_mode == LinkAlgorithmMode::Classic && !telemetry.enabled
    ));

    let desc_path = server.descriptor_path().to_path_buf();
    server.shutdown().await;
    assert!(
        !desc_path.exists(),
        "shutdown should remove descriptor file"
    );
}

#[test]
fn dhash64_and_remote_print_security_guard_work() {
    // 水平渐变图与反相渐变图必须产出显著不同的 64-bit 感知哈希
    let (w, h) = (36u32, 16u32);
    let mut grad_a = vec![0u8; (w * h * 4) as usize];
    let mut grad_b = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            let v = ((x * 255) / (w - 1)) as u8;
            grad_a[idx..idx + 4].copy_from_slice(&[v, v, v, 255]);
            let inv = 255 - v;
            grad_b[idx..idx + 4].copy_from_slice(&[inv, inv, inv, 255]);
        }
    }
    let ha = compute_dhash64_pixels(&grad_a, w, h, true);
    let hb = compute_dhash64_pixels(&grad_b, w, h, true);
    assert_ne!(ha, hb);

    // 远程打印安全文件名校验：拦截保留设备名、非法扩展名、路径穿越
    assert!(sanitize_print_file_name("CON.pdf").is_err());
    assert!(sanitize_print_file_name("LPT1.txt").is_err());
    assert!(sanitize_print_file_name("payload.exe").is_err());
    assert_eq!(
        sanitize_print_file_name("../../dir/report.pdf").expect("strip traversal to basename"),
        "report.pdf"
    );

    let tmp = tempfile::tempdir().expect("tempdir");
    let oversized = vec![0u8; MAX_REMOTE_PRINT_BYTES + 1];
    assert!(stage_remote_print_job(tmp.path(), 1, "big.pdf", &oversized).is_err());

    let staged = stage_remote_print_job(tmp.path(), 7, "screen.png", b"\x89PNG\r\n\x1a\n1234")
        .expect("stage valid print job");
    assert!(staged.file_path.is_file());
    assert_eq!(staged.sanitized_name, "screen.png");
}
