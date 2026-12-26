//! 模型管理命令：list、install、uninstall。
//!
//! OCR 与翻译模型共用同一组子命令，模型 id 统一为 `<type>:<name>[:<version>]`，
//! 例如 `ocr:pp-ocrv6-small:1.0.0` 与 `translate:opus-mt-zh-en:1.0.0`。

use std::cell::{Cell, RefCell};

use serde_json::json;
use snapflow::console::ModelStatus;
use snapflow::model::{ModelDir, ModelError, catalog, fetch, store};
use snapflow::translate::{TranslatePair, catalog as translate_catalog, store as translate_store};

const EXAMPLE_IDS: [&str; 2] = ["ocr:pp-ocrv6-small:1.0.0", "translate:opus-mt-zh-en:1.0.0"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModelKind {
    Ocr,
    Translate,
}

impl ModelKind {
    #[cfg(test)]
    fn as_str(self) -> &'static str {
        match self {
            Self::Ocr => "ocr",
            Self::Translate => "translate",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModelRef {
    Ocr(&'static catalog::ModelSpec),
    Translate(TranslatePair),
}

impl ModelRef {
    fn parse(input: &str) -> Result<Self, String> {
        let parts: Vec<&str> = input.split(':').collect();
        if parts.len() < 2 || parts.len() > 3 || parts.iter().any(|part| part.is_empty()) {
            return Err(format!(
                "Invalid model id `{input}`; expected <type>:<name>[:<version>], for example {} (available: {})",
                EXAMPLE_IDS.join(" or "),
                available_model_ids(", ")
            ));
        }
        let kind = match parts[0] {
            "ocr" => ModelKind::Ocr,
            "translate" => ModelKind::Translate,
            other => {
                return Err(format!(
                    "Unknown model type `{other}`; expected `ocr` or `translate` (available: {})",
                    available_model_ids(", ")
                ));
            }
        };
        let version = parts.get(2).copied();
        match kind {
            ModelKind::Ocr => {
                let spec = catalog::resolve(parts[1]).ok_or_else(|| {
                    format!(
                        "Unknown OCR model: {}; available: {}",
                        parts[1],
                        available_model_ids(", ")
                    )
                })?;
                if let Some(version) = version
                    && version != spec.version
                {
                    return Err(format!(
                        "Unsupported version `{version}` for `{}`; available version: {}",
                        spec.name, spec.version
                    ));
                }
                Ok(Self::Ocr(spec))
            }
            ModelKind::Translate => {
                let pair = translate_catalog::resolve(parts[1])
                    .or_else(|| {
                        translate_catalog::ALL
                            .iter()
                            .copied()
                            .find(|pair| pair.name() == parts[1])
                    })
                    .ok_or_else(|| {
                        format!(
                            "Unknown translation model: {}; available: {}",
                            parts[1],
                            available_model_ids(", ")
                        )
                    })?;
                if let Some(version) = version
                    && version != translate_catalog::VERSION_STR
                {
                    return Err(format!(
                        "Unsupported version `{version}` for `{}`; available version: {}",
                        pair.name(),
                        translate_catalog::VERSION_STR
                    ));
                }
                Ok(Self::Translate(pair))
            }
        }
    }

    #[cfg(test)]
    fn kind(self) -> ModelKind {
        match self {
            Self::Ocr(_) => ModelKind::Ocr,
            Self::Translate(_) => ModelKind::Translate,
        }
    }

    #[cfg(test)]
    fn name(self) -> &'static str {
        match self {
            Self::Ocr(spec) => spec.name,
            Self::Translate(pair) => pair.name(),
        }
    }

    #[cfg(test)]
    fn version(self) -> &'static str {
        match self {
            Self::Ocr(spec) => spec.version,
            Self::Translate(_) => translate_catalog::VERSION_STR,
        }
    }

    #[cfg(test)]
    fn id(self) -> String {
        format!(
            "{}:{}:{}",
            self.kind().as_str(),
            self.name(),
            self.version()
        )
    }
}

fn available_model_ids(separator: &str) -> String {
    catalog::ALL
        .iter()
        .map(catalog::ModelSpec::model_id)
        .chain(
            translate_catalog::ALL
                .iter()
                .copied()
                .map(TranslatePair::model_id),
        )
        .collect::<Vec<_>>()
        .join(separator)
}

pub(super) fn model_ids(separator: &str) -> String {
    available_model_ids(separator)
}

pub(super) fn cmd_models(
    args: impl Iterator<Item = String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = args.collect();
    let Some(subcommand) = args.first() else {
        return Err("models requires a subcommand: list, install, or uninstall".into());
    };
    let rest = &args[1..];
    match subcommand.as_str() {
        "list" => models_list(rest),
        "install" => models_install(rest),
        "uninstall" => models_uninstall(rest),
        other => Err(format!("Unknown models subcommand: {other}; run --help for usage").into()),
    }
}

struct ListRow {
    id: String,
    active: bool,
    status: String,
    path: String,
}

fn models_list(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            other => return Err(format!("models list does not accept argument: {other}").into()),
        }
    }
    let config_path = snapflow::config::config_path()?;
    let config = snapflow::config::load_from(&config_path)?;
    let inventory = store::inventory(&config, &config_path)?;
    let translate_root = translate_store::models_root(&config_path)?;
    let translate_overridden = translate_store::is_overridden();

    let mut notes = Vec::new();
    let mut rows = Vec::new();
    let mut entries = Vec::new();

    if inventory.overridden {
        let path = inventory.active_path.clone();
        let installed = path.is_dir();
        let status = ModelStatus::inspect(&path);
        let (name, version) = ModelDir::open(&path)
            .map(|model| {
                (
                    model.manifest().name.clone(),
                    model.manifest().version.clone(),
                )
            })
            .unwrap_or_else(|_| (inventory.active_name.clone(), "1.0.0".into()));
        let tier = catalog::by_name(&name).map(|spec| spec.tier).unwrap_or("");
        let id = format!("ocr:{name}:{version}");
        notes.push(format!(
            "Set by SNAPFLOW_MODEL_DIR; only this directory is loaded for OCR: {}",
            path.display()
        ));
        rows.push(ListRow {
            id: id.clone(),
            active: true,
            status: status.summary_en(),
            path: path.display().to_string(),
        });
        entries.push(json!({
            "type": "ocr",
            "id": id,
            "name": name,
            "version": version,
            "tier": tier,
            "path": path.display().to_string(),
            "installed": installed,
            "active": true,
            "status": status.summary_en(),
        }));
    } else {
        for slot in &inventory.slots {
            let path = &slot.path;
            let installed = slot.installed;
            let status = if installed {
                ModelStatus::inspect(path).summary_en()
            } else {
                "not installed".to_string()
            };
            let id = slot.spec.model_id();
            rows.push(ListRow {
                id: id.clone(),
                active: slot.active,
                status: status.clone(),
                path: path.display().to_string(),
            });
            entries.push(json!({
                "type": "ocr",
                "id": id,
                "name": slot.spec.name,
                "version": slot.spec.version,
                "tier": slot.spec.tier,
                "path": path.display().to_string(),
                "installed": installed,
                "active": slot.active,
                "status": status,
            }));
        }
    }

    if translate_overridden {
        notes.push(format!(
            "Set by SNAPFLOW_TRANSLATE_MODEL_DIR; only this directory is loaded for translation: {}",
            translate_root.display()
        ));
    }
    for pair in translate_catalog::ALL {
        let path = translate_catalog::model_dir(&translate_root, pair);
        let installed = path.is_dir();
        let status = if installed {
            ModelStatus::inspect_translate(&path).summary_en()
        } else {
            "not installed".to_string()
        };
        let id = pair.model_id();
        rows.push(ListRow {
            id: id.clone(),
            active: false,
            status: status.clone(),
            path: path.display().to_string(),
        });
        entries.push(json!({
            "type": "translate",
            "id": id,
            "name": pair.name(),
            "version": translate_catalog::VERSION_STR,
            "pair": pair.code(),
            "path": path.display().to_string(),
            "installed": installed,
            "active": false,
            "status": status,
        }));
    }

    if json {
        let value = json!({
            "root": inventory.root.display().to_string(),
            "translation_root": translate_root.display().to_string(),
            "overridden": inventory.overridden,
            "translation_overridden": translate_overridden,
            "active": inventory.active_name,
            "models": entries,
        });
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }

    for note in notes {
        println!("{note}");
    }
    println!("Models directory: {}", inventory.root.display());
    let width = rows.iter().map(|row| row.id.len()).max().unwrap_or(0);
    for row in &rows {
        let marker = if row.active { "*" } else { " " };
        println!(
            "{marker} {:<width$}  {}  {}",
            row.id,
            row.status,
            row.path,
            width = width
        );
    }
    Ok(())
}

fn parse_model_operation(
    args: &[String],
    command: &str,
) -> Result<(String, bool), Box<dyn std::error::Error>> {
    let mut force = false;
    let mut target = None;
    for arg in args {
        match arg.as_str() {
            "--force" => force = true,
            other if other.starts_with('-') => {
                return Err(format!("Unknown argument for models {command}: {other}").into());
            }
            other => {
                if target.is_some() {
                    return Err(format!("models {command} accepts one model id").into());
                }
                target = Some(other.to_string());
            }
        }
    }
    let target = target.ok_or_else(|| format!("models {command} requires a model id"))?;
    Ok((target, force))
}

fn resolve_model(input: &str) -> Result<ModelRef, Box<dyn std::error::Error>> {
    ModelRef::parse(input).map_err(|message| message.into())
}

struct ProgressPrinter {
    last_file: RefCell<String>,
    last_bucket: Cell<u64>,
}

impl ProgressPrinter {
    fn new() -> Self {
        Self {
            last_file: RefCell::new(String::new()),
            last_bucket: Cell::new(u64::MAX),
        }
    }

    fn report(&self, progress: fetch::InstallProgress) {
        let percent_bucket = match progress.total {
            Some(total) if total > 0 => progress.downloaded.saturating_mul(20) / total,
            _ => 0,
        };
        let changed = *self.last_file.borrow() != progress.file
            || self.last_bucket.get() != percent_bucket
            || progress.downloaded == 0
            || progress.total == Some(progress.downloaded);
        if changed {
            *self.last_file.borrow_mut() = progress.file.clone();
            self.last_bucket.set(percent_bucket);
            let detail = match progress.total {
                Some(total) if total > 0 => format!(
                    "{}% ({}/{})",
                    (progress.downloaded.saturating_mul(100) / total).min(100),
                    snapflow::console::format_bytes(progress.downloaded),
                    snapflow::console::format_bytes(total)
                ),
                _ => snapflow::console::format_bytes(progress.downloaded),
            };
            eprint!("\r  Downloading {}: {}   ", progress.file, detail);
        }
    }

    fn finish(&self) {
        if !self.last_file.borrow().is_empty() {
            eprintln!();
        }
    }
}

fn print_install_outcome(outcome: fetch::InstallOutcome) {
    let path = outcome.path();
    match outcome {
        fetch::InstallOutcome::Installed(_) => {
            println!("Model downloaded to: {}", path.display())
        }
        fetch::InstallOutcome::AlreadyInstalled(_) => println!(
            "Model already installed, skipping download: {}",
            path.display()
        ),
    }
}

fn models_install(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let (target, force) = parse_model_operation(args, "install")?;
    let model = resolve_model(&target)?;
    match model {
        ModelRef::Ocr(spec) => install_ocr(spec, force),
        ModelRef::Translate(pair) => install_translate(pair, force),
    }
}

fn install_ocr(
    spec: &'static catalog::ModelSpec,
    force: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    if store::override_dir().is_some() {
        return Err(
            "SNAPFLOW_MODEL_DIR is set; unset it to manage models with `snapflow models`".into(),
        );
    }
    let config_path = snapflow::config::config_path()?;
    let mut config = snapflow::config::load_from(&config_path)?;
    let root = store::models_root(&config_path)?;
    let active_path = store::active_dir(&config, &config_path)?;
    let active_ready = ModelStatus::inspect(&active_path).is_ready();

    let printer = ProgressPrinter::new();
    let outcome = store::install(spec, &root, force, |progress| printer.report(progress));
    printer.finish();
    print_install_outcome(outcome?);

    if !active_ready && config.models.active != spec.name {
        let previous = config.models.active.clone();
        config.models.active = spec.name.to_string();
        match snapflow::config::save_to(&config_path, &config) {
            Ok(()) => println!("Set as active model: {}", spec.name),
            Err(error) => {
                config.models.active = previous;
                eprintln!(
                    "Warning: model installed, but failed to save active model setting: {error}"
                );
            }
        }
    }
    Ok(())
}

fn install_translate(pair: TranslatePair, force: bool) -> Result<(), Box<dyn std::error::Error>> {
    if translate_store::is_overridden() {
        return Err(format!(
            "{} is set; unset it to manage models with `snapflow models`",
            translate_store::OVERRIDE_ENV
        )
        .into());
    }
    let config_path = snapflow::config::config_path()?;
    let root = translate_store::models_root(&config_path)?;
    let printer = ProgressPrinter::new();
    let outcome = translate_store::install(&root, pair, force, |progress| printer.report(progress));
    printer.finish();
    print_install_outcome(outcome?);
    Ok(())
}

fn models_uninstall(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let (target, force) = parse_model_operation(args, "uninstall")?;
    let model = resolve_model(&target)?;
    match model {
        ModelRef::Ocr(spec) => uninstall_ocr(spec, force),
        ModelRef::Translate(pair) => uninstall_translate(pair),
    }
}

fn uninstall_ocr(
    spec: &'static catalog::ModelSpec,
    force: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    if store::override_dir().is_some() {
        return Err(
            "SNAPFLOW_MODEL_DIR is set; unset it to manage models with `snapflow models`".into(),
        );
    }
    let config_path = snapflow::config::config_path()?;
    let config = snapflow::config::load_from(&config_path)?;
    let root = store::models_root(&config_path)?;
    let active_path = store::active_dir(&config, &config_path)?;
    let removed = match store::uninstall(spec, &root, force, &active_path) {
        Ok(path) => path,
        Err(ModelError::ActiveModel(name)) => {
            return Err(format!(
                "Cannot remove active model {name}: switch to another model first, or use --force"
            )
            .into());
        }
        Err(error) => return Err(error.into()),
    };
    println!("Removed model: {}", removed.display());
    if config.models.active == spec.name {
        println!(
            "The active model still points to {}; reinstall it before using it in the console",
            spec.name
        );
    }
    Ok(())
}

fn uninstall_translate(pair: TranslatePair) -> Result<(), Box<dyn std::error::Error>> {
    if translate_store::is_overridden() {
        return Err(format!(
            "{} is set; unset it to manage models with `snapflow models`",
            translate_store::OVERRIDE_ENV
        )
        .into());
    }
    let config_path = snapflow::config::config_path()?;
    let root = translate_store::models_root(&config_path)?;
    let removed = translate_store::uninstall(&root, pair)?;
    println!("Removed model: {}", removed.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_operation_parsing_accepts_force_and_rejects_bad_input() {
        let (target, force) = parse_model_operation(
            &[
                "ocr:pp-ocrv6-small:1.0.0".to_string(),
                "--force".to_string(),
            ],
            "install",
        )
        .unwrap();
        assert_eq!(target, "ocr:pp-ocrv6-small:1.0.0");
        assert!(force);
        let (target, force) =
            parse_model_operation(&["translate:opus-mt-zh-en:1.0.0".to_string()], "uninstall")
                .unwrap();
        assert_eq!(target, "translate:opus-mt-zh-en:1.0.0");
        assert!(!force);
        assert!(parse_model_operation(&[], "install").is_err());
        assert!(
            parse_model_operation(
                &["ocr:pp-ocrv6-small:1.0.0".to_string(), "--bad".to_string()],
                "install"
            )
            .is_err()
        );
        assert!(
            parse_model_operation(
                &[
                    "ocr:pp-ocrv6-small:1.0.0".to_string(),
                    "ocr:pp-ocrv6-tiny:1.0.0".to_string()
                ],
                "install"
            )
            .is_err()
        );
    }

    #[test]
    fn unified_model_ids_parse_ocr_and_translation_with_optional_version() {
        let ocr = ModelRef::parse("ocr:pp-ocrv6-small:1.0.0").unwrap();
        assert_eq!(ocr.kind(), ModelKind::Ocr);
        assert_eq!(ocr.name(), "pp-ocrv6-small");
        assert_eq!(ocr.version(), "1.0.0");
        assert_eq!(ocr.id(), "ocr:pp-ocrv6-small:1.0.0");
        assert_eq!(
            ModelRef::parse("ocr:pp-ocrv6-tiny").unwrap().id(),
            "ocr:pp-ocrv6-tiny:1.0.0"
        );

        let translate = ModelRef::parse("translate:opus-mt-zh-en:1.0.0").unwrap();
        assert_eq!(translate.kind(), ModelKind::Translate);
        assert_eq!(translate.id(), "translate:opus-mt-zh-en:1.0.0");
        assert_eq!(
            ModelRef::parse("translate:opus-mt-en-zh").unwrap().id(),
            "translate:opus-mt-en-zh:1.0.0"
        );
        assert_eq!(
            ModelRef::parse("translate:zh-en").unwrap().id(),
            "translate:opus-mt-zh-en:1.0.0"
        );

        let ids = available_model_ids(", ");
        assert!(ids.contains("ocr:pp-ocrv6-small:1.0.0"));
        assert!(ids.contains("translate:opus-mt-en-zh:1.0.0"));
        assert!(ids.contains("translate:opus-mt-zh-en:1.0.0"));
    }

    #[test]
    fn unified_model_ids_reject_unknown_and_unprefixed_input() {
        for input in [
            "small",
            "pp-ocrv6-small",
            "en-zh",
            "ocr:",
            "ocr:unknown:1.0.0",
            "ocr:pp-ocrv6-small:9.9.9",
            "translate:opus-mt-zh-en:9.9.9",
            "translate:unknown",
            "other:model",
            "ocr:pp-ocrv6-small:1.0.0:extra",
        ] {
            assert!(
                ModelRef::parse(input).is_err(),
                "expected error for {input}"
            );
        }
    }
}
