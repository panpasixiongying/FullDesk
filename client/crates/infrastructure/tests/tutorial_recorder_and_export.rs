//! 图文教程录制服务、点击高亮标注与四格式导出（PNG / PDF / Word `.docx` / Markdown）集成测试。
//!
//! @author kongweiguang

use std::{fs, path::PathBuf};

use nndesk_domain::{
    TutorialActionKind, TutorialAnnotationKind, TutorialExportFormat, TutorialRecordingState,
};
use nndesk_infrastructure::{
    TutorialRecorderService, annotate_screenshot_click_png, encode_pixels_to_thumbnail_png,
    sanitize_file_stem,
};
use uuid::Uuid;

fn make_temp_root() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nndesk_tutorial_test_{}", Uuid::new_v4()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn sample_rgba_png(w: u32, h: u32, r: u8, g: u8, b: u8) -> Vec<u8> {
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let stripe = ((x + y) % 40 < 8) as u8 * 24;
            bgra.push(b.saturating_add(stripe));
            bgra.push(g.saturating_add(stripe));
            bgra.push(r.saturating_add(stripe));
            bgra.push(255);
        }
    }
    encode_pixels_to_thumbnail_png(&bgra, w, h, true, w)
        .expect("encode valid sample png")
        .2
}

#[test]
fn sanitize_file_stem_blocks_traversal_and_illegal_chars() {
    assert_eq!(
        sanitize_file_stem("  Windows: 终端/配置*?  "),
        "Windows_ 终端_配置"
    );
    assert_eq!(sanitize_file_stem("...///"), "nndesk_tutorial");
}

#[test]
fn annotate_screenshot_click_draws_halo_and_badge() {
    let raw = sample_rgba_png(320, 200, 32, 64, 120);
    let annotated = annotate_screenshot_click_png(&raw, Some(960), Some(540), 1920, 1080, 1)
        .expect("annotate png should succeed");
    assert!(annotated.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_ne!(
        annotated, raw,
        "click halo and badge should modify screenshot bytes"
    );
}

#[test]
fn tutorial_recorder_full_lifecycle_and_four_format_exports() {
    let root = make_temp_root();
    let svc = TutorialRecorderService::new(root.clone());

    let snap = svc
        .start_recording(Some("桌面终端操作演示"))
        .expect("start recording");
    assert_eq!(snap.recording_state, TutorialRecordingState::Recording);
    let active_id = snap.active_tutorial.as_ref().expect("active doc").id;

    let shot1 = sample_rgba_png(320, 200, 28, 72, 140);
    let shot2 = sample_rgba_png(320, 200, 50, 96, 80);

    // 验证单击后紧跟双击去重：应就地升级为 1 条 DoubleClick 步骤，而非双录两张图
    let _first_click = svc
        .append_captured_step(
            TutorialActionKind::LeftClick,
            "Program Manager".to_owned(),
            "Windows Terminal".to_owned(),
            "button".to_owned(),
            None,
            Some((180, 160)),
            (1920, 1080),
            Some(&shot1),
        )
        .expect("append initial left click");
    let step1 = svc
        .append_captured_step(
            TutorialActionKind::DoubleClick,
            "Program Manager".to_owned(),
            "Windows Terminal".to_owned(),
            "button".to_owned(),
            None,
            Some((182, 161)),
            (1920, 1080),
            Some(&shot1),
        )
        .expect("upgrade to double click in-place");
    assert_eq!(step1.step_no, 1);
    assert_eq!(step1.action_kind, TutorialActionKind::DoubleClick);
    assert_eq!(step1.screenshot_file.as_deref(), Some("step_001.png"));
    assert_eq!(
        svc.snapshot().active_tutorial.as_ref().unwrap().steps.len(),
        1,
        "double-click should upgrade previous left-click instead of duplicating"
    );

    let paused = svc.toggle_pause().expect("pause");
    assert_eq!(paused.recording_state, TutorialRecordingState::Paused);
    let resumed = svc.toggle_pause().expect("resume");
    assert_eq!(resumed.recording_state, TutorialRecordingState::Recording);

    let step2 = svc
        .append_captured_step(
            TutorialActionKind::LeftClick,
            "Windows Terminal".to_owned(),
            "新建标签页".to_owned(),
            "button".to_owned(),
            None,
            Some((420, 60)),
            (1920, 1080),
            Some(&shot2),
        )
        .expect("append step 2");
    assert_eq!(step2.step_no, 2);

    let finished = svc.stop_and_generate().expect("stop and generate");
    assert_eq!(finished.recording_state, TutorialRecordingState::Idle);
    assert_eq!(finished.saved_tutorials.len(), 1);
    let doc = finished.active_tutorial.as_ref().expect("generated doc");
    assert!(doc.ai_polished);
    assert_eq!(doc.steps.len(), 2);

    // 验证截图加载防路径穿越与正常读取
    assert!(
        svc.load_step_screenshot_bytes(active_id, "../secret")
            .is_none()
    );
    let loaded_shot = svc
        .load_step_screenshot_bytes(active_id, "step_001.png")
        .expect("step_001.png should exist");
    assert!(loaded_shot.starts_with(b"\x89PNG\r\n\x1a\n"));

    // 验证重排持久化 + 截图编号圆标自动重绘 + 重新打开
    let shot2_before_move = svc
        .load_step_screenshot_bytes(active_id, "step_002.png")
        .expect("step_002.png before move");
    let moved = svc.move_step(step2.id, -1).expect("move step 2 up");
    assert_eq!(
        moved.active_tutorial.as_ref().unwrap().steps[0].id,
        step2.id
    );
    let shot2_as_step1 = svc
        .load_step_screenshot_bytes(active_id, "step_001.png")
        .expect("re-annotated step_001.png after move");
    assert_ne!(
        shot2_as_step1, shot2_before_move,
        "moving step 2 to position 1 should re-render screenshot badge from 2 to 1"
    );
    let _ = svc.move_step(step2.id, 1).expect("move step 2 back");
    let reopened = svc.open_tutorial(active_id).expect("reopen saved tutorial");
    assert_eq!(reopened.active_tutorial.as_ref().unwrap().steps.len(), 2);

    // 验证单步文案在线编辑
    let edited = svc
        .update_step_text(
            step1.id,
            "自定义第一步标题".to_owned(),
            "自定义详细操作说明".to_owned(),
        )
        .expect("update step text");
    assert_eq!(
        edited.active_tutorial.as_ref().unwrap().steps[0].title,
        "自定义第一步标题"
    );

    // 验证隐私马赛克打码 / 红框圈注 / 红色箭头 / 撤销 / 局部裁剪 / 重置裁剪全链路
    let before_ann_png = svc
        .load_step_screenshot_bytes(active_id, "step_001.png")
        .expect("step_001.png before annotate");
    let with_mosaic = svc
        .add_step_annotation(step1.id, TutorialAnnotationKind::Mosaic, 1000, 1000, 6000, 5000)
        .expect("add mosaic");
    assert_eq!(
        with_mosaic.active_tutorial.as_ref().unwrap().steps[0]
            .annotations
            .len(),
        1
    );
    let after_mosaic_png = svc
        .load_step_screenshot_bytes(active_id, "step_001.png")
        .expect("step_001.png after mosaic");
    assert_ne!(after_mosaic_png, before_ann_png, "马赛克打码应修改截图字节");

    let with_box = svc
        .add_step_annotation(step1.id, TutorialAnnotationKind::RectBox, 2000, 2000, 7000, 7000)
        .expect("add red box");
    assert_eq!(
        with_box.active_tutorial.as_ref().unwrap().steps[0]
            .annotations
            .len(),
        2
    );
    let with_arrow = svc
        .add_step_annotation(step1.id, TutorialAnnotationKind::Arrow, 1500, 8000, 5500, 4500)
        .expect("add arrow");
    assert_eq!(
        with_arrow.active_tutorial.as_ref().unwrap().steps[0]
            .annotations
            .len(),
        3
    );
    let after_undo = svc.undo_step_annotation(step1.id).expect("undo arrow");
    assert_eq!(
        after_undo.active_tutorial.as_ref().unwrap().steps[0]
            .annotations
            .len(),
        2
    );

    let cropped = svc
        .set_step_crop(step1.id, 1000, 1000, 7000, 7000)
        .expect("set crop");
    assert!(cropped.active_tutorial.as_ref().unwrap().steps[0].crop.is_some());
    let cropped_png = svc
        .load_step_screenshot_bytes(active_id, "step_001.png")
        .expect("cropped png");
    let cropped_w = u32::from_be_bytes([
        cropped_png[16],
        cropped_png[17],
        cropped_png[18],
        cropped_png[19],
    ]);
    assert!(
        cropped_w < 320,
        "局部裁剪后图片宽度应小于原图 320px，实际 {cropped_w}"
    );
    let uncropped = svc.reset_step_crop(step1.id).expect("reset crop");
    assert!(uncropped.active_tutorial.as_ref().unwrap().steps[0].crop.is_none());
    let restored_png = svc
        .load_step_screenshot_bytes(active_id, "step_001.png")
        .expect("restored png");
    let restored_w = u32::from_be_bytes([
        restored_png[16],
        restored_png[17],
        restored_png[18],
        restored_png[19],
    ]);
    assert_eq!(restored_w, 320, "重置裁剪后应恢复原始 320px 宽度");

    // 1. 导出 Markdown (.md + assets/step_001.png)
    let (md_path, _) = svc
        .export_active_tutorial(TutorialExportFormat::Markdown)
        .expect("export markdown");
    assert_eq!(md_path.extension().and_then(|s| s.to_str()), Some("md"));
    let md_text = fs::read_to_string(&md_path).expect("read md");
    assert!(md_text.contains("步骤 1"));
    assert!(md_text.contains("assets/step_001.png"));
    assert!(
        md_path
            .parent()
            .unwrap()
            .join("assets")
            .join("step_001.png")
            .is_file()
    );

    // 2. 导出长图 PNG
    let (png_path, _) = svc
        .export_active_tutorial(TutorialExportFormat::Png)
        .expect("export long png");
    let png_bytes = fs::read(&png_path).expect("read long png");
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(png_bytes.len() > loaded_shot.len());

    // 3. 导出 PDF 1.4
    let (pdf_path, _) = svc
        .export_active_tutorial(TutorialExportFormat::Pdf)
        .expect("export pdf");
    let pdf_bytes = fs::read(&pdf_path).expect("read pdf");
    assert!(pdf_bytes.starts_with(b"%PDF-1.4\n"));
    let pdf_lossy = String::from_utf8_lossy(&pdf_bytes);
    assert!(pdf_lossy.contains("/Subtype /Image"));
    assert!(pdf_lossy.contains("/ColorSpace /DeviceRGB"));
    assert!(pdf_lossy.contains("xref"));
    assert!(pdf_lossy.contains("%%EOF"));

    // 4. 导出 Word (.docx OpenXML PKZIP)
    let (docx_path, snap_after) = svc
        .export_active_tutorial(TutorialExportFormat::WordDocx)
        .expect("export docx");
    assert_eq!(docx_path.extension().and_then(|s| s.to_str()), Some("docx"));
    assert_eq!(
        snap_after.last_export_path.as_deref(),
        Some(docx_path.to_string_lossy().as_ref())
    );
    let docx_bytes = fs::read(&docx_path).expect("read docx");
    assert!(docx_bytes.starts_with(b"PK\x03\x04"));
    let docx_lossy = String::from_utf8_lossy(&docx_bytes);
    assert!(docx_lossy.contains("[Content_Types].xml"));
    assert!(docx_lossy.contains("word/document.xml"));
    assert!(docx_lossy.contains("word/media/step_001.png"));
    assert!(docx_lossy.contains("桌面终端操作演示"));
    assert!(docx_lossy.contains("Microsoft YaHei"));
    assert!(docx_lossy.contains("自定义第一步标题"));

    // 验证安全目录定位拦截目录外路径（防路径穿越/任意文件打开）
    let outside_err = svc
        .reveal_export_path(&std::env::temp_dir().to_string_lossy())
        .expect_err("must reject paths outside tutorial root");
    assert!(outside_err.contains("拒绝访问"));

    // 清理临时目录
    let _ = fs::remove_dir_all(&root);
}
