//! 模型管理命令：list、install、uninstall。

use snapflow::console::ModelStatus;
use snapflow::model::{ModelDir, ModelError, catalog, fetch, store};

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
        if json {
            entries.push(serde_json::json!({
                "tier": tier,
                "name": name,
                "version": version,
                "path": path.display().to_string(),
                "installed": installed,
                "active": true,
                "status": status.summary_en(),
            }));
        } else {
            println!(
                "Set by SNAPFLOW_MODEL_DIR; only this directory is loaded: {}",
                path.display()
            );
            println!(
                "* {name} {version}  {}  {}",
                status.summary_en(),
                path.display()
            );
        }
        if json {
            let value = serde_json::json!({
                "root": inventory.root.display().to_string(),
                "overridden": true,
                "active": inventory.active_name,
                "models": entries,
            });
            println!("{}", serde_json::to_string_pretty(&value)?);
        }
        return Ok(());
    }

    if !json {
        println!("Models directory: {}", inventory.root.display());
    }
    for slot in &inventory.slots {
        let path = &slot.path;
        let installed = slot.installed;
        let status = if installed {
            ModelStatus::inspect(path).summary_en()
        } else {
            "not installed".to_string()
        };
        if json {
            entries.push(serde_json::json!({
                "tier": slot.spec.tier,
                "name": slot.spec.name,
                "version": slot.spec.version,
                "path": path.display().to_string(),
                "installed": installed,
                "active": slot.active,
                "status": status,
            }));
        } else {
            let marker = if slot.active { "*" } else { " " };
            println!(
                "{marker} {:<16} {:<7} {}  {}",
                slot.spec.name,
                slot.spec.version,
                status,
                path.display()
            );
        }
    }
    if json {
        let value = serde_json::json!({
            "root": inventory.root.display().to_string(),
            "overridden": false,
            "active": inventory.active_name,
            "models": entries,
        });
        println!("{}", serde_json::to_string_pretty(&value)?);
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
                    return Err(format!("models {command} accepts one model name").into());
                }
                target = Some(other.to_string());
            }
        }
    }
    let target = target.ok_or_else(|| format!("models {command} requires a model name"))?;
    Ok((target, force))
}

pub(super) fn model_tiers(separator: &str) -> String {
    catalog::ALL
        .iter()
        .map(|spec| spec.tier)
        .collect::<Vec<_>>()
        .join(separator)
}

fn models_install(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let (target, force) = parse_model_operation(args, "install")?;
    let spec = catalog::resolve(&target)
        .ok_or_else(|| format!("Unknown model: {target}; available: {}", model_tiers(", ")))?;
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

    let last_file = std::cell::RefCell::new(String::new());
    let last_bucket = std::cell::Cell::new(u64::MAX);
    let outcome = store::install(spec, &root, force, |progress| {
        let percent_bucket = match progress.total {
            Some(total) if total > 0 => progress.downloaded.saturating_mul(20) / total,
            _ => 0,
        };
        let changed = *last_file.borrow() != progress.file
            || last_bucket.get() != percent_bucket
            || progress.downloaded == 0
            || progress.total == Some(progress.downloaded);
        if changed {
            *last_file.borrow_mut() = progress.file.clone();
            last_bucket.set(percent_bucket);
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
    });
    let printed_progress = !last_file.borrow().is_empty();
    if printed_progress {
        eprintln!();
    }
    let outcome = outcome?;
    let path = outcome.path().to_path_buf();
    match &outcome {
        fetch::InstallOutcome::Installed(_) => println!("Model downloaded to: {}", path.display()),
        fetch::InstallOutcome::AlreadyInstalled(_) => {
            println!(
                "Model already installed, skipping download: {}",
                path.display()
            )
        }
    }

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

fn models_uninstall(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let (target, force) = parse_model_operation(args, "uninstall")?;
    let spec = catalog::resolve(&target)
        .ok_or_else(|| format!("Unknown model: {target}; available: {}", model_tiers(", ")))?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_operation_parsing_accepts_force_and_rejects_bad_input() {
        let (target, force) =
            parse_model_operation(&["small".to_string(), "--force".to_string()], "install")
                .unwrap();
        assert_eq!(target, "small");
        assert!(force);
        let (target, force) =
            parse_model_operation(&["pp-ocrv6-tiny".to_string()], "uninstall").unwrap();
        assert_eq!(target, "pp-ocrv6-tiny");
        assert!(!force);
        assert!(parse_model_operation(&[], "install").is_err());
        assert!(
            parse_model_operation(&["small".to_string(), "--bad".to_string()], "install").is_err()
        );
        assert!(
            parse_model_operation(&["small".to_string(), "tiny".to_string()], "install").is_err()
        );
    }
}
