//! 内置原生 AI 控屏助手（Freefall 形态，本机 + 远控通吃）领域契约与 UI 桥接安全回归测试。

use nndesk_domain::{
    AiAgentAction, AiAgentExecMode, AiAgentPhase, AiAgentRunRequest, AiAgentTargetScope,
    AiMouseButton, DEFAULT_AI_AGENT_MAX_STEPS, DoubleEscTracker, SafetyRiskLevel, UiNodeSummary,
    evaluate_action_safety, parse_freefall_action_lines, resolve_action_target,
};
use nndesk_ui::{InMemoryUiBridge, UiAppBridge};

#[test]
fn in_memory_bridge_defaults_to_safe_dry_run_local_scope() {
    let bridge = InMemoryUiBridge::demo();
    let snap = bridge.ai_agent_snapshot();
    assert_eq!(snap.phase, AiAgentPhase::Idle);
    assert_eq!(snap.exec_mode, AiAgentExecMode::DryRun);
    assert_eq!(snap.target_scope, AiAgentTargetScope::LocalDesktop);
    assert!(bridge.ai_agent_active_remote_targets().is_empty());

    let req = AiAgentRunRequest {
        instruction: "帮我打开设置".to_owned(),
        exec_mode: AiAgentExecMode::DryRun,
        target_scope: AiAgentTargetScope::LocalDesktop,
        max_steps: DEFAULT_AI_AGENT_MAX_STEPS,
        record_tutorial: true,
    };
    assert!(bridge.ai_agent_start_task(req).is_err());
    assert!(bridge.ai_agent_confirm_pending("missing", true).is_err());
}

#[test]
fn freefall_dsl_element_resolution_safety_gates_and_double_esc_work_end_to_end() {
    let nodes = vec![
        UiNodeSummary {
            node_id: "btn-del".to_owned(),
            role: "button".to_owned(),
            name: "永久删除".to_owned(),
            class_name: "Button".to_owned(),
            x: 200,
            y: 300,
            width: 100,
            height: 36,
            center_x: 250,
            center_y: 318,
            rect: [200, 300, 100, 36],
            center: [250, 318],
            visible: true,
            enabled: true,
        },
        UiNodeSummary {
            node_id: "btn-settings".to_owned(),
            role: "button".to_owned(),
            name: "设置".to_owned(),
            class_name: "Button".to_owned(),
            x: 20,
            y: 40,
            width: 80,
            height: 30,
            center_x: 60,
            center_y: 55,
            rect: [20, 40, 80, 30],
            center: [60, 55],
            visible: true,
            enabled: true,
        },
    ];

    let parsed = parse_freefall_action_lines(
        "CLICK #E2\nCLICK #E1\nTYPE \"rm -rf /\"\nKEY alt+f4\nDONE \"演示完成\"",
    );
    assert_eq!(parsed.len(), 5);
    assert_eq!(
        parsed[0],
        AiAgentAction::Click {
            x: None,
            y: None,
            element_id: Some("#E2".to_owned()),
            button: AiMouseButton::Left,
            double: false,
        }
    );

    let (sx, sy, slbl) = resolve_action_target(&parsed[0], &nodes).expect("resolve #E2");
    assert_eq!((sx, sy), (60, 55));
    assert_eq!(
        evaluate_action_safety(&parsed[0], slbl.as_deref(), Some("nnDesk")),
        SafetyRiskLevel::Safe
    );

    let (dx, dy, dlbl) = resolve_action_target(&parsed[1], &nodes).expect("resolve #E1");
    assert_eq!((dx, dy), (250, 318));
    assert!(matches!(
        evaluate_action_safety(&parsed[1], dlbl.as_deref(), Some("文件管理器")),
        SafetyRiskLevel::ConfirmRequired { .. }
    ));

    assert!(matches!(
        evaluate_action_safety(&parsed[2], None, Some("PowerShell")),
        SafetyRiskLevel::Blocked { .. }
    ));
    assert!(matches!(
        evaluate_action_safety(&parsed[3], None, Some("记事本")),
        SafetyRiskLevel::ConfirmRequired { .. }
    ));

    let mut esc = DoubleEscTracker::new();
    assert!(!esc.record_esc_press(100));
    assert!(esc.record_esc_press(850));
}
