//! 图文教程领域引擎集成测试：步骤文案合成、连续输入合并、重排编号与 AI JSON 润色容错解析。
//!
//! @author kongweiguang

use nndesk_domain::{
    TutorialActionKind, TutorialAnnotationKind, TutorialDocument, TutorialExportFormat,
    TutorialStep, TutorialStepAnnotation, TutorialStepCrop, apply_ai_polish_json,
    build_ai_polish_prompt, should_upgrade_prev_click_to_double, smart_polish_tutorial_locally,
    synthesize_step_copy,
};
use uuid::Uuid;

#[allow(clippy::too_many_arguments)]
fn make_step(
    step_no: u32,
    timestamp_ms: u64,
    action_kind: TutorialActionKind,
    window_title: &str,
    ui_element_name: &str,
    title: &str,
    description: &str,
    screenshot_file: Option<&str>,
) -> TutorialStep {
    TutorialStep {
        id: Uuid::new_v4(),
        step_no,
        timestamp_ms,
        action_kind,
        title: title.to_owned(),
        description: description.to_owned(),
        window_title: window_title.to_owned(),
        ui_element_name: ui_element_name.to_owned(),
        ui_element_role: "button".to_owned(),
        click_x: Some(320),
        click_y: Some(180),
        screen_width: 1920,
        screen_height: 1080,
        screenshot_file: screenshot_file.map(str::to_owned),
        annotations: Vec::new(),
        crop: None,
    }
}

#[test]
fn synthesize_step_copy_covers_desktop_and_named_controls() {
    let (title, desc) = synthesize_step_copy(
        TutorialActionKind::DoubleClick,
        "Program Manager",
        "Windows Terminal",
        "button",
        None,
    );
    assert!(title.contains("在桌面打开「Windows Terminal」"));
    assert!(desc.contains("双击"));

    let (title2, desc2) = synthesize_step_copy(
        TutorialActionKind::LeftClick,
        "系统设置",
        "",
        "button",
        None,
    );
    assert!(title2.contains("在「系统设置」中点击高亮标记位置"));
    assert!(desc2.contains("蓝色光圈"));

    let (title3, desc3) = synthesize_step_copy(
        TutorialActionKind::KeyShortcut,
        "编辑器",
        "",
        "",
        Some("CTRL+S"),
    );
    assert!(title3.contains("CTRL+S"));
    assert!(desc3.contains("保存当前更改"));

    let (title4, desc4) = synthesize_step_copy(
        TutorialActionKind::TextInput,
        "登录",
        "用户名",
        "textbox",
        Some("admin"),
    );
    assert!(title4.contains("admin"));
    assert!(desc4.contains("「用户名」"));

    assert_eq!(TutorialExportFormat::ALL.len(), 4);
    assert_eq!(TutorialExportFormat::WordDocx.extension(), "docx");
}

#[test]
fn smart_polish_coalesces_adjacent_text_inputs_and_builds_summary() {
    let mut doc = TutorialDocument::new("新建操作教程 22:30", 1_000);
    doc.steps.push(make_step(
        1,
        1_100,
        TutorialActionKind::DoubleClick,
        "Program Manager",
        "终端",
        "在桌面打开「终端」",
        "双击终端图标。",
        Some("step_001.png"),
    ));
    doc.steps.push(make_step(
        2,
        2_000,
        TutorialActionKind::TextInput,
        "PowerShell",
        "命令行",
        "在「命令行」中输入内容",
        "输入前半段命令。",
        Some("step_002.png"),
    ));
    doc.steps.push(make_step(
        3,
        4_500,
        TutorialActionKind::TextInput,
        "PowerShell",
        "命令行",
        "在「命令行」中输入内容",
        "输入后半段命令。",
        Some("step_003.png"),
    ));
    doc.steps.push(make_step(
        4,
        12_000,
        TutorialActionKind::TextInput,
        "PowerShell",
        "命令行",
        "在「命令行」中输入内容",
        "间隔超过 5 秒的新输入不应合并。",
        Some("step_004.png"),
    ));

    smart_polish_tutorial_locally(&mut doc);

    assert!(doc.ai_polished);
    assert_eq!(doc.steps.len(), 3);
    assert_eq!(doc.steps[0].step_no, 1);
    assert_eq!(doc.steps[1].step_no, 2);
    assert_eq!(doc.steps[2].step_no, 3);
    assert_eq!(
        doc.steps[1].screenshot_file.as_deref(),
        Some("step_003.png")
    );
    assert!(doc.steps[1].description.contains("随后继续输入完成"));
    assert_eq!(doc.title, "PowerShell 操作图文教程");
    assert!(doc.summary.contains("3 个清晰操作步骤"));
}

#[test]
fn move_and_remove_step_keeps_contiguous_numbering() {
    let mut doc = TutorialDocument::new("测试重排", 10);
    let s1 = make_step(
        1,
        10,
        TutorialActionKind::LeftClick,
        "A",
        "1",
        "步1",
        "d1",
        None,
    );
    let s2 = make_step(
        2,
        20,
        TutorialActionKind::LeftClick,
        "A",
        "2",
        "步2",
        "d2",
        None,
    );
    let s3 = make_step(
        3,
        30,
        TutorialActionKind::LeftClick,
        "A",
        "3",
        "步3",
        "d3",
        None,
    );
    let id1 = s1.id;
    let id2 = s2.id;
    let id3 = s3.id;
    doc.steps = vec![s1, s2, s3];

    assert!(!doc.move_step(id1, -1));
    assert!(doc.move_step(id3, -1));
    assert_eq!(doc.steps[1].id, id3);
    assert_eq!(doc.steps[1].step_no, 2);
    assert_eq!(doc.steps[2].id, id2);
    assert_eq!(doc.steps[2].step_no, 3);

    assert!(doc.remove_step(id1));
    assert_eq!(doc.steps.len(), 2);
    assert_eq!(doc.steps[0].id, id3);
    assert_eq!(doc.steps[0].step_no, 1);
    assert_eq!(doc.steps[1].id, id2);
    assert_eq!(doc.steps[1].step_no, 2);
}

#[test]
fn ai_polish_prompt_and_fenced_json_roundtrip_preserve_screenshots() {
    let mut doc = TutorialDocument::new("草稿标题", 100);
    doc.steps.push(make_step(
        1,
        100,
        TutorialActionKind::LeftClick,
        "控制面板",
        "网络",
        "旧标题1",
        "旧说明1",
        Some("step_001.png"),
    ));
    doc.steps.push(make_step(
        2,
        200,
        TutorialActionKind::RightClick,
        "控制面板",
        "适配器",
        "旧标题2",
        "旧说明2",
        Some("step_002.png"),
    ));

    let prompt = build_ai_polish_prompt(&doc);
    assert!(prompt.contains("草稿标题"));
    assert!(prompt.contains("步骤1"));
    assert!(prompt.contains("步骤2"));

    let raw_reply = r#"好的，润色结果如下：
```json
{
  "title": "Windows 网络适配器配置指南",
  "summary": "两步快速打开并配置本机网络适配器。",
  "steps": [
    {"step_no": 1, "title": "打开网络设置", "description": "在控制面板中点击「网络」进入网络管理。"}
  ]
}
```"#;

    apply_ai_polish_json(&mut doc, raw_reply).expect("fenced JSON should parse");
    assert_eq!(doc.title, "Windows 网络适配器配置指南");
    assert_eq!(doc.summary, "两步快速打开并配置本机网络适配器。");
    assert_eq!(doc.steps[0].title, "打开网络设置");
    assert_eq!(
        doc.steps[0].screenshot_file.as_deref(),
        Some("step_001.png")
    );
    // Unmatched step 2 must remain intact without losing screenshot or original copy.
    assert_eq!(doc.steps[1].title, "旧标题2");
    assert_eq!(
        doc.steps[1].screenshot_file.as_deref(),
        Some("step_002.png")
    );
}

#[test]
fn double_click_upgrade_predicate_filters_distance_time_and_kind() {
    let prev = make_step(
        1,
        10_000,
        TutorialActionKind::LeftClick,
        "桌面",
        "终端",
        "单击终端",
        "d",
        Some("step_001.png"),
    );
    assert!(should_upgrade_prev_click_to_double(
        &prev,
        (325, 185),
        10_320
    ));
    assert!(!should_upgrade_prev_click_to_double(
        &prev,
        (400, 185),
        10_320
    ));
    assert!(!should_upgrade_prev_click_to_double(
        &prev,
        (320, 180),
        10_600
    ));

    let prev_right = make_step(
        1,
        10_000,
        TutorialActionKind::RightClick,
        "桌面",
        "终端",
        "右键终端",
        "d",
        None,
    );
    assert!(!should_upgrade_prev_click_to_double(
        &prev_right,
        (320, 180),
        10_200
    ));
}

#[test]
fn annotation_and_crop_bounds_clamp_and_reject_tiny_drags() {
    assert!(TutorialStepAnnotation::new_clamped(TutorialAnnotationKind::Mosaic, 100, 100, 120, 120).is_none());
    let ann = TutorialStepAnnotation::new_clamped(TutorialAnnotationKind::RectBox, 8000, 7000, 2000, 1500)
        .expect("valid reversed drag");
    assert_eq!(ann.ordered_rect(), (2000, 1500, 8000, 7000));

    let arrow = TutorialStepAnnotation::new_clamped(TutorialAnnotationKind::Arrow, 1000, 5000, 4500, 5000)
        .expect("horizontal arrow should be accepted");
    assert_eq!(arrow.kind, TutorialAnnotationKind::Arrow);

    assert!(TutorialStepCrop::new_clamped(100, 100, 300, 300).is_none());
    let crop = TutorialStepCrop::new_clamped(9000, 8000, 1000, 1000).expect("valid crop");
    assert_eq!((crop.x0, crop.y0, crop.x1, crop.y1), (1000, 1000, 9000, 8000));
}
