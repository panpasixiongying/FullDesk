//! AI 控屏助手（Freefall 形态）纯领域模型回归测试：DSL 解析、UIA 锚点定位、高危安全闸门与双击 Esc 急停。

use nndesk_domain::{
    AiAgentAction, AiMouseButton, DoubleEscTracker, SafetyRiskLevel, UiNodeSummary,
    evaluate_action_safety, parse_freefall_action_lines, resolve_action_target,
};

fn sample_nodes() -> Vec<UiNodeSummary> {
    vec![
        UiNodeSummary {
            node_id: "win-1".to_owned(),
            role: "button".to_owned(),
            name: "确认支付".to_owned(),
            class_name: "Button".to_owned(),
            x: 100,
            y: 200,
            width: 120,
            height: 40,
            center_x: 160,
            center_y: 220,
            rect: [100, 200, 120, 40],
            center: [160, 220],
            visible: true,
            enabled: true,
        },
        UiNodeSummary {
            node_id: "win-2".to_owned(),
            role: "textbox".to_owned(),
            name: "搜索框".to_owned(),
            class_name: "Edit".to_owned(),
            x: 300,
            y: 50,
            width: 240,
            height: 32,
            center_x: 420,
            center_y: 66,
            rect: [300, 50, 240, 32],
            center: [420, 66],
            visible: true,
            enabled: true,
        },
    ]
}

#[test]
fn parse_freefall_dsl_supports_elements_coords_text_keys_and_fences() {
    let raw = "```text\n1. CLICK #E2\n2. TYPE \"nnDesk Pro\"\n3. KEY enter\n4. SCROLL 640,400 -3\n5. DONE \"已完成搜索\"\n```";
    let actions = parse_freefall_action_lines(raw);
    assert_eq!(actions.len(), 5);
    assert_eq!(
        actions[0],
        AiAgentAction::Click {
            x: None,
            y: None,
            element_id: Some("#E2".to_owned()),
            button: AiMouseButton::Left,
            double: false,
        }
    );
    assert_eq!(
        actions[1],
        AiAgentAction::TypeText {
            text: "nnDesk Pro".to_owned()
        }
    );
    assert_eq!(
        actions[2],
        AiAgentAction::PressKey {
            chord: "enter".to_owned()
        }
    );
    assert_eq!(
        actions[3],
        AiAgentAction::Scroll {
            x: Some(640),
            y: Some(400),
            delta_y: -3,
        }
    );
    assert_eq!(
        actions[4],
        AiAgentAction::Done {
            summary: "已完成搜索".to_owned()
        }
    );
}

#[test]
fn resolve_element_id_and_hardcoded_safety_gates_block_or_confirm_risky_actions() {
    let nodes = sample_nodes();
    let click_pay = AiAgentAction::Click {
        x: None,
        y: None,
        element_id: Some("#E1".to_owned()),
        button: AiMouseButton::Left,
        double: false,
    };
    let (x, y, label) = resolve_action_target(&click_pay, &nodes).expect("resolve #E1");
    assert_eq!((x, y), (160, 220));
    assert!(matches!(
        evaluate_action_safety(&click_pay, label.as_deref(), Some("收银台")),
        SafetyRiskLevel::ConfirmRequired { .. }
    ));

    let rm_cmd = AiAgentAction::TypeText {
        text: "rm -rf /".to_owned(),
    };
    assert!(matches!(
        evaluate_action_safety(&rm_cmd, None, Some("PowerShell")),
        SafetyRiskLevel::Blocked { .. }
    ));

    let safe_click = AiAgentAction::Click {
        x: Some(420),
        y: Some(66),
        element_id: None,
        button: AiMouseButton::Left,
        double: false,
    };
    let (_, _, hit) = resolve_action_target(&safe_click, &nodes).expect("resolve coords");
    assert_eq!(
        evaluate_action_safety(&safe_click, hit.as_deref(), Some("浏览器")),
        SafetyRiskLevel::Safe
    );
}

#[test]
fn double_esc_tracker_triggers_within_window_and_resets() {
    let mut tracker = DoubleEscTracker::new();
    assert!(!tracker.record_esc_press(1000));
    assert!(!tracker.record_esc_press(2500));
    assert!(tracker.record_esc_press(3200));
    assert!(!tracker.record_esc_press(3500));
}
