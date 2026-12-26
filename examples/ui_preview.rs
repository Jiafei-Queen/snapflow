//! 开发期 UI 快照预览：不依赖屏幕录制权限，把各组件真实状态渲染成 PNG。
//!
//! 运行：cargo run --example ui_preview -- /tmp/snapflow-ui-preview

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, LogicalPosition, LogicalSize, Rgba8Pixel, SharedPixelBuffer, Timer};

use snapflow::app::permission::{self, PENDING_NOTE, PermissionAction, PermissionStage};
use snapflow::app::status;
use snapflow::overlay::state::{OverlayInput, OverlayState};
use snapflow::platform::geometry::PixelPoint;
use snapflow::ui::{Overlay, PermissionDialog, StatusHud, StatusKind, UiRect};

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
            note: Some("已打开系统设置。允许 SnapFlow 后回到这里点击「重新检查」，必要时重新打开应用。权限仍未生效，请确认已允许 SnapFlow。"),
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
            message: "识别失败：模型目录错误：找不到 manifest.json，请检查 SNAPFLOW_MODEL_DIR 或 models/pp-ocrv6-small/1.0.0 是否存在并包含完整文件",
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
                show_case(
                    &cases[index],
                    width,
                    height,
                    &permission,
                    &hud,
                    &overlay,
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
                    Err(error) => eprintln!("截图 {} 失败: {error}", snapshot.0),
                }
                *cursor.borrow_mut() = (index + 1, 0);
            }
        }
    });

    slint::run_event_loop_until_quit().map_err(|error| format!("事件循环异常退出: {error}"))?;
    drop(timer);
    println!("预览图已输出到 {}", out_dir.display());
    Ok(())
}

fn save_png(out_dir: &Path, name: &str, rgba: &[u8], width: u32, height: u32) {
    let path = out_dir.join(name);
    match image::save_buffer(&path, rgba, width, height, image::ExtendedColorType::Rgba8) {
        Ok(()) => println!("已保存 {} ({}×{})", path.display(), width, height),
        Err(error) => eprintln!("保存 {} 失败: {error}", path.display()),
    }
}

fn show_case(
    case: &PreviewCase,
    width: u32,
    height: u32,
    permission: &PermissionDialog,
    hud: &StatusHud,
    overlay: &Overlay,
) {
    match case {
        PreviewCase::Permission {
            stage,
            focus,
            note,
            ..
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
            permission
                .window()
                .set_size(LogicalSize::new(460.0, 292.0));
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
            hud.window().set_size(LogicalSize::new(layout.width, layout.height));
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
            let visual = snapflow::overlay::project(&state, (width, height), (f64::from(width), f64::from(height)));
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
    }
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
                ((235.0 - 60.0 * t) as u8, (120.0 - 60.0 * t) as u8, (70.0 + 90.0 * t) as u8)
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
