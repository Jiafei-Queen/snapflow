//! 开发期 UI 快照预览：不依赖屏幕录制权限，把各组件真实状态渲染成 PNG。
//!
//! 运行：cargo run --example ui_preview -- /tmp/snapflow-ui-preview

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use slint::{
    Color, ComponentHandle, LogicalPosition, LogicalSize, ModelRc, Rgba8Pixel, SharedPixelBuffer,
    Timer, VecModel,
};

use snapflow::app::permission::{self, PENDING_NOTE, PermissionAction, PermissionStage};
use snapflow::app::status;
use snapflow::capture::LogicalRect;
use snapflow::overlay::state::{OverlayInput, OverlayState};
use snapflow::platform::geometry::PixelPoint;
use snapflow::translate::scene::{RgbaImage, prepare_scene};
use snapflow::translate::segment::{OcrBlock, RectF, Segment};
use snapflow::translate::{TranslateGeometry, translate_geometry};
use snapflow::ui::{
    ConsoleWindow, ModelItem, Overlay, PermissionDialog, StatusHud, StatusKind, TranslateItem,
    TranslateWindow, UiRect,
};

enum PreviewCase {
    Permission {
        stage: PermissionStage,
        focus: Option<PermissionAction>,
        note: Option<&'static str>,
        file: &'static str,
    },
    Hud {
        kind: StatusKind,
        message: &'static str,
        file: &'static str,
    },
    Overlay {
        drag: Option<((u32, u32), (u32, u32))>,
        cursor: (f32, f32),
        file: &'static str,
    },
    Console {
        setup: fn(&ConsoleWindow),
        file: &'static str,
    },
    Translate {
        setup: fn(&TranslateWindow),
        file: &'static str,
    },
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("snapflow-ui-preview"));
    std::fs::create_dir_all(&out_dir)?;

    let permission = PermissionDialog::new()?;
    let hud = StatusHud::new()?;
    let overlay = Overlay::new()?;
    let console = ConsoleWindow::new()?;
    let translate = TranslateWindow::new()?;

    let (width, height) = (1280u32, 800u32);
    overlay.set_frame(slint::Image::from_rgba8(synthetic_screen(width, height)));

    let cases = Rc::new(vec![
        PreviewCase::Permission {
            stage: PermissionStage::Explain,
            focus: None,
            note: None,
            file: "permission-explain.png",
        },
        PreviewCase::Permission {
            stage: PermissionStage::Pending,
            focus: None,
            note: Some(PENDING_NOTE),
            file: "permission-pending.png",
        },
        PreviewCase::Permission {
            stage: PermissionStage::Pending,
            focus: Some(PermissionAction::Recheck),
            note: Some(
                "已打开系统设置。允许 SnapFlow 后回到这里点击「重新检查」，必要时重新打开应用。权限仍未生效，请确认已允许 SnapFlow。",
            ),
            file: "permission-long-note.png",
        },
        PreviewCase::Hud {
            kind: StatusKind::Success,
            message: "已复制 12 行文字",
            file: "hud-success.png",
        },
        PreviewCase::Hud {
            kind: StatusKind::Empty,
            message: "未识别到文字",
            file: "hud-empty.png",
        },
        PreviewCase::Hud {
            kind: StatusKind::Error,
            message: "识别失败：模型目录错误：找不到 manifest.json，请检查 SNAPFLOW_MODEL_DIR 或配置目录下 models/pp-ocrv6-small/1.0.0 是否存在并包含完整文件",
            file: "hud-error.png",
        },
        PreviewCase::Overlay {
            drag: None,
            cursor: (480.0, 420.0),
            file: "overlay-idle.png",
        },
        PreviewCase::Overlay {
            drag: Some(((360, 200), (920, 620))),
            cursor: (920.0, 620.0),
            file: "overlay-selected.png",
        },
        PreviewCase::Overlay {
            drag: Some(((700, 0), (1279, 260))),
            cursor: (700.0, 0.0),
            file: "overlay-top-flip.png",
        },
        PreviewCase::Console {
            setup: console_overview,
            file: "console-overview.png",
        },
        PreviewCase::Console {
            setup: console_settings,
            file: "console-settings.png",
        },
        PreviewCase::Console {
            setup: console_models,
            file: "console-models.png",
        },
        PreviewCase::Console {
            setup: console_models_lifecycle,
            file: "console-models-lifecycle.png",
        },
        PreviewCase::Console {
            setup: console_models_lifecycle_both_idle,
            file: "console-models-lifecycle-both-idle.png",
        },
        PreviewCase::Console {
            setup: console_diagnostics,
            file: "console-diagnostics.png",
        },
        PreviewCase::Console {
            setup: console_onboarding_permission,
            file: "console-onboarding-permission.png",
        },
        PreviewCase::Console {
            setup: console_diagnostics_toast,
            file: "console-diagnostics-toast.png",
        },
        PreviewCase::Console {
            setup: console_onboarding_toast,
            file: "console-onboarding-toast.png",
        },
        PreviewCase::Translate {
            setup: translate_scene,
            file: "translate-window.png",
        },
        PreviewCase::Translate {
            setup: translate_busy,
            file: "translate-window-busy.png",
        },
    ]);

    // (case_index, phase)：phase 0 展示窗口，phase 1 等待数帧后截图并隐藏。
    let cursor = Rc::new(RefCell::new((0usize, 0u8)));
    let timer = Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(220), {
        let cases = Rc::clone(&cases);
        let cursor = Rc::clone(&cursor);
        let out_dir = out_dir.clone();
        move || {
            let (index, phase) = *cursor.borrow();
            if index >= cases.len() {
                let _ = slint::quit_event_loop();
                return;
            }

            if phase == 0 {
                let _ = permission.hide();
                let _ = hud.hide();
                let _ = overlay.hide();
                let _ = console.hide();
                let _ = translate.hide();
                show_case(
                    &cases[index],
                    width,
                    height,
                    &permission,
                    &hud,
                    &overlay,
                    &console,
                    &translate,
                );
                *cursor.borrow_mut() = (index, 1);
            } else {
                let snapshot = match &cases[index] {
                    PreviewCase::Permission { file, .. } => {
                        let shot = permission.window().take_snapshot();
                        let _ = permission.hide();
                        (*file, shot)
                    }
                    PreviewCase::Hud { file, .. } => {
                        let shot = hud.window().take_snapshot();
                        let _ = hud.hide();
                        (*file, shot)
                    }
                    PreviewCase::Overlay { file, .. } => {
                        let shot = overlay.window().take_snapshot();
                        let _ = overlay.hide();
                        (*file, shot)
                    }
                    PreviewCase::Console { file, .. } => {
                        let shot = console.window().take_snapshot();
                        let _ = console.hide();
                        (*file, shot)
                    }
                    PreviewCase::Translate { file, .. } => {
                        let shot = translate.window().take_snapshot();
                        let _ = translate.hide();
                        (*file, shot)
                    }
                };
                match snapshot.1 {
                    Ok(buffer) => {
                        let w = buffer.width();
                        let h = buffer.height();
                        let rgba: Vec<u8> = buffer
                            .as_slice()
                            .iter()
                            .flat_map(|p| [p.r, p.g, p.b, p.a])
                            .collect();
                        save_png(&out_dir, snapshot.0, &rgba, w, h);
                    }
                    Err(error) => eprintln!("Failed to capture {}: {error}", snapshot.0),
                }
                *cursor.borrow_mut() = (index + 1, 0);
            }
        }
    });

    slint::run_event_loop_until_quit()
        .map_err(|error| format!("event loop exited unexpectedly: {error}"))?;
    drop(timer);
    println!("Preview images written to {}", out_dir.display());
    Ok(())
}

fn save_png(out_dir: &Path, name: &str, rgba: &[u8], width: u32, height: u32) {
    let path = out_dir.join(name);
    match image::save_buffer(&path, rgba, width, height, image::ExtendedColorType::Rgba8) {
        Ok(()) => println!("Saved {} ({}×{})", path.display(), width, height),
        Err(error) => eprintln!("Failed to save {}: {error}", path.display()),
    }
}

#[allow(clippy::too_many_arguments)]
fn show_case(
    case: &PreviewCase,
    width: u32,
    height: u32,
    permission: &PermissionDialog,
    hud: &StatusHud,
    overlay: &Overlay,
    console: &ConsoleWindow,
    translate: &TranslateWindow,
) {
    match case {
        PreviewCase::Permission {
            stage, focus, note, ..
        } => {
            let view = permission::view(*stage, *focus, *note);
            permission.set_title_text(view.title.as_str().into());
            permission.set_body_text(view.body.as_str().into());
            permission.set_note_text(view.note.as_str().into());
            permission.set_has_note(view.has_note);
            permission.set_primary_label(view.primary_label.as_str().into());
            permission.set_secondary_label(view.secondary_label.as_str().into());
            permission.set_has_secondary(view.has_secondary);
            permission.set_cancel_label(view.cancel_label.as_str().into());
            permission.set_focused_action(view.focused_index);
            permission.window().set_size(LogicalSize::new(460.0, 292.0));
            permission
                .window()
                .set_position(LogicalPosition::new(80.0, 80.0));
            let _ = permission.show();
        }
        PreviewCase::Hud { kind, message, .. } => {
            let layout = status::layout(*kind, message);
            hud.set_kind(*kind);
            hud.set_message(layout.text.as_str().into());
            hud.set_hud_width(layout.width);
            hud.set_hud_height(layout.height);
            hud.window()
                .set_size(LogicalSize::new(layout.width, layout.height));
            hud.window().set_position(LogicalPosition::new(80.0, 80.0));
            let _ = hud.show();
        }
        PreviewCase::Overlay { drag, cursor, .. } => {
            let mut state = OverlayState::new(width, height);
            if let Some((from, to)) = drag {
                state.handle(OverlayInput::PointerDown(PixelPoint::new(from.0, from.1)));
                state.handle(OverlayInput::PointerMove(PixelPoint::new(to.0, to.1)));
                state.handle(OverlayInput::PointerUp(PixelPoint::new(to.0, to.1)));
            }
            let visual = snapflow::overlay::project(
                &state,
                (width, height),
                (f64::from(width), f64::from(height)),
            );
            overlay.set_has_selection(visual.has_selection);
            overlay.set_mask_top(to_ui_rect(visual.mask_top));
            overlay.set_mask_bottom(to_ui_rect(visual.mask_bottom));
            overlay.set_mask_left(to_ui_rect(visual.mask_left));
            overlay.set_mask_right(to_ui_rect(visual.mask_right));
            overlay.set_border_inner(to_ui_rect(visual.border_inner));
            overlay.set_border_outer(to_ui_rect(visual.border_outer));
            if let Some(readout) = &visual.readout {
                overlay.set_has_readout(true);
                overlay.set_readout_rect(UiRect {
                    x: readout.x,
                    y: readout.y,
                    width: readout.width,
                    height: 22.0,
                });
                overlay.set_readout_text(readout.text.as_str().into());
            } else {
                overlay.set_has_readout(false);
                overlay.set_readout_rect(UiRect {
                    x: 0.0,
                    y: 0.0,
                    width: 0.0,
                    height: 0.0,
                });
                overlay.set_readout_text("".into());
            }
            overlay.set_hint_text(visual.hint.as_str().into());
            overlay.set_has_cursor(true);
            overlay.set_cursor_x(cursor.0);
            overlay.set_cursor_y(cursor.1);
            overlay
                .window()
                .set_size(LogicalSize::new(width as f32, height as f32));
            overlay
                .window()
                .set_position(LogicalPosition::new(0.0, 0.0));
            let _ = overlay.show();
        }
        PreviewCase::Console { setup, .. } => {
            setup(console);
            console.window().set_size(LogicalSize::new(920.0, 620.0));
            console
                .window()
                .set_position(LogicalPosition::new(20.0, 20.0));
            let _ = console.show();
        }
        PreviewCase::Translate { setup, .. } => {
            setup(translate);
            translate
                .window()
                .set_position(LogicalPosition::new(40.0, 40.0));
            let _ = translate.show();
        }
    }
}

fn rgba_to_image(width: u32, height: u32, data: &[u8]) -> slint::Image {
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    let bytes = buffer.make_mut_bytes();
    let len = bytes.len().min(data.len());
    bytes[..len].copy_from_slice(&data[..len]);
    slint::Image::from_rgba8(buffer)
}

fn preview_items(
    prepared: &snapflow::translate::PreparedTranslation,
    geometry: &TranslateGeometry,
) -> Vec<TranslateItem> {
    let factor = geometry.logical_per_pixel;
    let origin_x = geometry.image_x as f32;
    let convert = |rect: RectF| {
        (
            origin_x + rect.x * factor,
            rect.y * factor,
            rect.width * factor,
            rect.height * factor,
        )
    };
    let color = |rgba: [u8; 4]| Color::from_argb_u8(rgba[3], rgba[0], rgba[1], rgba[2]);
    prepared
        .items
        .iter()
        .map(|item| {
            let (box_x, box_y, box_width, box_height) = convert(item.box_rect);
            let (text_x, text_y, text_width, text_height) = convert(item.text_rect);
            TranslateItem {
                box_x,
                box_y,
                box_width,
                box_height,
                has_box: item.has_box,
                background: color(item.background),
                border: color(item.border),
                text_x,
                text_y,
                text_width,
                text_height,
                text: item.text.clone().into(),
                font_size: item.font_size * factor,
                color: color(item.color),
            }
        })
        .collect()
}

fn translate_apply(translate: &TranslateWindow, setup: impl FnOnce(&mut Vec<Segment>), busy: bool) {
    let scale = 2.0f32;
    let mut image = RgbaImage {
        width: 520,
        height: 220,
        data: vec![0; 520 * 220 * 4],
    };
    for pixel in image.data.chunks_exact_mut(4) {
        pixel.copy_from_slice(&[0xF7, 0xF5, 0xF6, 0xFF]);
    }
    // 模拟一块照片背景（棋盘格），让其中一段走卡片样式。
    for y in 120..200u32 {
        for x in 24..220u32 {
            let index = ((y * image.width + x) * 4) as usize;
            let v = if ((x / 8) + (y / 8)) % 2 == 0 {
                0x44
            } else {
                0xC8
            };
            image.data[index..index + 3].copy_from_slice(&[v, v, v.saturating_add(10)]);
        }
    }
    // 模拟 UI 上的标题条（深色矩形代表原文字区域）。
    for (x0, y0, x1, y1) in [(40u32, 28u32, 330u32, 58u32), (40, 74, 250, 100)] {
        for y in y0..y1 {
            for x in x0..x1 {
                let index = ((y * image.width + x) * 4) as usize;
                image.data[index..index + 3].copy_from_slice(&[0x28, 0x33, 0x58]);
            }
        }
    }
    let blocks = vec![
        OcrBlock {
            rect: RectF::new(40.0, 28.0, 290.0, 30.0),
            text: "Welcome to SnapFlow".into(),
        },
        OcrBlock {
            rect: RectF::new(40.0, 74.0, 210.0, 26.0),
            text: "Settings".into(),
        },
        OcrBlock {
            rect: RectF::new(36.0, 124.0, 170.0, 28.0),
            text: "Take a screenshot".into(),
        },
    ];
    let mut segments = vec![
        Segment {
            blocks: vec![0],
            rect: blocks[0].rect,
            source: blocks[0].text.clone(),
            translation: Some("欢迎使用 SnapFlow".into()),
            card: false,
        },
        Segment {
            blocks: vec![1],
            rect: blocks[1].rect,
            source: blocks[1].text.clone(),
            translation: Some("设置".into()),
            card: false,
        },
        Segment {
            blocks: vec![2],
            rect: blocks[2].rect,
            source: blocks[2].text.clone(),
            translation: Some("截取一张屏幕截图".into()),
            card: false,
        },
    ];
    setup(&mut segments);
    if busy {
        for segment in &mut segments {
            segment.translation = None;
        }
    }
    let prepared = prepare_scene(&image, &blocks, &segments, scale);
    let bounds = LogicalRect::new(0.0, 0.0, 1440.0, 900.0);
    let selection = LogicalRect::new(600.0, 300.0, 260.0, 110.0);
    let geometry = translate_geometry(prepared.width, prepared.height, scale, bounds, selection);
    translate.window().set_size(LogicalSize::new(
        geometry.window_width as f32,
        geometry.window_height as f32,
    ));
    translate.set_window_width(geometry.window_width as f32);
    translate.set_window_height(geometry.window_height as f32);
    translate.set_stage_width(geometry.stage_width as f32);
    translate.set_stage_height(geometry.stage_height as f32);
    translate.set_image_x(geometry.image_x as f32);
    translate.set_image_width(geometry.image_width as f32);
    translate.set_image_height(geometry.image_height as f32);
    translate.set_translated_image(rgba_to_image(
        prepared.width,
        prepared.height,
        &prepared.base,
    ));
    translate.set_original_image(rgba_to_image(
        prepared.width,
        prepared.height,
        &prepared.original,
    ));
    translate.set_items(ModelRc::from(Rc::new(VecModel::from(preview_items(
        &prepared, &geometry,
    )))));
    translate.set_showing_original(false);
    translate.set_toggle_label("显示原文".into());
    translate.set_status_text(if busy { "翻译中…" } else { "" }.into());
    translate.set_busy(busy);
    translate.set_has_translation(!busy);
}

fn translate_scene(translate: &TranslateWindow) {
    translate_apply(translate, |_| {}, false);
}

fn translate_busy(translate: &TranslateWindow) {
    translate_apply(translate, |_| {}, true);
}

fn set_console_base(console: &ConsoleWindow) {
    console.set_permission_granted(true);
    console.set_permission_status("已授权，可正常截取屏幕".into());
    console.set_model_status("已就绪（PP-OCRv6 small 1.0.0）".into());
    console.set_model_path("/Users/you/Code/snapflow/models/pp-ocrv6-small/1.0.0".into());
    console.set_model_ready(true);
    console.set_model_download_label("重新下载模型".into());
    console.set_models_root("/Users/you/.config/snapflow/models".into());
    console.set_models_note(
        "当前模型：pp-ocrv6-small（/Users/you/.config/snapflow/models/pp-ocrv6-small/1.0.0）\n模型目录：/Users/you/.config/snapflow/models"
            .into(),
    );
    console.set_models_overridden(false);
    console.set_model_items(ModelRc::new(VecModel::from(Vec::new())));
    console.set_translate_target("zh".into());
    console.set_translate_models_root("/Users/you/Code/snapflow/models".into());
    console.set_translate_models_note(
        "翻译模型目录：/Users/you/Code/snapflow/models（目标：中文）".into(),
    );
    console.set_translate_models_overridden(false);
    console.set_translate_model_items(ModelRc::new(VecModel::from(Vec::new())));
    console.set_translate_model_dot(slint::Color::from_rgb_u8(61, 122, 94));
    console.set_translate_model_status("已就绪（en-zh、zh-en）".into());
    console.set_translate_model_ready(true);
    console.set_onboarding_primary_enabled(true);
    console.set_hotkey_clipboard_text("Option+Shift+S".into());
    console.set_hotkey_translate_text("Option+Shift+T".into());
    console.set_last_result_text("上次结果：已复制 12 行文字 · 确认到剪贴板约 1.1s".into());
    console.set_ocr_use_gpu(false);
    console.set_ocr_gpu_enabled(true);
    console.set_ocr_gpu_description("通过 CoreML 加速 OCR 推理（默认关闭，实验性功能）".into());
    console.set_inference_threads(7);
    console.set_inference_threads_auto(true);
    console.set_inference_threads_default(7);
    console.set_inference_threads_max(14);
    console.set_diagnostics_text(
        "SnapFlow 0.1.0\n系统：macOS 14.5 aarch64\n配置：~/.config/snapflow/config.toml（已加载）\n屏幕录制权限：已授权\n模型目录：/Users/you/Code/snapflow/models/pp-ocrv6-small/1.0.0\n模型状态：已就绪（PP-OCRv6 small 1.0.0）\nOCR 推理设备：CPU（默认）\nOCR 加载/释放策略：启动时预加载 / 空闲 5 分钟后释放\n翻译目标语言：中文（zh）\n翻译模型目录：/Users/you/.config/snapflow/models\n翻译模型状态：en-zh：已就绪（opus-mt-en-zh 1.0.0）；zh-en：未安装\n翻译加载/释放策略：懒加载 / 用完即释放\n推理线程：自动（7 线程）\n热键：OCR 到剪贴板 Option+Shift+S；OCR 到翻译窗口 Option+Shift+T（监听中）\n登录时启动：关闭"
            .into(),
    );
}

fn console_overview(console: &ConsoleWindow) {
    set_console_base(console);
    console.set_page(0);
    console.set_onboarding_active(false);
    console.set_permission_dot(slint::Color::from_rgb_u8(61, 122, 94));
    console.set_model_dot(slint::Color::from_rgb_u8(61, 122, 94));
    console.set_permission_granted(false);
    console.set_permission_status("未授权：点击「申请权限」或到系统设置允许".into());
    console.set_permission_dot(slint::Color::from_rgb_u8(181, 67, 74));
    console.set_model_status("未安装：找不到 manifest.json".into());
    console.set_model_ready(false);
    console.set_model_download_label("下载模型".into());
    console.set_model_dot(slint::Color::from_rgb_u8(181, 67, 74));
    console.set_translate_model_status("en-zh 未安装 · zh-en 未安装".into());
    console.set_translate_model_ready(false);
    console.set_translate_model_dot(slint::Color::from_rgb_u8(181, 67, 74));
}

fn console_models(console: &ConsoleWindow) {
    set_console_base(console);
    console.set_page(2);
    console.set_models_tab(0);
    console.set_onboarding_active(false);
    let items = vec![
        ModelItem {
            tier: "tiny".into(),
            title: "PP-OCRv6 Tiny".into(),
            status: "已就绪（pp-ocrv6-tiny 1.0.0）".into(),
            path: "/Users/you/.config/snapflow/models/pp-ocrv6-tiny/1.0.0".into(),
            installed: true,
            active: false,
            busy: false,
            confirm_delete: false,
        },
        ModelItem {
            tier: "small".into(),
            title: "PP-OCRv6 Small".into(),
            status: "已就绪（pp-ocrv6-small 1.0.0）".into(),
            path: "/Users/you/.config/snapflow/models/pp-ocrv6-small/1.0.0".into(),
            installed: true,
            active: true,
            busy: false,
            confirm_delete: false,
        },
        ModelItem {
            tier: "medium".into(),
            title: "PP-OCRv6 Medium".into(),
            status: "未安装".into(),
            path: "/Users/you/.config/snapflow/models/pp-ocrv6-medium/1.0.0".into(),
            installed: false,
            active: false,
            busy: false,
            confirm_delete: false,
        },
    ];
    console.set_model_items(ModelRc::new(VecModel::from(items)));
    let translate_items = vec![
        ModelItem {
            tier: "en-zh".into(),
            title: "Opus-MT 英译中（en-zh）".into(),
            status: "已就绪（opus-mt-en-zh 1.0.0）".into(),
            path: "/Users/you/.config/snapflow/models/opus-mt-en-zh/1.0.0".into(),
            installed: true,
            active: false,
            busy: false,
            confirm_delete: false,
        },
        ModelItem {
            tier: "zh-en".into(),
            title: "Opus-MT 中译英（zh-en）".into(),
            status: "未安装".into(),
            path: "/Users/you/.config/snapflow/models/opus-mt-zh-en/1.0.0".into(),
            installed: false,
            active: false,
            busy: false,
            confirm_delete: false,
        },
    ];
    console.set_translate_model_items(ModelRc::new(VecModel::from(translate_items)));
    console.set_translate_models_note(
        "翻译模型目录：/Users/you/.config/snapflow/models（目标：中文）".into(),
    );
}

fn console_models_lifecycle(console: &ConsoleWindow) {
    set_console_base(console);
    console.set_page(2);
    console.set_models_tab(1);
    console.set_onboarding_active(false);
    console.set_ocr_runtime_kind(2);
    console.set_ocr_runtime_label("已加载 · pp-ocrv6-small".into());
    console.set_ocr_can_preload(true);
    console.set_ocr_load_eager(true);
    console.set_ocr_startup_description(
        "开启：常驻启动时在后台预加载当前模型（pp-ocrv6-small）".into(),
    );
    console.set_ocr_retention("idle".into());
    console.set_ocr_idle_timeout_secs(300);

    console.set_translate_runtime_kind(0);
    console.set_translate_runtime_label("未加载".into());
    console.set_translate_can_preload(true);
    console.set_translate_load_eager(false);
    console.set_translate_startup_description("关闭（懒加载）：首次执行翻译时再加载模型".into());
    console.set_translate_retention("immediate".into());
    console.set_translate_idle_timeout_secs(900);
}

fn console_models_lifecycle_both_idle(console: &ConsoleWindow) {
    console_models_lifecycle(console);
    console.set_translate_runtime_kind(1);
    console.set_translate_runtime_label("加载中…".into());
    console.set_translate_load_eager(true);
    console.set_translate_startup_description(
        "开启：常驻启动时预加载主方向 en-zh（目标语言：中文）".into(),
    );
    console.set_translate_retention("idle".into());
    console.set_translate_idle_timeout_secs(1800);
}

fn console_settings(console: &ConsoleWindow) {
    set_console_base(console);
    console.set_page(1);
    console.set_onboarding_active(false);
    console.set_open_console_on_launch(true);
    console.set_launch_at_login(false);
    console.set_hotkey_capturing(0);
    console.set_has_hotkey_message(false);
}

fn console_diagnostics(console: &ConsoleWindow) {
    set_console_base(console);
    console.set_page(3);
    console.set_onboarding_active(false);
}

fn console_onboarding_permission(console: &ConsoleWindow) {
    set_console_base(console);
    console.set_onboarding_active(true);
    console.set_onboarding_step(2);
    console.set_onboarding_title("允许 SnapFlow 截取屏幕".into());
    console.set_onboarding_body(
        "框选文字前需要先截取当前屏幕。只有在你触发截图后，SnapFlow 才会采集光标所在显示器的一帧，并在本机完成文字识别；截图内容不会上传。\n\n当前状态：未授权。点击「申请权限」会打开系统权限提示；如果没有看到提示，可以打开系统设置手动允许。"
            .into(),
    );
    console.set_onboarding_primary_label("申请权限".into());
    console.set_onboarding_secondary_label("打开系统设置".into());
    console.set_onboarding_has_secondary(true);
}

fn console_diagnostics_toast(console: &ConsoleWindow) {
    console_diagnostics(console);
    console.set_toast_text("已复制诊断信息".into());
    console.set_has_toast(true);
}

fn console_onboarding_toast(console: &ConsoleWindow) {
    console_onboarding_permission(console);
    console.set_toast_text("权限仍未生效：请确认已在系统设置中允许 SnapFlow".into());
    console.set_has_toast(true);
}

fn to_ui_rect(rect: snapflow::overlay::VisualRect) -> UiRect {
    UiRect {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    }
}

fn synthetic_screen(width: u32, height: u32) -> SharedPixelBuffer<Rgba8Pixel> {
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    let data = buffer.make_mut_bytes();
    for y in 0..height {
        for x in 0..width {
            let (r, g, b) = if (12..72).contains(&y) && (60..560).contains(&x) {
                // 顶部模拟暖色照片条，检验遮罩是否染偏原色。
                let t = (x - 60) as f32 / 500.0;
                (
                    (235.0 - 60.0 * t) as u8,
                    (120.0 - 60.0 * t) as u8,
                    (70.0 + 90.0 * t) as u8,
                )
            } else if x < width / 2 {
                if (80..680).contains(&y) && (60..560).contains(&x) {
                    if (420..480).contains(&y) && (90..230).contains(&x) {
                        (44, 102, 196)
                    } else if y % 44 < 14 && x % 210 > 24 {
                        (50, 54, 64)
                    } else {
                        (250, 250, 248)
                    }
                } else {
                    (232, 234, 240)
                }
            } else if (40..740).contains(&y) && (700..1180).contains(&x) {
                if y % 28 < 9 {
                    if x % 170 < 70 {
                        (198, 120, 221)
                    } else if x % 170 < 125 {
                        (86, 182, 194)
                    } else {
                        (110, 120, 145)
                    }
                } else {
                    (24, 26, 34)
                }
            } else if x < 670 {
                (38, 40, 52)
            } else {
                (24, 26, 34)
            };
            let idx = ((y * width + x) * 4) as usize;
            data[idx] = r;
            data[idx + 1] = g;
            data[idx + 2] = b;
            data[idx + 3] = 255;
        }
    }
    buffer
}
