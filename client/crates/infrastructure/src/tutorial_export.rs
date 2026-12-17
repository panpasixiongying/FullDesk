//! 图文教程四格式原生导出器（Markdown / 长图 PNG / PDF 1.4 / Word `.docx` OpenXML）。
//!
//! 全部四种格式均采用纯 Rust 零新增第三方依赖实现：
//! - Markdown (`.md`)：输出结构化图文 Markdown 并在同级 `assets/` 复制标注截图；
//! - 长图 PNG (`.png`)：基于 `image` 合成高清卡片式纵向信息长图；
//! - PDF (`.pdf`)：纯 Rust 标准 PDF 1.4（含精确 `xref` 偏移表与无损 `/DeviceRGB` 内嵌截图分页）；
//! - Word (`.docx`)：纯 Rust 标准 PKZIP (STORE + IEEE CRC32) OpenXML 文档包，内嵌完整中文步骤与 `word/media/*.png`。
//!
//! @author kongweiguang

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use nndesk_domain::{TutorialDocument, TutorialExportFormat};

/// 将教程文档按指定格式导出到 `export_dir`，返回生成的主文件完整路径。
pub fn export_tutorial(
    doc: &TutorialDocument,
    tutorial_dir: &Path,
    export_dir: &Path,
    format: TutorialExportFormat,
) -> Result<PathBuf, String> {
    fs::create_dir_all(export_dir).map_err(|err| format!("创建教程导出目录失败：{err}"))?;
    let stem = sanitize_file_stem(&doc.title);
    let out_path = export_dir.join(format!("{stem}.{}", format.extension()));
    match format {
        TutorialExportFormat::Markdown => {
            export_markdown(doc, tutorial_dir, export_dir, &out_path)?
        }
        TutorialExportFormat::Png => export_long_png(doc, tutorial_dir, &out_path)?,
        TutorialExportFormat::Pdf => export_pdf(doc, tutorial_dir, &out_path)?,
        TutorialExportFormat::WordDocx => export_word_docx(doc, tutorial_dir, &out_path)?,
    }
    Ok(out_path)
}

/// 净化教程标题为安全的跨平台文件名主干（拦截路径穿越与 Windows 保留字符）。
pub fn sanitize_file_stem(title: &str) -> String {
    let cleaned: String = title
        .trim()
        .chars()
        .map(|ch| {
            if matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || ch.is_control()
            {
                '_'
            } else {
                ch
            }
        })
        .take(64)
        .collect();
    let trimmed = cleaned.trim_matches(|c: char| c == '.' || c == ' ' || c == '_');
    if trimmed.is_empty() {
        "nndesk_tutorial".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn export_markdown(
    doc: &TutorialDocument,
    tutorial_dir: &Path,
    export_dir: &Path,
    out_path: &Path,
) -> Result<(), String> {
    let assets_dir = export_dir.join("assets");
    fs::create_dir_all(&assets_dir).map_err(|err| format!("创建 Markdown 图片目录失败：{err}"))?;

    let mut md = String::new();
    md.push_str(&format!("# {}\n\n", doc.title));
    if !doc.summary.trim().is_empty() {
        md.push_str(&format!("> {}\n\n", doc.summary.trim()));
    }
    md.push_str(&format!(
        "- 共 **{}** 个操作步骤 · 生成工具：FullDesk 图文教程工作室\n\n---\n\n",
        doc.steps.len()
    ));

    for step in &doc.steps {
        md.push_str(&format!("## 步骤 {} · {}\n\n", step.step_no, step.title));
        if !step.description.trim().is_empty() {
            md.push_str(&format!("{}\n\n", step.description.trim()));
        }
        if !step.window_title.trim().is_empty() {
            md.push_str(&format!(
                "`窗口：{}` · `动作：{}`\n\n",
                step.window_title.trim(),
                step.action_kind.label()
            ));
        }
        if let Some(file_name) = &step.screenshot_file {
            let src = tutorial_dir.join(file_name);
            if src.is_file() {
                let dst = assets_dir.join(file_name);
                let _ = fs::copy(&src, &dst);
                md.push_str(&format!(
                    "![步骤 {}](assets/{})\n\n",
                    step.step_no, file_name
                ));
            }
        }
    }

    fs::write(out_path, md.as_bytes()).map_err(|err| format!("写入 Markdown 文件失败：{err}"))
}

#[cfg(feature = "desktop")]
fn export_long_png(
    doc: &TutorialDocument,
    tutorial_dir: &Path,
    out_path: &Path,
) -> Result<(), String> {
    use image::{ImageBuffer, Rgba, RgbaImage, imageops::FilterType};

    use crate::tutorial_chinese_text::{draw_utf8_text_block, measure_utf8_text_height};

    const CANVAS_W: u32 = 1080;
    const PAD: u32 = 32;
    const CARD_W: u32 = CANVAS_W - PAD * 2;
    const CARD_PAD_X: u32 = 22;
    const CARD_GAP: u32 = 22;

    let title_text = if doc.title.trim().is_empty() {
        "FullDesk 操作图文教程"
    } else {
        doc.title.trim()
    };
    let summary_text = if doc.summary.trim().is_empty() {
        format!("共 {} 个操作步骤 · 由 FullDesk 图文教程工作室自动生成", doc.steps.len())
    } else {
        format!("{}（共 {} 步）", doc.summary.trim(), doc.steps.len())
    };
    let header_title_h = measure_utf8_text_height(CARD_W - 48, 28, true, title_text).max(34);
    let header_sum_h = measure_utf8_text_height(CARD_W - 48, 16, false, &summary_text).max(22);
    let header_h = 24 + header_title_h + 8 + header_sum_h + 22;

    struct StepLayout {
        title_line: String,
        desc_text: String,
        meta_line: String,
        title_h: u32,
        desc_h: u32,
        meta_h: u32,
        image: Option<RgbaImage>,
        card_h: u32,
    }

    let mut layouts: Vec<StepLayout> = Vec::with_capacity(doc.steps.len());
    let mut total_h = PAD + header_h + CARD_GAP;
    let max_img_w = CARD_W - CARD_PAD_X * 2;
    let title_w = CARD_W - CARD_PAD_X * 2 - 44;
    let body_w = CARD_W - CARD_PAD_X * 2;

    for step in &doc.steps {
        let title_line = format!("{}  [{}]", step.title.trim(), step.action_kind.label());
        let desc_text = step.description.trim().to_owned();
        let mut meta_parts = Vec::new();
        if !step.window_title.trim().is_empty() {
            meta_parts.push(format!("窗口：{}", step.window_title.trim()));
        }
        if !step.annotations.is_empty() {
            meta_parts.push(format!("已打码/标注 {} 处", step.annotations.len()));
        }
        if step.crop.is_some() {
            meta_parts.push("已局部裁剪".to_owned());
        }
        let meta_line = meta_parts.join("  ·  ");

        let title_h = measure_utf8_text_height(title_w, 20, true, &title_line).max(28);
        let desc_h = if desc_text.is_empty() {
            0
        } else {
            measure_utf8_text_height(body_w, 15, false, &desc_text)
        };
        let meta_h = if meta_line.is_empty() {
            0
        } else {
            measure_utf8_text_height(body_w, 13, false, &meta_line)
        };

        let loaded = step
            .screenshot_file
            .as_deref()
            .and_then(|f| fs::read(tutorial_dir.join(f)).ok())
            .and_then(|bytes| image::load_from_memory(&bytes).ok())
            .map(|img| {
                let (iw, ih) = (img.width().max(1), img.height().max(1));
                if iw > max_img_w {
                    let nh = ((u64::from(ih) * u64::from(max_img_w)) / u64::from(iw)).max(1) as u32;
                    img.resize_exact(max_img_w, nh, FilterType::Triangle)
                        .to_rgba8()
                } else {
                    img.to_rgba8()
                }
            });
        let img_h = loaded.as_ref().map_or(0, |im| im.height() + 14);
        let card_h = 18
            + title_h.max(30)
            + if desc_h > 0 { 8 + desc_h } else { 0 }
            + if meta_h > 0 { 6 + meta_h } else { 0 }
            + if img_h > 0 { 12 + img_h } else { 14 };

        total_h = total_h.saturating_add(card_h + CARD_GAP);
        layouts.push(StepLayout {
            title_line,
            desc_text,
            meta_line,
            title_h,
            desc_h,
            meta_h,
            image: loaded,
            card_h,
        });
    }
    total_h = total_h.saturating_add(PAD).min(24_576);

    let mut canvas: RgbaImage =
        ImageBuffer::from_pixel(CANVAS_W, total_h, Rgba([244, 247, 252, 255]));

    // 顶部品牌渐变蓝卡片（真实微软雅黑中文标题 + 导语）
    fill_rect(
        &mut canvas,
        PAD,
        PAD,
        CARD_W,
        header_h,
        Rgba([10, 132, 255, 255]),
    );
    let _ = draw_utf8_text_block(
        &mut canvas,
        (PAD + 24) as i32,
        (PAD + 22) as i32,
        CARD_W - 48,
        28,
        true,
        Rgba([255, 255, 255, 255]),
        title_text,
    );
    let _ = draw_utf8_text_block(
        &mut canvas,
        (PAD + 24) as i32,
        (PAD + 22 + header_title_h + 8) as i32,
        CARD_W - 48,
        16,
        false,
        Rgba([226, 240, 255, 255]),
        &summary_text,
    );

    let mut y = PAD + header_h + CARD_GAP;
    for (step, item) in doc.steps.iter().zip(layouts) {
        if y.saturating_add(item.card_h) >= total_h {
            break;
        }
        fill_rect(
            &mut canvas,
            PAD,
            y,
            CARD_W,
            item.card_h,
            Rgba([255, 255, 255, 255]),
        );
        stroke_rect(
            &mut canvas,
            PAD,
            y,
            CARD_W,
            item.card_h,
            Rgba([220, 227, 238, 255]),
        );

        // 蓝色步骤圆形徽章与编号
        let badge_cx = (PAD + CARD_PAD_X + 14) as i32;
        let badge_cy = (y + 18 + 14) as i32;
        draw_filled_circle(&mut canvas, badge_cx, badge_cy, 14, Rgba([10, 132, 255, 255]));
        let num_str = step.step_no.to_string();
        let num_x = if num_str.len() == 1 {
            PAD + CARD_PAD_X + 9
        } else {
            PAD + CARD_PAD_X + 4
        };
        draw_ascii_banner(
            &mut canvas,
            num_x,
            y + 25,
            &num_str,
            2,
            Rgba([255, 255, 255, 255]),
        );

        let _ = draw_utf8_text_block(
            &mut canvas,
            (PAD + CARD_PAD_X + 40) as i32,
            (y + 16) as i32,
            title_w,
            20,
            true,
            Rgba([15, 23, 42, 255]),
            &item.title_line,
        );

        let mut cur_y = y + 18 + item.title_h.max(30);
        if item.desc_h > 0 {
            cur_y += 8;
            let _ = draw_utf8_text_block(
                &mut canvas,
                (PAD + CARD_PAD_X) as i32,
                cur_y as i32,
                body_w,
                15,
                false,
                Rgba([51, 65, 85, 255]),
                &item.desc_text,
            );
            cur_y += item.desc_h;
        }
        if item.meta_h > 0 {
            cur_y += 6;
            let _ = draw_utf8_text_block(
                &mut canvas,
                (PAD + CARD_PAD_X) as i32,
                cur_y as i32,
                body_w,
                13,
                false,
                Rgba([100, 116, 139, 255]),
                &item.meta_line,
            );
            cur_y += item.meta_h;
        }

        if let Some(im) = item.image {
            let ix = PAD + (CARD_W.saturating_sub(im.width())) / 2;
            let iy = cur_y + 12;
            image::imageops::overlay(&mut canvas, &im, i64::from(ix), i64::from(iy));
            stroke_rect(
                &mut canvas,
                ix,
                iy,
                im.width(),
                im.height(),
                Rgba([210, 218, 230, 255]),
            );
        }
        y = y.saturating_add(item.card_h + CARD_GAP);
    }

    let mut out_bytes = Vec::new();
    let enc = image::codecs::png::PngEncoder::new(&mut out_bytes);
    image::ImageEncoder::write_image(
        enc,
        canvas.as_raw(),
        canvas.width(),
        canvas.height(),
        image::ExtendedColorType::Rgba8,
    )
    .map_err(|err| format!("编码长图 PNG 失败：{err}"))?;
    fs::write(out_path, out_bytes).map_err(|err| format!("写入长图 PNG 文件失败：{err}"))
}

#[cfg(not(feature = "desktop"))]
fn export_long_png(
    _doc: &TutorialDocument,
    _tutorial_dir: &Path,
    _out_path: &Path,
) -> Result<(), String> {
    Err("当前构建未启用 desktop 图像特性，无法导出 PNG 长图".to_owned())
}

#[cfg(feature = "desktop")]
fn render_pdf_chinese_header_rgb(
    doc_title: &str,
    step_no: u32,
    total_steps: usize,
    step_title: &str,
    step_desc: &str,
    meta_line: &str,
) -> (u32, u32, Vec<u8>) {
    use image::{ImageBuffer, Rgba, RgbaImage};

    use crate::tutorial_chinese_text::{draw_utf8_text_block, measure_utf8_text_height};

    const W: u32 = 960;
    const TOP_BAR_H: u32 = 56;
    let bar_text = format!("{doc_title}  ·  第 {step_no} / {total_steps} 页");
    let step_title_h = measure_utf8_text_height(W - 60, 22, true, step_title).max(28);
    let desc_h = if step_desc.trim().is_empty() {
        0
    } else {
        measure_utf8_text_height(W - 24, 16, false, step_desc)
    };
    let meta_h = if meta_line.trim().is_empty() {
        0
    } else {
        measure_utf8_text_height(W - 24, 14, false, meta_line)
    };
    let total_h = (TOP_BAR_H
        + 16
        + step_title_h.max(30)
        + if desc_h > 0 { 8 + desc_h } else { 0 }
        + if meta_h > 0 { 6 + meta_h } else { 0 }
        + 14)
        .min(480);

    let mut img: RgbaImage = ImageBuffer::from_pixel(W, total_h, Rgba([255, 255, 255, 255]));
    fill_rect(&mut img, 0, 0, W, TOP_BAR_H, Rgba([10, 132, 255, 255]));
    let _ = draw_utf8_text_block(
        &mut img,
        18,
        14,
        W - 36,
        20,
        true,
        Rgba([255, 255, 255, 255]),
        &bar_text,
    );

    // 蓝色步骤圆标 + 中文步骤标题
    let title_y = TOP_BAR_H + 16;
    draw_filled_circle(&mut img, 24, (title_y + 14) as i32, 14, Rgba([10, 132, 255, 255]));
    let num_str = step_no.to_string();
    draw_ascii_banner(
        &mut img,
        if num_str.len() == 1 { 19 } else { 14 },
        title_y + 7,
        &num_str,
        2,
        Rgba([255, 255, 255, 255]),
    );
    let _ = draw_utf8_text_block(
        &mut img,
        48,
        title_y as i32,
        W - 60,
        22,
        true,
        Rgba([15, 23, 42, 255]),
        step_title,
    );

    let mut cur_y = title_y + step_title_h.max(30);
    if desc_h > 0 {
        cur_y += 8;
        let _ = draw_utf8_text_block(
            &mut img,
            12,
            cur_y as i32,
            W - 24,
            16,
            false,
            Rgba([51, 65, 85, 255]),
            step_desc,
        );
        cur_y += desc_h;
    }
    if meta_h > 0 {
        cur_y += 6;
        let _ = draw_utf8_text_block(
            &mut img,
            12,
            cur_y as i32,
            W - 24,
            14,
            false,
            Rgba([100, 116, 139, 255]),
            meta_line,
        );
    }

    let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
    (rgb.width(), rgb.height(), rgb.into_raw())
}

#[cfg(feature = "desktop")]
fn export_pdf(doc: &TutorialDocument, tutorial_dir: &Path, out_path: &Path) -> Result<(), String> {
    // 标准 PDF 1.4 构造器：A4 (595×842 pt)，每页含微软雅黑高清中文标题/说明条 + 无损 /DeviceRGB 截图
    let mut objects: Vec<Vec<u8>> = Vec::new();
    objects.push(Vec::new()); // idx 0 -> obj 1 (Catalog)
    objects.push(Vec::new()); // idx 1 -> obj 2 (Pages)
    objects.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec()); // obj 3

    let mut page_obj_ids: Vec<usize> = Vec::new();
    let doc_title = if doc.title.trim().is_empty() {
        "FullDesk 操作图文教程"
    } else {
        doc.title.trim()
    };

    struct PdfStepPage {
        step_no: u32,
        header_rgb: (u32, u32, Vec<u8>),
        shot_rgb: Option<(u32, u32, Vec<u8>)>,
    }

    let total_pages = doc.steps.len().max(1);
    let step_pages: Vec<PdfStepPage> = if doc.steps.is_empty() {
        vec![PdfStepPage {
            step_no: 1,
            header_rgb: render_pdf_chinese_header_rgb(
                doc_title,
                1,
                1,
                "暂无已录制步骤",
                &doc.summary,
                "",
            ),
            shot_rgb: None,
        }]
    } else {
        doc.steps
            .iter()
            .map(|s| {
                let mut meta_parts = vec![format!("动作：{}", s.action_kind.label())];
                if !s.window_title.trim().is_empty() {
                    meta_parts.push(format!("窗口：{}", s.window_title.trim()));
                }
                if !s.annotations.is_empty() {
                    meta_parts.push(format!("已打码/标注 {} 处", s.annotations.len()));
                }
                if s.crop.is_some() {
                    meta_parts.push("已局部裁剪".to_owned());
                }
                let header_rgb = render_pdf_chinese_header_rgb(
                    doc_title,
                    s.step_no,
                    total_pages,
                    &s.title,
                    &s.description,
                    &meta_parts.join("  ·  "),
                );
                let shot_rgb = s
                    .screenshot_file
                    .as_deref()
                    .and_then(|f| fs::read(tutorial_dir.join(f)).ok())
                    .and_then(|bytes| image::load_from_memory(&bytes).ok())
                    .map(|img| {
                        let fitted = if img.width() > 960 {
                            let h = ((u64::from(img.height()) * 960)
                                / u64::from(img.width().max(1)))
                            .max(1) as u32;
                            img.resize_exact(960, h, image::imageops::FilterType::Triangle)
                        } else {
                            img
                        };
                        let rgb = fitted.to_rgb8();
                        (rgb.width(), rgb.height(), rgb.into_raw())
                    });
                PdfStepPage {
                    step_no: s.step_no,
                    header_rgb,
                    shot_rgb,
                }
            })
            .collect()
    };

    for page in step_pages {
        let (hw, hh, hbytes) = page.header_rgb;
        let mut hdr_stream = format!(
            "<< /Type /XObject /Subtype /Image /Width {hw} /Height {hh} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} >>\nstream\n",
            hbytes.len()
        )
        .into_bytes();
        hdr_stream.extend_from_slice(&hbytes);
        hdr_stream.extend_from_slice(b"\nendstream");
        objects.push(hdr_stream);
        let hdr_obj_id = objects.len();

        let shot_obj = if let Some((iw, ih, rgb_bytes)) = page.shot_rgb {
            let mut stream = format!(
                "<< /Type /XObject /Subtype /Image /Width {iw} /Height {ih} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} >>\nstream\n",
                rgb_bytes.len()
            )
            .into_bytes();
            stream.extend_from_slice(&rgb_bytes);
            stream.extend_from_slice(b"\nendstream");
            objects.push(stream);
            Some((objects.len(), iw, ih))
        } else {
            None
        };

        let mut content = String::new();
        let max_w = 523.0_f64;
        let hdr_draw_w = max_w;
        let hdr_draw_h = (f64::from(hh) * (max_w / f64::from(hw.max(1)))).min(240.0);
        let hdr_y = 806.0 - hdr_draw_h;
        content.push_str(&format!(
            "q {hdr_draw_w:.2} 0 0 {hdr_draw_h:.2} 36.00 {hdr_y:.2} cm /ImHdr Do Q\n"
        ));

        let xobj_res = if let Some((id, iw, ih)) = shot_obj {
            let max_h = (hdr_y - 44.0).max(160.0);
            let scale = (max_w / f64::from(iw.max(1))).min(max_h / f64::from(ih.max(1)));
            let draw_w = f64::from(iw) * scale;
            let draw_h = f64::from(ih) * scale;
            let x = 36.0 + (max_w - draw_w) * 0.5;
            let y = hdr_y - 12.0 - draw_h;
            content.push_str(&format!(
                "q {draw_w:.2} 0 0 {draw_h:.2} {x:.2} {y:.2} cm /Im1 Do Q\n"
            ));
            format!("/XObject << /ImHdr {hdr_obj_id} 0 R /Im1 {id} 0 R >>")
        } else {
            format!("/XObject << /ImHdr {hdr_obj_id} 0 R >>")
        };

        content.push_str(&format!(
            "BT 0.45 0.50 0.58 rg /F1 8 Tf 36 20 Td (FullDesk Tutorial Studio - Step {}) Tj ET\n",
            page.step_no
        ));

        let content_bytes = content.into_bytes();
        let mut content_obj =
            format!("<< /Length {} >>\nstream\n", content_bytes.len()).into_bytes();
        content_obj.extend_from_slice(&content_bytes);
        content_obj.extend_from_slice(b"\nendstream");
        objects.push(content_obj);
        let content_id = objects.len();

        let page_dict = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 3 0 R >> {xobj_res} >> /Contents {content_id} 0 R >>"
        )
        .into_bytes();
        objects.push(page_dict);
        page_obj_ids.push(objects.len());
    }

    let kids: Vec<String> = page_obj_ids.iter().map(|id| format!("{id} 0 R")).collect();
    objects[0] = b"<< /Type /Catalog /Pages 2 0 R >>".to_vec();
    objects[1] = format!(
        "<< /Type /Pages /Count {} /Kids [{}] >>",
        page_obj_ids.len(),
        kids.join(" ")
    )
    .into_bytes();

    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets: Vec<usize> = Vec::with_capacity(objects.len() + 1);
    offsets.push(0);

    for (idx, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        let obj_no = idx + 1;
        let _ = writeln!(&mut pdf, "{obj_no} 0 obj");
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }

    let xref_offset = pdf.len();
    let _ = write!(
        &mut pdf,
        "xref\n0 {}\n0000000000 65535 f \n",
        objects.len() + 1
    );
    for off in offsets.iter().skip(1) {
        let _ = writeln!(&mut pdf, "{off:010} 00000 n ");
    }
    let _ = write!(
        &mut pdf,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
        objects.len() + 1
    );

    fs::write(out_path, pdf).map_err(|err| format!("写入 PDF 文件失败：{err}"))
}

#[cfg(not(feature = "desktop"))]
fn export_pdf(
    _doc: &TutorialDocument,
    _tutorial_dir: &Path,
    _out_path: &Path,
) -> Result<(), String> {
    Err("当前构建未启用 desktop 图像特性，无法导出 PDF".to_owned())
}

/// 纯 Rust 构造标准 OpenXML `.docx`（PKZIP STORE + IEEE 802.3 CRC32，内嵌全部中文说明与 PNG 截图）。
fn export_word_docx(
    doc: &TutorialDocument,
    tutorial_dir: &Path,
    out_path: &Path,
) -> Result<(), String> {
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut rels_xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    let mut body_xml = String::new();

    // 文档主标题与摘要
    body_xml.push_str(&docx_paragraph(
        &doc.title,
        true,
        36,
        Some("111827"),
        200,
        120,
    ));
    if !doc.summary.trim().is_empty() {
        body_xml.push_str(&docx_paragraph(
            &doc.summary,
            false,
            20,
            Some("4B5563"),
            40,
            160,
        ));
    }

    let mut next_rid = 1u32;
    for step in &doc.steps {
        let heading = format!(
            "步骤 {}：{}  [{}]",
            step.step_no,
            step.title,
            step.action_kind.label()
        );
        body_xml.push_str(&docx_paragraph(&heading, true, 26, Some("0A84FF"), 220, 80));
        if !step.description.trim().is_empty() {
            body_xml.push_str(&docx_paragraph(
                &step.description,
                false,
                21,
                Some("1F2937"),
                0,
                100,
            ));
        }

        if let Some(file_name) = &step.screenshot_file {
            let src = tutorial_dir.join(file_name);
            if let Ok(png_bytes) = fs::read(&src) {
                let rid = format!("rId{next_rid}");
                let media_name = format!("step_{:03}.png", step.step_no);
                rels_xml.push_str(&format!(
                    r#"<Relationship Id="{rid}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/{media_name}"/>"#
                ));
                let (cx_emu, cy_emu) = png_display_emus(&png_bytes);
                body_xml.push_str(&docx_image_paragraph(
                    &rid,
                    next_rid,
                    &media_name,
                    cx_emu,
                    cy_emu,
                ));
                entries.push((format!("word/media/{media_name}"), png_bytes));
                next_rid += 1;
            }
        }
    }
    rels_xml.push_str("</Relationships>");

    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#;
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let document_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:body>{body_xml}<w:sectPr/></w:body></w:document>"#
    );

    let mut all_files = vec![
        (
            "[Content_Types].xml".to_owned(),
            content_types.as_bytes().to_vec(),
        ),
        ("_rels/.rels".to_owned(), root_rels.as_bytes().to_vec()),
        ("word/document.xml".to_owned(), document_xml.into_bytes()),
        (
            "word/_rels/document.xml.rels".to_owned(),
            rels_xml.into_bytes(),
        ),
    ];
    all_files.extend(entries);

    let zip_bytes = build_store_zip(&all_files);
    fs::write(out_path, zip_bytes).map_err(|err| format!("写入 Word (.docx) 文件失败：{err}"))
}

fn docx_paragraph(
    text: &str,
    bold: bool,
    half_pts: u32,
    color_hex: Option<&str>,
    space_before: u32,
    space_after: u32,
) -> String {
    let escaped = escape_xml(text);
    let b_tag = if bold { "<w:b/>" } else { "" };
    let c_tag = color_hex
        .map(|hex| format!(r#"<w:color w:val="{hex}"/>"#))
        .unwrap_or_default();
    format!(
        r#"<w:p><w:pPr><w:spacing w:before="{space_before}" w:after="{space_after}"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="Segoe UI" w:eastAsia="Microsoft YaHei" w:hAnsi="Segoe UI"/>{b_tag}{c_tag}<w:sz w:val="{half_pts}"/><w:szCs w:val="{half_pts}"/></w:rPr><w:t xml:space="preserve">{escaped}</w:t></w:r></w:p>"#
    )
}

fn docx_image_paragraph(rid: &str, doc_pr_id: u32, name: &str, cx: u64, cy: u64) -> String {
    format!(
        r#"<w:p><w:r><w:drawing><wp:inline><wp:extent cx="{cx}" cy="{cy}"/><wp:docPr id="{doc_pr_id}" name="{name}"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{doc_pr_id}" name="{name}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{rid}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#
    )
}

/// 从 PNG IHDR 头部读取真实像素宽高并换算为 Word 页面 15cm 宽度的 EMU 尺寸。
fn png_display_emus(png: &[u8]) -> (u64, u64) {
    const TARGET_WIDTH_EMU: u64 = 5_400_000; // ~15 cm
    if png.len() >= 24 && &png[0..8] == b"\x89PNG\r\n\x1a\n" {
        let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]).max(1);
        let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]).max(1);
        let cy = (TARGET_WIDTH_EMU * u64::from(h)) / u64::from(w);
        return (TARGET_WIDTH_EMU, cy.max(600_000));
    }
    (TARGET_WIDTH_EMU, 3_037_500)
}

fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() && !matches!(c, '\n' | '\r' | '\t') => {}
            c => out.push(c),
        }
    }
    out
}

/// 纯 Rust 标准 PKZIP (Method 0 STORE + IEEE 802.3 CRC32) 打包器，零外部依赖生成原生 `.docx`。
fn build_store_zip(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut zip = Vec::new();
    let mut central_dir = Vec::new();

    for (name, data) in files {
        let offset = zip.len() as u32;
        let name_bytes = name.as_bytes();
        let crc = crc32_ieee(data);
        let size = data.len() as u32;

        // Local file header (30 bytes + name + data)
        zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        zip.extend_from_slice(&20u16.to_le_bytes()); // version needed
        zip.extend_from_slice(&0u16.to_le_bytes()); // flags
        zip.extend_from_slice(&0u16.to_le_bytes()); // compression = STORE
        zip.extend_from_slice(&0u16.to_le_bytes()); // mod time
        zip.extend_from_slice(&0u16.to_le_bytes()); // mod date
        zip.extend_from_slice(&crc.to_le_bytes());
        zip.extend_from_slice(&size.to_le_bytes());
        zip.extend_from_slice(&size.to_le_bytes());
        zip.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes()); // extra len
        zip.extend_from_slice(name_bytes);
        zip.extend_from_slice(data);

        // Central directory header
        central_dir.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central_dir.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central_dir.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // flags
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // STORE
        central_dir.extend_from_slice(&0u16.to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes());
        central_dir.extend_from_slice(&crc.to_le_bytes());
        central_dir.extend_from_slice(&size.to_le_bytes());
        central_dir.extend_from_slice(&size.to_le_bytes());
        central_dir.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // extra
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // comment
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // disk
        central_dir.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central_dir.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central_dir.extend_from_slice(&offset.to_le_bytes());
        central_dir.extend_from_slice(name_bytes);
    }

    let cd_offset = zip.len() as u32;
    let cd_size = central_dir.len() as u32;
    let count = files.len() as u16;
    zip.extend_from_slice(&central_dir);

    // End of Central Directory Record (22 bytes)
    zip.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&count.to_le_bytes());
    zip.extend_from_slice(&count.to_le_bytes());
    zip.extend_from_slice(&cd_size.to_le_bytes());
    zip.extend_from_slice(&cd_offset.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip
}

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
        }
    }
    !crc
}

#[cfg(feature = "desktop")]
pub(crate) fn fill_rect(
    img: &mut image::RgbaImage,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    color: image::Rgba<u8>,
) {
    let x1 = x.saturating_add(w).min(img.width());
    let y1 = y.saturating_add(h).min(img.height());
    for py in y..y1 {
        for px in x..x1 {
            img.put_pixel(px, py, color);
        }
    }
}

#[cfg(feature = "desktop")]
fn stroke_rect(img: &mut image::RgbaImage, x: u32, y: u32, w: u32, h: u32, color: image::Rgba<u8>) {
    if w == 0 || h == 0 {
        return;
    }
    fill_rect(img, x, y, w, 1, color);
    fill_rect(img, x, y.saturating_add(h - 1), w, 1, color);
    fill_rect(img, x, y, 1, h, color);
    fill_rect(img, x.saturating_add(w - 1), y, 1, h, color);
}

#[cfg(feature = "desktop")]
pub(crate) fn draw_filled_circle(
    img: &mut image::RgbaImage,
    cx: i32,
    cy: i32,
    radius: i32,
    color: image::Rgba<u8>,
) {
    let r2 = radius * radius;
    let w = img.width() as i32;
    let h = img.height() as i32;
    for dy in -radius..=radius {
        let py = cy + dy;
        if py < 0 || py >= h {
            continue;
        }
        for dx in -radius..=radius {
            let px = cx + dx;
            if px < 0 || px >= w {
                continue;
            }
            if dx * dx + dy * dy <= r2 {
                blend_pixel(img, px as u32, py as u32, color);
            }
        }
    }
}

#[cfg(feature = "desktop")]
pub(crate) fn blend_pixel(img: &mut image::RgbaImage, x: u32, y: u32, src: image::Rgba<u8>) {
    let dst = *img.get_pixel(x, y);
    let a = u32::from(src[3]);
    let inv = 255 - a;
    let r = ((u32::from(src[0]) * a + u32::from(dst[0]) * inv) / 255) as u8;
    let g = ((u32::from(src[1]) * a + u32::from(dst[1]) * inv) / 255) as u8;
    let b = ((u32::from(src[2]) * a + u32::from(dst[2]) * inv) / 255) as u8;
    img.put_pixel(x, y, image::Rgba([r, g, b, 255]));
}

#[cfg(feature = "desktop")]
pub(crate) fn draw_ascii_banner(
    img: &mut image::RgbaImage,
    start_x: u32,
    start_y: u32,
    text: &str,
    scale: u32,
    color: image::Rgba<u8>,
) {
    let mut x = start_x;
    for ch in text.chars() {
        let glyph = bitmap_5x7(ch.to_ascii_uppercase());
        for (row_idx, &bits) in glyph.iter().enumerate() {
            for col_idx in 0..5u32 {
                if (bits & (1 << (4 - col_idx))) != 0 {
                    fill_rect(
                        img,
                        x + col_idx * scale,
                        start_y + (row_idx as u32) * scale,
                        scale,
                        scale,
                        color,
                    );
                }
            }
        }
        x = x.saturating_add(6 * scale);
    }
}

#[cfg(feature = "desktop")]
fn bitmap_5x7(ch: char) -> [u8; 7] {
    match ch {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        ':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        '|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        _ => [0x00; 7],
    }
}
