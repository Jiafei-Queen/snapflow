//! 控制台「模型 → 加载与释放」页签的状态投影与配置交互。

use std::num::NonZeroU64;

use crate::model::{ModelLifecycleConfig, ModelRuntimeState, RetentionPolicy, StartupLoadPolicy};
use crate::translate::{Language, TranslatePair};

use super::App;

const MIN_IDLE_TIMEOUT_SECS: u64 = 1;
const MAX_IDLE_TIMEOUT_SECS: u64 = 86_400;

pub(super) fn retention_code(policy: RetentionPolicy) -> &'static str {
    match policy {
        RetentionPolicy::Always => "always",
        RetentionPolicy::Idle => "idle",
        RetentionPolicy::Immediate => "immediate",
    }
}

pub(super) fn parse_retention(code: &str) -> Option<RetentionPolicy> {
    match code {
        "always" => Some(RetentionPolicy::Always),
        "idle" => Some(RetentionPolicy::Idle),
        "immediate" => Some(RetentionPolicy::Immediate),
        _ => None,
    }
}

pub(super) fn clamp_idle_secs(secs: i32) -> NonZeroU64 {
    let clamped = u64::try_from(secs)
        .unwrap_or(MIN_IDLE_TIMEOUT_SECS)
        .clamp(MIN_IDLE_TIMEOUT_SECS, MAX_IDLE_TIMEOUT_SECS);
    NonZeroU64::new(clamped).expect("clamped idle timeout is non-zero")
}

pub(super) fn format_idle_duration(secs: u64) -> String {
    if secs < 60 {
        return format!("{secs} 秒");
    }
    if secs < 3600 {
        let mins = secs / 60;
        let rem = secs % 60;
        return if rem == 0 {
            format!("{mins} 分钟")
        } else {
            format!("{mins} 分 {rem} 秒")
        };
    }
    let hours = secs / 3600;
    let rem_mins = (secs % 3600) / 60;
    let rem_secs = secs % 60;
    if rem_mins == 0 && rem_secs == 0 {
        format!("{hours} 小时")
    } else if rem_secs == 0 {
        format!("{hours} 小时 {rem_mins} 分钟")
    } else {
        format!("{hours} 小时 {rem_mins} 分 {rem_secs} 秒")
    }
}

pub(super) fn lifecycle_summary(cfg: ModelLifecycleConfig) -> String {
    let load = match cfg.load {
        StartupLoadPolicy::Lazy => "懒加载",
        StartupLoadPolicy::Eager => "启动时预加载",
    };
    let retention = match cfg.retention {
        RetentionPolicy::Always => "一直常驻".to_string(),
        RetentionPolicy::Idle => {
            format!(
                "空闲 {}后释放",
                format_idle_duration(cfg.idle_timeout_secs.get())
            )
        }
        RetentionPolicy::Immediate => "用完即释放".to_string(),
    };
    format!("{load} / {retention}")
}

pub(super) fn runtime_badge(state: &ModelRuntimeState) -> (i32, String) {
    match state {
        ModelRuntimeState::Unloaded => (0, "未加载".into()),
        ModelRuntimeState::Loading => (1, "加载中…".into()),
        ModelRuntimeState::Loaded { label } => (2, format!("已加载 · {label}")),
        ModelRuntimeState::Failed { message } => {
            let brief: String = message.chars().take(60).collect();
            (3, format!("加载失败：{brief}"))
        }
    }
}

fn startup_description_ocr(eager: bool, active_model: &str, overridden: bool) -> String {
    if !eager {
        return "关闭（懒加载）：首次执行 OCR 时再加载模型".into();
    }
    if overridden {
        "开启：常驻启动时在后台预加载 SNAPFLOW_MODEL_DIR 指定模型".into()
    } else {
        format!("开启：常驻启动时在后台预加载当前模型（{active_model}）")
    }
}

fn startup_description_translate(
    eager: bool,
    primary_pair: TranslatePair,
    target: Language,
) -> String {
    if !eager {
        return "关闭（懒加载）：首次执行翻译时再加载模型".into();
    }
    let target_label = match target {
        Language::Zh => "中文",
        Language::En => "English",
    };
    format!(
        "开启：常驻启动时预加载主方向 {}（目标语言：{target_label}）",
        primary_pair.code()
    )
}

impl App {
    pub(super) fn select_models_tab(&mut self, index: i32) {
        let next = if index == 1 { 1 } else { 0 };
        if self.models_tab == next {
            return;
        }
        self.models_tab = next;
        self.pending_model_delete = None;
        self.pending_translate_model_delete = None;
        self.sync_console();
        self.console_window.invoke_grab_focus();
    }

    pub(super) fn handle_ocr_runtime_state(&mut self, state: ModelRuntimeState) {
        if let ModelRuntimeState::Failed { message } = &state {
            self.last_error = Some(format!("OCR 模型加载失败：{message}"));
        }
        self.ocr_runtime_state = state;
        self.sync_console();
    }

    pub(super) fn handle_translate_runtime_state(&mut self, state: ModelRuntimeState) {
        if let ModelRuntimeState::Failed { message } = &state {
            self.last_error = Some(format!("翻译模型加载失败：{message}"));
        }
        self.translate_runtime_state = state;
        self.sync_console();
    }

    pub(super) fn sync_model_lifecycle_console(&self) {
        let console = &self.console_window;
        console.set_models_tab(self.models_tab);

        let ocr_cfg = self.config.models.ocr;
        let (ocr_kind, ocr_label) = runtime_badge(&self.ocr_runtime_state);
        console.set_ocr_runtime_kind(ocr_kind);
        console.set_ocr_runtime_label(ocr_label.into());
        console.set_ocr_can_preload(self.model_status.is_ready());
        console.set_ocr_load_eager(ocr_cfg.load == StartupLoadPolicy::Eager);
        console.set_ocr_startup_description(
            startup_description_ocr(
                ocr_cfg.load == StartupLoadPolicy::Eager,
                &self.config.models.active,
                self.model_overridden,
            )
            .into(),
        );
        console.set_ocr_retention(retention_code(ocr_cfg.retention).into());
        console.set_ocr_idle_timeout_secs(
            i32::try_from(ocr_cfg.idle_timeout_secs.get()).unwrap_or(i32::MAX),
        );

        let tr_cfg = self.config.models.translate;
        let primary_pair = self.primary_translate_pair();
        let primary_ready = self
            .translate_model_statuses
            .get(&primary_pair)
            .is_some_and(|status| status.is_ready());
        let (tr_kind, tr_label) = runtime_badge(&self.translate_runtime_state);
        console.set_translate_runtime_kind(tr_kind);
        console.set_translate_runtime_label(tr_label.into());
        console.set_translate_can_preload(primary_ready);
        console.set_translate_load_eager(tr_cfg.load == StartupLoadPolicy::Eager);
        console.set_translate_startup_description(
            startup_description_translate(
                tr_cfg.load == StartupLoadPolicy::Eager,
                primary_pair,
                self.translate_target,
            )
            .into(),
        );
        console.set_translate_retention(retention_code(tr_cfg.retention).into());
        console.set_translate_idle_timeout_secs(
            i32::try_from(tr_cfg.idle_timeout_secs.get()).unwrap_or(i32::MAX),
        );
    }

    pub(super) fn primary_translate_pair(&self) -> TranslatePair {
        TranslatePair::new(self.translate_target.other(), self.translate_target)
    }

    pub(super) fn set_ocr_load_eager(&mut self, eager: bool) {
        let next = if eager {
            StartupLoadPolicy::Eager
        } else {
            StartupLoadPolicy::Lazy
        };
        if self.config.models.ocr.load == next {
            self.sync_console();
            return;
        }
        let mut updated = self.config.models.ocr;
        updated.load = next;
        let toast = if eager {
            "已开启：OCR 模型将在常驻启动时后台预加载"
        } else {
            "已设为懒加载：OCR 模型将在首次使用时加载"
        };
        self.apply_ocr_lifecycle(updated, toast);
    }

    pub(super) fn set_ocr_retention(&mut self, code: &str) {
        let Some(policy) = parse_retention(code) else {
            return;
        };
        if self.config.models.ocr.retention == policy {
            self.sync_console();
            return;
        }
        let mut updated = self.config.models.ocr;
        updated.retention = policy;
        let toast = match policy {
            RetentionPolicy::Always => "OCR 模型已设为一直常驻".to_string(),
            RetentionPolicy::Idle => format!(
                "OCR 模型已设为空闲 {}后自动释放",
                format_idle_duration(updated.idle_timeout_secs.get())
            ),
            RetentionPolicy::Immediate => "OCR 模型已设为用完即释放".to_string(),
        };
        self.apply_ocr_lifecycle(updated, toast);
    }

    pub(super) fn set_ocr_idle_timeout_secs(&mut self, secs: i32) {
        let target = clamp_idle_secs(secs);
        if self.config.models.ocr.idle_timeout_secs == target {
            self.sync_console();
            return;
        }
        let mut updated = self.config.models.ocr;
        updated.idle_timeout_secs = target;
        let toast = format!(
            "OCR 空闲释放时长已设为 {}",
            format_idle_duration(target.get())
        );
        self.apply_ocr_lifecycle(updated, toast);
    }

    pub(super) fn preload_ocr_now(&mut self) {
        if !self.model_status.is_ready() {
            self.set_toast("当前 OCR 模型未安装，请先在「模型文件」中下载");
            return;
        }
        match self.ocr_worker.preload(false) {
            Ok(()) => self.set_toast("正在后台加载 OCR 模型…"),
            Err(error) => {
                let message = format!("触发 OCR 预加载失败：{error}");
                self.last_error = Some(message.clone());
                self.set_toast(message);
            }
        }
    }

    pub(super) fn unload_ocr_now(&mut self) {
        match self.ocr_worker.request_unload() {
            Ok(()) => self.set_toast("已请求释放 OCR 模型内存"),
            Err(error) => {
                let message = format!("释放 OCR 模型失败：{error}");
                self.last_error = Some(message.clone());
                self.set_toast(message);
            }
        }
    }

    pub(super) fn set_translate_load_eager(&mut self, eager: bool) {
        let next = if eager {
            StartupLoadPolicy::Eager
        } else {
            StartupLoadPolicy::Lazy
        };
        if self.config.models.translate.load == next {
            self.sync_console();
            return;
        }
        let mut updated = self.config.models.translate;
        updated.load = next;
        let toast = if eager {
            format!(
                "已开启：翻译模型将在常驻启动时预加载 {}",
                self.primary_translate_pair().code()
            )
        } else {
            "已设为懒加载：翻译模型将在首次翻译时加载".to_string()
        };
        self.apply_translate_lifecycle(updated, toast);
    }

    pub(super) fn set_translate_retention(&mut self, code: &str) {
        let Some(policy) = parse_retention(code) else {
            return;
        };
        if self.config.models.translate.retention == policy {
            self.sync_console();
            return;
        }
        let mut updated = self.config.models.translate;
        updated.retention = policy;
        let toast = match policy {
            RetentionPolicy::Always => "翻译模型已设为一直常驻".to_string(),
            RetentionPolicy::Idle => format!(
                "翻译模型已设为空闲 {}后自动释放",
                format_idle_duration(updated.idle_timeout_secs.get())
            ),
            RetentionPolicy::Immediate => "翻译模型已设为用完即释放".to_string(),
        };
        self.apply_translate_lifecycle(updated, toast);
    }

    pub(super) fn set_translate_idle_timeout_secs(&mut self, secs: i32) {
        let target = clamp_idle_secs(secs);
        if self.config.models.translate.idle_timeout_secs == target {
            self.sync_console();
            return;
        }
        let mut updated = self.config.models.translate;
        updated.idle_timeout_secs = target;
        let toast = format!(
            "翻译空闲释放时长已设为 {}",
            format_idle_duration(target.get())
        );
        self.apply_translate_lifecycle(updated, toast);
    }

    pub(super) fn preload_translate_now(&mut self) {
        let pair = self.primary_translate_pair();
        let ready = self
            .translate_model_statuses
            .get(&pair)
            .is_some_and(|status| status.is_ready());
        if !ready {
            self.set_toast(format!(
                "主方向翻译模型 {} 未安装，请先在「模型文件」中下载",
                pair.code()
            ));
            return;
        }
        match self.translate_worker.preload(pair, false) {
            Ok(()) => self.set_toast(format!("正在后台加载翻译模型 {}…", pair.code())),
            Err(error) => {
                let message = format!("触发翻译预加载失败：{error}");
                self.last_error = Some(message.clone());
                self.set_toast(message);
            }
        }
    }

    pub(super) fn unload_translate_now(&mut self) {
        match self.translate_worker.request_unload() {
            Ok(()) => self.set_toast("已请求释放翻译模型内存"),
            Err(error) => {
                let message = format!("释放翻译模型失败：{error}");
                self.last_error = Some(message.clone());
                self.set_toast(message);
            }
        }
    }

    fn apply_ocr_lifecycle(&mut self, next: ModelLifecycleConfig, toast: impl Into<String>) {
        let previous = self.config.models.ocr;
        self.config.models.ocr = next;
        if let Err(error) = self.save_config() {
            self.config.models.ocr = previous;
            let message = format!("保存配置失败：{error}");
            self.last_error = Some(message.clone());
            self.set_toast(message);
            return;
        }
        if let Err(error) = self.ocr_worker.set_lifecycle(next) {
            let message = format!("已保存配置，但通知 OCR 线程失败：{error}");
            self.last_error = Some(message.clone());
            self.set_toast(message);
            return;
        }
        self.set_toast(toast);
    }

    fn apply_translate_lifecycle(&mut self, next: ModelLifecycleConfig, toast: impl Into<String>) {
        let previous = self.config.models.translate;
        self.config.models.translate = next;
        if let Err(error) = self.save_config() {
            self.config.models.translate = previous;
            let message = format!("保存配置失败：{error}");
            self.last_error = Some(message.clone());
            self.set_toast(message);
            return;
        }
        if let Err(error) = self.translate_worker.set_lifecycle(next) {
            let message = format!("已保存配置，但通知翻译线程失败：{error}");
            self.last_error = Some(message.clone());
            self.set_toast(message);
            return;
        }
        self.set_toast(toast);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_idle_duration_handles_seconds_minutes_and_hours() {
        assert_eq!(format_idle_duration(30), "30 秒");
        assert_eq!(format_idle_duration(60), "1 分钟");
        assert_eq!(format_idle_duration(90), "1 分 30 秒");
        assert_eq!(format_idle_duration(300), "5 分钟");
        assert_eq!(format_idle_duration(3600), "1 小时");
        assert_eq!(format_idle_duration(5400), "1 小时 30 分钟");
        assert_eq!(format_idle_duration(3665), "1 小时 1 分 5 秒");
    }

    #[test]
    fn clamp_idle_secs_enforces_bounds() {
        assert_eq!(clamp_idle_secs(-10).get(), MIN_IDLE_TIMEOUT_SECS);
        assert_eq!(clamp_idle_secs(0).get(), MIN_IDLE_TIMEOUT_SECS);
        assert_eq!(clamp_idle_secs(300).get(), 300);
        assert_eq!(clamp_idle_secs(200_000).get(), MAX_IDLE_TIMEOUT_SECS);
    }

    #[test]
    fn retention_roundtrips_and_rejects_unknown() {
        for policy in [
            RetentionPolicy::Always,
            RetentionPolicy::Idle,
            RetentionPolicy::Immediate,
        ] {
            assert_eq!(parse_retention(retention_code(policy)), Some(policy));
        }
        assert_eq!(parse_retention("unknown"), None);
    }

    #[test]
    fn runtime_badge_maps_all_states() {
        assert_eq!(
            runtime_badge(&ModelRuntimeState::Unloaded),
            (0, "未加载".into())
        );
        assert_eq!(
            runtime_badge(&ModelRuntimeState::Loading),
            (1, "加载中…".into())
        );
        assert_eq!(
            runtime_badge(&ModelRuntimeState::Loaded {
                label: "pp-ocrv6-small".into()
            }),
            (2, "已加载 · pp-ocrv6-small".into())
        );
        let (kind, text) = runtime_badge(&ModelRuntimeState::Failed {
            message: "missing file".into(),
        });
        assert_eq!(kind, 3);
        assert!(text.contains("missing file"));
    }

    #[test]
    fn lifecycle_summary_formats_combinations() {
        assert_eq!(
            lifecycle_summary(ModelLifecycleConfig::default()),
            "懒加载 / 一直常驻"
        );
        assert_eq!(
            lifecycle_summary(ModelLifecycleConfig {
                load: StartupLoadPolicy::Eager,
                retention: RetentionPolicy::Idle,
                idle_timeout_secs: NonZeroU64::new(300).unwrap(),
            }),
            "启动时预加载 / 空闲 5 分钟后释放"
        );
        assert_eq!(
            lifecycle_summary(ModelLifecycleConfig {
                load: StartupLoadPolicy::Lazy,
                retention: RetentionPolicy::Immediate,
                idle_timeout_secs: NonZeroU64::new(60).unwrap(),
            }),
            "懒加载 / 用完即释放"
        );
    }
}
