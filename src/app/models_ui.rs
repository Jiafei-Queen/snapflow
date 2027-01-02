//! OCR 与本地翻译模型的后台校验、下载安装、激活切换与卸载管理。

use std::collections::HashMap;
use std::path::PathBuf;

use crate::console::{ModelDownloadInfo, ModelStatus};
use crate::model::store::{self as model_store, Inventory};
use crate::translate::{Language, catalog as translate_catalog, store as translate_store};
use crate::ui::ModelItem;

use super::App;
use super::events::AppEvent;
use super::model_inspector::{ModelInspectionRequest, ModelInspectionResult};

pub(super) struct ModelDownloadState {
    pub(super) info: ModelDownloadInfo,
    pub(super) activate_if_missing: bool,
}

pub(super) struct TranslateModelDownloadState {
    pub(super) pair: String,
    pub(super) info: ModelDownloadInfo,
}

impl App {
    pub(super) fn refresh_models(&mut self) {
        self.pending_model_delete = None;
        let ocr_slots = if let Some(config_path) = self.config_path.as_deref() {
            match model_store::inventory(&self.config, config_path) {
                Ok(inventory) => {
                    self.models_root = Some(inventory.root.clone());
                    self.model_overridden = inventory.overridden;
                    self.model_path = Some(inventory.active_path.clone());
                    self.model_status = self
                        .ocr_model_statuses
                        .get(&inventory.active_path)
                        .cloned()
                        .unwrap_or_else(|| quick_dir_status(&inventory.active_path));
                    self.model_items = build_model_items(
                        &inventory,
                        &self.ocr_model_statuses,
                        self.pending_model_delete.as_deref(),
                    );
                    inventory
                        .slots
                        .into_iter()
                        .map(|slot| slot.path)
                        .collect::<Vec<_>>()
                }
                Err(error) => {
                    let message = error.to_string();
                    self.model_status = ModelStatus::Corrupt(message.clone());
                    self.model_path = None;
                    self.last_error = Some(message);
                    self.models_root = model_store::models_root(config_path).ok();
                    self.model_items.clear();
                    Vec::new()
                }
            }
        } else if let Some(override_dir) = model_store::override_dir() {
            self.models_root = None;
            self.model_overridden = true;
            self.model_path = Some(override_dir.clone());
            self.model_status = self
                .ocr_model_statuses
                .get(&override_dir)
                .cloned()
                .unwrap_or_else(|| quick_dir_status(&override_dir));
            self.model_items.clear();
            Vec::new()
        } else {
            self.models_root = None;
            self.model_overridden = false;
            self.model_path = None;
            self.model_status = ModelStatus::Missing("配置目录不可用".into());
            self.model_items.clear();
            Vec::new()
        };
        self.refresh_translate_models_local();
        self.schedule_model_inspection(ocr_slots);
    }

    pub(super) fn refresh_translate_models(&mut self) {
        self.refresh_translate_models_local();
        let ocr_slots = self
            .config_path
            .as_deref()
            .and_then(|path| model_store::inventory(&self.config, path).ok())
            .map(|inventory| inventory.slots.into_iter().map(|slot| slot.path).collect())
            .unwrap_or_default();
        self.schedule_model_inspection(ocr_slots);
    }

    pub(super) fn refresh_translate_models_local(&mut self) {
        self.pending_translate_model_delete = None;
        self.translate_models_overridden = translate_store::is_overridden();
        let resolved = if let Some(override_root) = translate_store::override_root() {
            Ok(override_root)
        } else if let Some(config_path) = self.config_path.as_deref() {
            translate_store::models_root(config_path).map_err(|error| error.to_string())
        } else {
            Err("配置目录不可用".into())
        };
        match resolved {
            Ok(root) => {
                self.translate_models_root = Some(root);
                self.refresh_translate_model_items();
            }
            Err(message) => {
                self.translate_models_root = None;
                self.last_error = Some(message);
                self.translate_model_items.clear();
                self.translate_models_ready = false;
                self.translate_models_summary = "无法检查翻译模型".into();
            }
        }
    }

    pub(super) fn schedule_model_inspection(&mut self, ocr_slots: Vec<PathBuf>) {
        if self.model_path.is_none() && ocr_slots.is_empty() && self.translate_models_root.is_none()
        {
            return;
        }
        self.model_inspect_generation = self.model_inspect_generation.wrapping_add(1).max(1);
        self.model_inspector.submit(ModelInspectionRequest {
            generation: self.model_inspect_generation,
            active_ocr_path: self.model_path.clone(),
            ocr_slots,
            translate_root: self.translate_models_root.clone(),
        });
    }

    pub(super) fn handle_models_inspected(&mut self, result: ModelInspectionResult) {
        if result.generation != self.model_inspect_generation {
            return;
        }
        if result.active_ocr_path == self.model_path
            && let Some(status) = result.active_ocr_status
        {
            self.model_status = status;
        }
        self.ocr_model_statuses = result.ocr_statuses;
        if result.translate_root == self.translate_models_root {
            self.translate_model_statuses = result.translate_statuses;
        }
        self.refresh_model_items();
        self.refresh_translate_model_items();
        self.sync_console();
    }

    pub(super) fn refresh_translate_model_items(&mut self) {
        let Some(root) = self.translate_models_root.as_deref() else {
            self.translate_model_items.clear();
            self.translate_models_ready = false;
            self.translate_models_summary = "翻译模型目录不可用".into();
            return;
        };
        let (items, ready, summary) = build_translate_model_items(
            root,
            &self.translate_model_statuses,
            self.pending_translate_model_delete.as_deref(),
        );
        self.translate_model_items = items;
        self.translate_models_ready = ready;
        self.translate_models_summary = summary;
    }

    pub(super) fn refresh_model_items(&mut self) {
        let Some(config_path) = self.config_path.as_deref() else {
            self.model_items.clear();
            return;
        };
        match model_store::inventory(&self.config, config_path) {
            Ok(inventory) => {
                self.models_root = Some(inventory.root.clone());
                self.model_overridden = inventory.overridden;
                self.model_items = build_model_items(
                    &inventory,
                    &self.ocr_model_statuses,
                    self.pending_model_delete.as_deref(),
                );
            }
            Err(error) => {
                let message = error.to_string();
                self.last_error = Some(message.clone());
                self.set_toast(format!("检查模型目录失败：{message}"));
            }
        }
    }

    pub(super) fn start_model_download(&mut self, spec: &'static crate::model::catalog::ModelSpec) {
        if self.model_download.is_some() {
            self.set_toast("已有模型正在下载，请等待完成");
            return;
        }
        if self.model_overridden {
            self.set_toast("SNAPFLOW_MODEL_DIR 已设置，不能在此下载模型");
            return;
        }
        let Some(root) = self.models_root.clone() else {
            self.set_toast("模型目录不可用，请检查系统配置目录后重启");
            return;
        };
        let target = model_store::spec_path(&root, spec);
        let force = target.exists();
        let activate_if_missing = !self.model_status.is_ready();
        self.model_download = Some(ModelDownloadState {
            info: ModelDownloadInfo {
                tier: spec.tier.to_string(),
                file: String::new(),
                downloaded: 0,
                total: None,
            },
            activate_if_missing,
        });
        self.model_download_error = None;
        self.pending_model_delete = None;
        self.sync_console();
        let tier = spec.tier.to_string();
        let spec = *spec;
        let sink = self.sink.clone();
        let spawn = std::thread::Builder::new()
            .name("snapflow-model".into())
            .spawn(move || {
                let progress_sink = sink.clone();
                let progress_tier = tier.clone();
                let outcome = model_store::install(&spec, &root, force, move |progress| {
                    progress_sink.emit(AppEvent::ModelDownloadProgress {
                        tier: progress_tier.clone(),
                        info: ModelDownloadInfo {
                            tier: progress_tier.clone(),
                            file: progress.file,
                            downloaded: progress.downloaded,
                            total: progress.total,
                        },
                    });
                })
                .map(|outcome| outcome.path().to_path_buf())
                .map_err(|error| error.to_string());
                sink.emit(AppEvent::ModelDownloadFinished { tier, outcome });
            });
        if let Err(error) = spawn {
            self.model_download = None;
            let message = format!("无法启动模型下载：{error}");
            self.last_error = Some(message.clone());
            self.set_toast(message);
        }
    }

    pub(super) fn start_active_model_download(&mut self) {
        match model_store::active_spec(&self.config) {
            Ok(spec) => self.start_model_download(spec),
            Err(error) => {
                let message = format!("无法确定当前模型：{error}");
                self.last_error = Some(message.clone());
                self.set_toast(message);
            }
        }
    }

    pub(super) fn download_model(&mut self, tier: &str) {
        match crate::model::catalog::resolve(tier) {
            Some(spec) => self.start_model_download(spec),
            None => self.set_toast(format!("未知模型：{tier}")),
        }
    }

    pub(super) fn handle_model_download_progress(&mut self, tier: String, info: ModelDownloadInfo) {
        if let Some(state) = &mut self.model_download
            && state.info.tier == tier
        {
            state.info = info;
            self.sync_console();
        }
    }

    pub(super) fn handle_model_download_finished(
        &mut self,
        tier: String,
        outcome: Result<PathBuf, String>,
    ) {
        let Some(state) = self.model_download.take() else {
            return;
        };
        if state.info.tier != tier {
            self.model_download = Some(state);
            return;
        }
        match outcome {
            Ok(path) => {
                self.model_download_error = None;
                let path = std::path::absolute(&path).unwrap_or(path);
                let previous_path = self.model_path.clone();
                let mut warning = None;
                if state.activate_if_missing
                    && !self.model_overridden
                    && let Some(spec) = crate::model::catalog::resolve(&tier)
                    && self.config.models.active != spec.name
                {
                    let previous_active = self.config.models.active.clone();
                    self.config.models.active = spec.name.to_string();
                    if let Err(error) = self.save_config() {
                        self.config.models.active = previous_active;
                        warning = Some(format!("当前模型设置未保存：{error}"));
                    }
                }
                self.refresh_checks();
                let active_changed = previous_path != self.model_path;
                if (active_changed || self.model_path.as_deref() == Some(path.as_path()))
                    && let Err(error) = self.ocr_worker.switch_model(self.model_path.clone())
                {
                    warning = Some(format!("OCR 线程无法切换模型：{error}"));
                }
                if let Some(warning) = &warning {
                    self.last_error = Some(warning.clone());
                }
                let message = match warning {
                    Some(warning) => {
                        format!("模型已下载到：{}（{warning}）", path.display())
                    }
                    None => format!("模型已下载到：{}", path.display()),
                };
                self.set_toast(message);
            }
            Err(error) => {
                let message = format!("模型下载失败：{error}");
                self.model_download_error = Some(error);
                self.last_error = Some(message.clone());
                self.refresh_checks();
                self.set_toast(message);
            }
        }
    }

    pub(super) fn activate_model(&mut self, tier: &str) {
        if self.model_overridden {
            self.set_toast("SNAPFLOW_MODEL_DIR 已设置，不能切换模型");
            return;
        }
        let spec = match crate::model::catalog::resolve(tier) {
            Some(spec) => spec,
            None => {
                self.set_toast(format!("未知模型：{tier}"));
                return;
            }
        };
        let Some(root) = self.models_root.as_deref() else {
            self.set_toast("模型目录不可用，请检查系统配置目录后重启");
            return;
        };
        let path = model_store::spec_path(root, spec);
        if !path.is_dir() {
            self.set_toast(format!("模型尚未下载：{}", spec.name));
            return;
        }
        let Some(status) = self.ocr_model_statuses.get(&path) else {
            self.refresh_models();
            self.set_toast(format!("正在校验 {}，请稍后再切换", spec.name));
            return;
        };
        if !status.is_ready() {
            self.set_toast(format!("无法切换为 {}：{}", spec.name, status.summary()));
            return;
        }
        self.pending_model_delete = None;
        if self.config.models.active == spec.name {
            self.refresh_checks();
            self.set_toast(format!("当前模型：{}（{}）", spec.name, path.display()));
            return;
        }
        let previous = self.config.models.active.clone();
        self.config.models.active = spec.name.to_string();
        if let Err(error) = self.save_config() {
            self.config.models.active = previous;
            let message = format!("保存配置失败：{error}");
            self.last_error = Some(message.clone());
            self.set_toast(message);
            return;
        }
        self.model_download_error = None;
        self.refresh_checks();
        if let Err(error) = self.ocr_worker.switch_model(self.model_path.clone()) {
            self.last_error = Some(format!("OCR 线程无法切换模型：{error}"));
        }
        let shown_path = self
            .model_path
            .as_deref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "不可用".into());
        self.set_toast(format!("当前模型已切换为 {}（{shown_path}）", spec.name));
    }

    pub(super) fn remove_model(&mut self, tier: &str) {
        if self.model_overridden {
            self.set_toast("SNAPFLOW_MODEL_DIR 已设置，不能在此删除模型");
            return;
        }
        let Some(root) = self.models_root.clone() else {
            self.set_toast("模型目录不可用，请检查系统配置目录后重启");
            return;
        };
        let spec = match crate::model::catalog::resolve(tier) {
            Some(spec) => spec,
            None => {
                self.set_toast(format!("未知模型：{tier}"));
                return;
            }
        };
        let target = model_store::spec_path(&root, spec);
        if !target.is_dir() {
            self.refresh_checks();
            self.set_toast(format!("模型尚未安装：{}", spec.name));
            return;
        }
        let active = self
            .model_path
            .as_deref()
            .and_then(|path| path.canonicalize().ok())
            .zip(target.canonicalize().ok())
            .is_some_and(|(left, right)| left == right);
        if self.pending_model_delete.as_deref() != Some(spec.tier) {
            self.pending_model_delete = Some(spec.tier.to_string());
            self.refresh_model_items();
            self.set_toast(if active {
                format!("再次点击「确认删除」删除当前模型 {}", spec.name)
            } else {
                format!("再次点击「确认删除」删除 {}", spec.name)
            });
            return;
        }
        self.pending_model_delete = None;
        if active {
            let _ = self.ocr_worker.unload_model();
        }
        let active_path = self.model_path.clone().unwrap_or_default();
        match model_store::uninstall(spec, &root, active, &active_path) {
            Ok(path) => {
                self.model_download_error = None;
                self.refresh_checks();
                if active {
                    let _ = self.ocr_worker.switch_model(self.model_path.clone());
                }
                self.set_toast(format!("已删除模型：{}", path.display()));
            }
            Err(error) => {
                let message = format!("删除模型失败：{error}");
                self.last_error = Some(message.clone());
                self.refresh_checks();
                self.set_toast(message);
            }
        }
    }

    pub(super) fn download_translate_model(&mut self, pair: &str) {
        let Some(pair_spec) = translate_catalog::resolve(pair) else {
            self.set_toast(format!("未知翻译模型：{pair}"));
            return;
        };
        if self.translate_model_download.is_some() {
            self.set_toast("已有翻译模型正在下载，请等待完成");
            return;
        }
        if self.translate_models_overridden {
            self.set_toast("SNAPFLOW_TRANSLATE_MODEL_DIR 已设置，不能在此下载翻译模型");
            return;
        }
        let Some(root) = self.translate_models_root.clone() else {
            self.set_toast("翻译模型目录不可用，请检查系统配置目录后重启");
            return;
        };
        let target = translate_catalog::model_dir(&root, pair_spec);
        let force = target.exists();
        let code = pair_spec.code().to_string();
        self.pending_translate_model_delete = None;
        self.translate_model_download = Some(TranslateModelDownloadState {
            pair: code.clone(),
            info: ModelDownloadInfo {
                tier: code.clone(),
                file: String::new(),
                downloaded: 0,
                total: None,
            },
        });
        self.sync_console();
        let sink = self.sink.clone();
        let progress_code = code.clone();
        let spawn = std::thread::Builder::new()
            .name("snapflow-translate-model".into())
            .spawn(move || {
                let progress_sink = sink.clone();
                let outcome = translate_store::install(&root, pair_spec, force, move |progress| {
                    progress_sink.emit(AppEvent::TranslateModelDownloadProgress {
                        pair: progress_code.clone(),
                        info: ModelDownloadInfo {
                            tier: progress_code.clone(),
                            file: progress.file,
                            downloaded: progress.downloaded,
                            total: progress.total,
                        },
                    });
                })
                .map(|outcome| outcome.path().to_path_buf())
                .map_err(|error| error.to_string());
                sink.emit(AppEvent::TranslateModelDownloadFinished {
                    pair: code,
                    outcome,
                });
            });
        if let Err(error) = spawn {
            self.translate_model_download = None;
            let message = format!("无法启动翻译模型下载：{error}");
            self.last_error = Some(message.clone());
            self.set_toast(message);
        }
    }

    pub(super) fn handle_translate_model_download_progress(
        &mut self,
        pair: String,
        info: ModelDownloadInfo,
    ) {
        if let Some(state) = &mut self.translate_model_download
            && state.pair == pair
        {
            state.info = info;
            self.sync_console();
        }
    }

    pub(super) fn handle_translate_model_download_finished(
        &mut self,
        pair: String,
        outcome: Result<PathBuf, String>,
    ) {
        let Some(state) = self.translate_model_download.take() else {
            return;
        };
        if state.pair != pair {
            self.translate_model_download = Some(state);
            return;
        }
        match outcome {
            Ok(path) => {
                let path = std::path::absolute(&path).unwrap_or(path);
                let _ = self.translate_worker.unload_model();
                self.refresh_translate_models();
                self.set_toast(format!("翻译模型已下载到：{}", path.display()));
            }
            Err(error) => {
                let message = format!("翻译模型下载失败：{error}");
                self.last_error = Some(message.clone());
                self.refresh_translate_models();
                self.set_toast(message);
            }
        }
        self.sync_console();
    }

    pub(super) fn remove_translate_model(&mut self, pair: &str) {
        if self.translate_models_overridden {
            self.set_toast("SNAPFLOW_TRANSLATE_MODEL_DIR 已设置，不能在此删除翻译模型");
            return;
        }
        let Some(root) = self.translate_models_root.clone() else {
            self.set_toast("翻译模型目录不可用，请检查系统配置目录后重启");
            return;
        };
        let Some(pair_spec) = translate_catalog::resolve(pair) else {
            self.set_toast(format!("未知翻译模型：{pair}"));
            return;
        };
        let target = translate_catalog::model_dir(&root, pair_spec);
        if !target.is_dir() {
            self.refresh_translate_models();
            self.set_toast(format!("翻译模型尚未安装：{}", pair_spec.code()));
            return;
        }
        if self.pending_translate_model_delete.as_deref() != Some(pair_spec.code()) {
            self.pending_translate_model_delete = Some(pair_spec.code().to_string());
            self.refresh_translate_model_items();
            self.sync_console();
            self.set_toast(format!(
                "再次点击「确认删除」删除 {} 翻译模型",
                pair_spec.code()
            ));
            return;
        }
        self.pending_translate_model_delete = None;
        let _ = self.translate_worker.unload_model();
        match translate_store::uninstall(&root, pair_spec) {
            Ok(path) => {
                self.refresh_translate_models();
                self.set_toast(format!("已删除翻译模型：{}", path.display()));
            }
            Err(error) => {
                let message = format!("删除翻译模型失败：{error}");
                self.last_error = Some(message.clone());
                self.refresh_translate_models();
                self.set_toast(message);
            }
        }
    }

    pub(super) fn set_translate_target(&mut self, target: &str) {
        let language = match target {
            "zh" => Language::Zh,
            "en" => Language::En,
            other => {
                self.set_toast(format!("未知目标语言：{other}"));
                return;
            }
        };
        self.pending_translate_model_delete = None;
        self.refresh_translate_model_items();
        if self.translate_target == language && self.config.translate.target == language.code() {
            self.sync_console();
            return;
        }
        let previous = self.config.translate.target.clone();
        self.config.translate.target = language.code().to_string();
        if let Err(error) = self.save_config() {
            self.config.translate.target = previous;
            let message = format!("保存配置失败：{error}");
            self.last_error = Some(message.clone());
            self.set_toast(message);
            return;
        }
        self.translate_target = language;
        let label = match language {
            Language::Zh => "中文",
            Language::En => "English",
        };
        self.set_toast(format!("翻译目标语言已设为 {label}"));
    }
}

fn quick_dir_status(path: &std::path::Path) -> ModelStatus {
    if path.join("manifest.json").is_file() {
        ModelStatus::Missing("校验中…".into())
    } else {
        ModelStatus::Missing("manifest.json not found".into())
    }
}

fn build_model_items(
    inventory: &Inventory,
    statuses: &HashMap<PathBuf, ModelStatus>,
    pending_delete: Option<&str>,
) -> Vec<ModelItem> {
    inventory
        .slots
        .iter()
        .map(|slot| {
            let (installed, status) = if slot.installed {
                let summary = statuses
                    .get(&slot.path)
                    .map(ModelStatus::summary)
                    .unwrap_or_else(|| "校验中…".to_string());
                (true, summary)
            } else {
                (false, "未安装".to_string())
            };
            ModelItem {
                tier: slot.spec.tier.into(),
                title: slot.spec.title.into(),
                status: status.into(),
                path: slot.path.display().to_string().into(),
                installed,
                active: slot.active,
                busy: false,
                confirm_delete: pending_delete == Some(slot.spec.tier),
            }
        })
        .collect()
}

fn build_translate_model_items(
    root: &std::path::Path,
    statuses: &HashMap<translate_catalog::TranslatePair, ModelStatus>,
    pending_delete: Option<&str>,
) -> (Vec<ModelItem>, bool, String) {
    let mut all_ready = true;
    let mut status_parts = Vec::new();
    let items = translate_catalog::ALL
        .iter()
        .map(|pair| {
            let path = translate_catalog::model_dir(root, *pair);
            let installed = path.is_dir();
            let (ready, short, status) = if !installed {
                (false, "未安装", "未安装".to_string())
            } else if let Some(verified) = statuses.get(pair) {
                let short = match verified {
                    ModelStatus::Ready { .. } => "已就绪",
                    ModelStatus::Missing(_) => "未安装",
                    ModelStatus::Incomplete(_) => "文件不完整",
                    ModelStatus::Corrupt(_) => "校验失败",
                };
                (verified.is_ready(), short, verified.summary())
            } else {
                (false, "校验中…", "校验中…".to_string())
            };
            all_ready &= ready;
            status_parts.push(format!("{} {short}", pair.code()));
            let title = match (pair.source, pair.target) {
                (Language::En, Language::Zh) => "Opus-MT 英译中（en-zh）",
                _ => "Opus-MT 中译英（zh-en）",
            };
            ModelItem {
                tier: pair.code().into(),
                title: title.into(),
                status: status.into(),
                path: path.display().to_string().into(),
                installed,
                active: false,
                busy: false,
                confirm_delete: pending_delete == Some(pair.code()),
            }
        })
        .collect();
    let summary = if all_ready {
        let pairs = translate_catalog::ALL
            .iter()
            .map(|pair| pair.code())
            .collect::<Vec<_>>()
            .join("、");
        format!("已就绪（{pairs}）")
    } else {
        status_parts.join(" · ")
    };
    (items, all_ready, summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::catalog;
    use crate::model::store::ModelSlot;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("snapflow-models-ui-{name}-{nonce}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn build_model_items_reflects_cached_statuses_and_pending_delete() {
        let small = catalog::ALL[1];
        let tiny = catalog::ALL[0];
        let small_path = PathBuf::from("/models/pp-ocrv6-small/1.0.0");
        let tiny_path = PathBuf::from("/models/pp-ocrv6-tiny/1.0.0");

        let inventory = Inventory {
            root: PathBuf::from("/models"),
            active_name: small.name.into(),
            active_path: small_path.clone(),
            overridden: false,
            slots: vec![
                ModelSlot {
                    spec: tiny,
                    path: tiny_path.clone(),
                    installed: true,
                    active: false,
                },
                ModelSlot {
                    spec: small,
                    path: small_path.clone(),
                    installed: true,
                    active: true,
                },
            ],
        };

        let mut statuses = HashMap::new();
        statuses.insert(
            small_path,
            ModelStatus::Ready {
                name: small.name.into(),
                version: small.version.into(),
            },
        );

        let items = build_model_items(&inventory, &statuses, Some(tiny.tier));
        assert_eq!(items.len(), 2);
        // tiny 已安装但尚未完成后台校验时显示校验中，并带确认删除状态。
        assert_eq!(items[0].status.as_str(), "校验中…");
        assert!(items[0].confirm_delete);
        // small 命中缓存状态。
        assert!(items[1].status.as_str().contains("已就绪"));
        assert!(items[1].active);
        assert!(!items[1].confirm_delete);
    }

    #[test]
    fn build_translate_model_items_summarizes_ready_and_missing_pairs() {
        let root = temp_dir("translate-items");
        let en_zh = translate_catalog::TranslatePair::new(Language::En, Language::Zh);
        let en_zh_dir = translate_catalog::model_dir(&root, en_zh);
        std::fs::create_dir_all(&en_zh_dir).unwrap();

        let mut statuses = HashMap::new();
        statuses.insert(
            en_zh,
            ModelStatus::Ready {
                name: en_zh.name().into(),
                version: translate_catalog::VERSION_STR.into(),
            },
        );

        let (items, all_ready, summary) =
            build_translate_model_items(&root, &statuses, Some(en_zh.code()));
        assert_eq!(items.len(), translate_catalog::ALL.len());
        assert!(!all_ready);
        assert!(summary.contains("en-zh 已就绪"));
        assert!(summary.contains("zh-en 未安装"));
        assert!(items[0].confirm_delete);

        let _ = std::fs::remove_dir_all(root);
    }
}
