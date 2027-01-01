//! 译画面板窗口的生命周期、几何排版与复制/原文切换交互。

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use slint::{Color, ComponentHandle, Image, ModelRc, VecModel};

use crate::capture::{DisplayInfo, LogicalRect, PixelRect};
use crate::platform::contract::{HudKind, PresentationKind, WindowGeometry, WindowRole};
use crate::translate::{
    CropRgba, OcrBlock, PreparedTranslation, TranslateJob, TranslateReady, translate_geometry,
};
use crate::ui::TranslateItem;

use super::events::AppEvent;
use super::session::rgba_to_image;
use super::{App, ERROR_HUD_HOLD};

pub(super) struct TranslateWait {
    pub(super) generation: u64,
    pub(super) cancel: Arc<AtomicBool>,
}

pub(super) struct TranslateSession {
    pub(super) generation: u64,
    pub(super) source_text: String,
    pub(super) translation_text: String,
    pub(super) geometry: crate::translate::scene::TranslateGeometry,
    pub(super) showing_original: bool,
    /// 是否已有可切换/查看的翻译结果。
    pub(super) ready: bool,
}


impl App {
    pub(super) fn show_translation_pending(
        &mut self,
        generation: u64,
        display: &DisplayInfo,
        rect: PixelRect,
        source_text: &str,
        details: crate::pipeline::OcrDetails,
    ) {
        let blocks: Vec<OcrBlock> = details
            .blocks
            .iter()
            .map(OcrBlock::from_text_block)
            .collect();
        let crop = CropRgba {
            width: details.width,
            height: details.height,
            data: details.rgba,
        };
        let scale = display.scale.max(0.5);
        let selection = selection_logical_rect(display, rect);
        let geometry = translate_geometry(
            crop.width,
            crop.height,
            scale,
            display.logical_bounds,
            selection,
        );
        self.exit_code = 0;

        let image = rgba_to_image(crop.width, crop.height, &crop.data);
        let window = &self.translate_window;
        window.set_translated_image(image.clone());
        window.set_original_image(image);
        window.set_items(ModelRc::from(Rc::new(VecModel::<TranslateItem>::from(
            Vec::new(),
        ))));
        window.set_showing_original(false);
        window.set_toggle_label("显示原文".into());
        window.set_status_text("翻译中…".into());
        window.set_busy(true);
        window.set_has_translation(false);
        self.apply_translate_geometry(&geometry, scale);

        self.translate_session = Some(TranslateSession {
            generation,
            source_text: source_text.to_string(),
            translation_text: String::new(),
            geometry,
            showing_original: false,
            ready: false,
        });

        let cancel = Arc::new(AtomicBool::new(false));
        let job = TranslateJob {
            generation,
            blocks,
            crop,
            display_scale: scale,
            target: self.translate_target,
            cancel: cancel.clone(),
        };
        self.awaiting_translate = Some(TranslateWait { generation, cancel });
        if let Err(error) = self.translate_worker.submit(job) {
            self.awaiting_translate = None;
            let message = format!("无法提交翻译任务：{error}");
            self.last_error = Some(message.clone());
            self.set_translate_status(&message);
        }

        if let Err(error) = self.present_translate_window() {
            eprintln!("Failed to show translation window: {error}");
            self.show_status(
                HudKind::Error,
                &format!("无法显示翻译窗口：{error}"),
                1,
                ERROR_HUD_HOLD,
                Some((display.logical_bounds, display.scale)),
            );
        }
    }

    pub(super) fn apply_translate_geometry(
        &mut self,
        geometry: &crate::translate::scene::TranslateGeometry,
        scale: f32,
    ) {
        self.window_host.set_geometry(
            self.translate_window.window(),
            WindowGeometry::new(
                LogicalRect::new(
                    geometry.window_x,
                    geometry.window_y,
                    geometry.window_width,
                    geometry.window_height,
                ),
                scale,
            ),
        );
        let window = &self.translate_window;
        window.set_window_width(geometry.window_width as f32);
        window.set_window_height(geometry.window_height as f32);
        window.set_stage_width(geometry.stage_width as f32);
        window.set_stage_height(geometry.stage_height as f32);
        window.set_image_x(geometry.image_x as f32);
        window.set_image_width(geometry.image_width as f32);
        window.set_image_height(geometry.image_height as f32);
    }

    pub(super) fn present_translate_window(&mut self) -> Result<(), String> {
        if self.translate_visible {
            if let Err(error) = self.window_host.focus(self.translate_window.window()) {
                eprintln!("Failed to focus translation window: {error}");
            }
            self.translate_window.invoke_grab_focus();
            return Ok(());
        }
        let sink = self.sink.clone();
        self.window_host
            .queue_presentation(
                self.translate_window.window(),
                PresentationKind::Dialog,
                None,
                Box::new(move || {
                    sink.emit(AppEvent::WindowPresented(WindowRole::Translate));
                }),
            )
            .map_err(|error| error.to_string())?;
        if let Err(error) = self.translate_window.show() {
            self.window_host.cancel_queued_presentation();
            return Err(error.to_string());
        }
        self.translate_visible = true;
        Ok(())
    }

    pub(super) fn handle_translate_ready(&mut self, ready: TranslateReady) {
        if self.awaiting_translate.as_ref().map(|wait| wait.generation) != Some(ready.generation) {
            return;
        }
        self.awaiting_translate = None;
        let Some(session) = self.translate_session.as_ref() else {
            return;
        };
        if session.generation != ready.generation {
            return;
        }
        let geometry = session.geometry;
        match ready.outcome {
            Ok(Some(prepared)) => {
                let items = build_translate_items(&prepared, &geometry);
                let base_image = rgba_to_image(prepared.width, prepared.height, &prepared.base);
                let original_image =
                    rgba_to_image(prepared.width, prepared.height, &prepared.original);
                let source_text = prepared.source_text.clone();
                let translation_text = prepared.translation_text.clone();
                let has_translation = !translation_text.is_empty();
                let item_count = prepared.items.len();
                if let Some(session) = self.translate_session.as_mut() {
                    session.source_text = source_text;
                    session.translation_text = translation_text;
                    session.showing_original = false;
                    session.ready = has_translation;
                }
                let status = if has_translation {
                    String::new()
                } else {
                    "没有可显示的译文".to_string()
                };
                let window = &self.translate_window;
                window.set_translated_image(base_image);
                window.set_original_image(original_image);
                window.set_items(ModelRc::from(Rc::new(VecModel::from(items))));
                window.set_showing_original(false);
                window.set_toggle_label("显示原文".into());
                window.set_status_text(status.into());
                window.set_busy(false);
                window.set_has_translation(has_translation);
                self.last_result = Some(format!(
                    "上次结果：已翻译 {item_count} 处文本并打开翻译窗口"
                ));
                self.log_diag("translated");
            }
            Ok(None) => {
                if let Some(session) = self.translate_session.as_mut() {
                    session.ready = false;
                }
                self.set_translate_status("没有可翻译的文本");
            }
            Err(crate::translate::TranslateError::Cancelled) => {}
            Err(error) => {
                let message = format!("翻译失败：{error}");
                if let Some(session) = self.translate_session.as_mut() {
                    session.ready = false;
                }
                self.last_error = Some(message.clone());
                self.last_result = Some(format!("上次结果：{message}"));
                self.set_translate_status(&message);
                self.log_diag("translate failed");
            }
        }
        self.sync_console();
    }

    pub(super) fn set_translate_status(&mut self, status: &str) {
        self.translate_window.set_busy(false);
        self.translate_window.set_status_text(status.into());
    }

    pub(super) fn toggle_translate_original(&mut self) {
        let Some(session) = self.translate_session.as_mut() else {
            return;
        };
        if !session.ready {
            return;
        }
        session.showing_original = !session.showing_original;
        let showing = session.showing_original;
        self.translate_window.set_showing_original(showing);
        self.translate_window.set_toggle_label(if showing {
            "显示译文".into()
        } else {
            "显示原文".into()
        });
    }

    pub(super) fn hide_translate_without_restore(&mut self) {
        if let Some(wait) = self.awaiting_translate.take() {
            wait.cancel.store(true, Ordering::Relaxed);
        }
        if self.translate_visible {
            let _ = self.translate_window.hide();
            self.translate_visible = false;
        }
        let window = &self.translate_window;
        window.set_translated_image(Image::default());
        window.set_original_image(Image::default());
        window.set_items(ModelRc::from(Rc::new(VecModel::<TranslateItem>::from(
            Vec::new(),
        ))));
        window.set_showing_original(false);
        window.set_toggle_label("显示原文".into());
        window.set_status_text("".into());
        window.set_busy(false);
        window.set_has_translation(false);
        self.translate_session = None;
    }

    pub(super) fn close_translate_window(&mut self) {
        self.hidden_windows.clear_translate();
        self.hide_translate_without_restore();
        self.window_host.restore_previous_app();
        self.exit_code = 0;
        self.quit_if_oneshot();
    }

    pub(super) fn copy_translate_translation(&mut self) {
        let Some(text) = self
            .translate_session
            .as_ref()
            .map(|session| session.translation_text.clone())
        else {
            return;
        };
        if text.is_empty() {
            return;
        }
        match self.clipboard.set_text(text) {
            Ok(()) => self.set_translate_status("已复制译文"),
            Err(error) => {
                let message = format!("复制失败：{error}");
                self.last_error = Some(message.clone());
                self.set_translate_status(&message);
            }
        }
    }

    pub(super) fn copy_translate_source(&mut self) {
        let Some(text) = self
            .translate_session
            .as_ref()
            .map(|session| session.source_text.clone())
        else {
            return;
        };
        if text.is_empty() {
            return;
        }
        match self.clipboard.set_text(text) {
            Ok(()) => self.set_translate_status("已复制原文"),
            Err(error) => {
                let message = format!("复制失败：{error}");
                self.last_error = Some(message.clone());
                self.set_translate_status(&message);
            }
        }
    }

}

fn selection_logical_rect(display: &DisplayInfo, rect: PixelRect) -> LogicalRect {
    let scale = f64::from(display.scale.max(0.5));
    LogicalRect::new(
        display.logical_bounds.x + f64::from(rect.x) / scale,
        display.logical_bounds.y + f64::from(rect.y) / scale,
        f64::from(rect.width) / scale,
        f64::from(rect.height) / scale,
    )
}

fn build_translate_items(
    prepared: &PreparedTranslation,
    geometry: &crate::translate::scene::TranslateGeometry,
) -> Vec<TranslateItem> {
    let factor = geometry.logical_per_pixel;
    let origin_x = geometry.image_x as f32;
    let convert = |rect: crate::translate::RectF| {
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


#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::DisplayId;

    #[test]
    fn selection_logical_rect_maps_physical_pixels_with_display_origin() {
        let display = DisplayInfo {
            id: DisplayId(1),
            name: Some("main".into()),
            logical_bounds: LogicalRect::new(-1000.0, 200.0, 1000.0, 500.0),
            pixel_size: Some((2000, 1000)),
            scale: 2.0,
            primary: true,
        };
        let rect = selection_logical_rect(&display, PixelRect::new(200, 100, 400, 300));
        assert_eq!(rect, LogicalRect::new(-900.0, 250.0, 200.0, 150.0));
    }
}
