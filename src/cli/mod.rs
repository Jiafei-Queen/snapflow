//! 命令行入口与子命令分发。

mod help;
#[cfg(feature = "desktop")]
mod launch;
mod models;
mod ocr;
mod style;
mod translate;

use std::fmt::Display;
use std::io::Write as _;
use std::time::Instant;

use help::HelpTopic;
use snapflow::ocr::OcrDeviceOverride;

#[cfg(feature = "desktop")]
const DESKTOP_LAUNCH_ENV: &str = "SNAPFLOW_DESKTOP_LAUNCH";

#[derive(Debug, PartialEq, Eq)]
enum Dispatch<'a> {
    Help(HelpTopic),
    MissingSubcommand {
        topic: HelpTopic,
        command: &'static str,
    },
    Version,
    #[cfg(feature = "desktop")]
    DesktopStart {
        ocr_device: OcrDeviceOverride,
    },
    Command(&'a str, &'a [String]),
}

pub(super) fn resolve_ocr_use_gpu(
    device: OcrDeviceOverride,
) -> Result<bool, Box<dyn std::error::Error>> {
    match device {
        OcrDeviceOverride::ForceGpu => Ok(true),
        OcrDeviceOverride::ForceCpu => Ok(false),
        OcrDeviceOverride::Config => match snapflow::config::load() {
            Ok(config) => Ok(config.general.ocr_use_gpu),
            Err(snapflow::config::ConfigError::NoConfigDir) => Ok(false),
            Err(error) => Err(error.into()),
        },
    }
}

pub(crate) fn print_error(error: &dyn Display) {
    let prefix = style::Style::stderr().error("error:");
    eprintln!("{prefix} {error}");
}

pub(crate) fn run(process_started: Instant) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(not(feature = "desktop"))]
    let _ = process_started;
    let args: Vec<String> = std::env::args().skip(1).collect();
    match resolve_dispatch(&args, desktop_launch_env_enabled())? {
        Dispatch::Help(topic) => {
            help::print_help(topic);
            Ok(())
        }
        Dispatch::MissingSubcommand { topic, command } => {
            help::print_help(topic);
            println!();
            let _ = std::io::stdout().flush();
            Err(format!("{command} requires a subcommand").into())
        }
        Dispatch::Version => {
            help::print_version();
            Ok(())
        }
        #[cfg(feature = "desktop")]
        Dispatch::DesktopStart { ocr_device } => {
            snapflow::platform::fatal_alert::mark_desktop_launch(
                snapflow::platform::fatal_alert::DesktopLaunchMode::Start,
            );
            launch::cmd_start(process_started, ocr_device)
        }
        Dispatch::Command(command, rest) => {
            let rest_iter = rest.iter().cloned();
            match command {
                #[cfg(feature = "desktop")]
                "desktop start" => {
                    let ocr_device = launch::parse_ocr_device_override(rest_iter, "desktop start")?;
                    snapflow::platform::fatal_alert::mark_desktop_launch(
                        snapflow::platform::fatal_alert::DesktopLaunchMode::Start,
                    );
                    launch::cmd_start(process_started, ocr_device)
                }
                #[cfg(feature = "desktop")]
                "desktop console" => {
                    let ocr_device =
                        launch::parse_ocr_device_override(rest_iter, "desktop console")?;
                    snapflow::platform::fatal_alert::mark_desktop_launch(
                        snapflow::platform::fatal_alert::DesktopLaunchMode::Console,
                    );
                    launch::cmd_console(process_started, ocr_device)
                }
                #[cfg(feature = "desktop")]
                "desktop background" => {
                    let ocr_device =
                        launch::parse_ocr_device_override(rest_iter, "desktop background")?;
                    snapflow::platform::fatal_alert::mark_desktop_launch(
                        snapflow::platform::fatal_alert::DesktopLaunchMode::Background,
                    );
                    launch::cmd_background(process_started, ocr_device)
                }
                #[cfg(feature = "desktop")]
                "desktop stop" => {
                    launch::parse_no_args(rest_iter, "desktop stop")?;
                    launch::cmd_stop()
                }
                #[cfg(feature = "desktop")]
                "desktop capture" => {
                    let options = launch::parse_capture_options(rest_iter)?;
                    snapflow::platform::fatal_alert::mark_desktop_launch(
                        snapflow::platform::fatal_alert::DesktopLaunchMode::Capture,
                    );
                    launch::cmd_capture(process_started, options)
                }
                "ocr" => ocr::cmd_ocr(ocr::parse_options(rest_iter)?),
                "translate" => translate::cmd_translate(translate::parse_options(rest_iter)?),
                "models" => models::cmd_models(rest_iter),
                #[cfg(all(feature = "desktop", target_os = "linux"))]
                "clipboard-owner" => launch::cmd_clipboard_owner(rest_iter),
                _ => unreachable!("resolve_dispatch only returns known commands"),
            }
        }
    }
}

#[cfg(feature = "desktop")]
fn desktop_launch_env_enabled() -> bool {
    parse_truthy_env(std::env::var(DESKTOP_LAUNCH_ENV).ok().as_deref())
}

#[cfg(not(feature = "desktop"))]
fn desktop_launch_env_enabled() -> bool {
    false
}

#[cfg(feature = "desktop")]
fn parse_truthy_env(value: Option<&str>) -> bool {
    matches!(
        value.map(str::trim),
        Some(v) if v == "1" || v.eq_ignore_ascii_case("true")
    )
}

fn is_help_flag(arg: &str) -> bool {
    matches!(arg, "-h" | "--help")
}

fn has_help_flag(args: &[String]) -> bool {
    args.iter()
        .take_while(|arg| arg.as_str() != "--")
        .any(|arg| is_help_flag(arg))
}

fn resolve_help_topic(path: &[String]) -> Result<HelpTopic, Box<dyn std::error::Error>> {
    match path {
        [] => Ok(HelpTopic::Root),
        [first] => match first.as_str() {
            "help" | "-h" | "--help" => Ok(HelpTopic::Root),
            #[cfg(feature = "desktop")]
            "desktop" => Ok(HelpTopic::Desktop),
            "ocr" => Ok(HelpTopic::Ocr),
            "translate" => Ok(HelpTopic::Translate),
            "models" => Ok(HelpTopic::Models),
            other => Err(format!("Unknown command: {other}; run --help for usage").into()),
        },
        #[cfg(feature = "desktop")]
        [first, second] if first == "desktop" => match second.as_str() {
            "help" | "-h" | "--help" => Ok(HelpTopic::Desktop),
            "start" => Ok(HelpTopic::DesktopStart),
            "console" => Ok(HelpTopic::DesktopConsole),
            "background" => Ok(HelpTopic::DesktopBackground),
            "stop" => Ok(HelpTopic::DesktopStop),
            "capture" => Ok(HelpTopic::DesktopCapture),
            other => Err(format!(
                "Unknown desktop subcommand: {other}; run `snapflow desktop --help`"
            )
            .into()),
        },
        [first, second] if first == "models" => match second.as_str() {
            "help" | "-h" | "--help" => Ok(HelpTopic::Models),
            "list" => Ok(HelpTopic::ModelsList),
            "install" => Ok(HelpTopic::ModelsInstall),
            "uninstall" => Ok(HelpTopic::ModelsUninstall),
            other => Err(format!(
                "Unknown models subcommand: {other}; run `snapflow models --help`"
            )
            .into()),
        },
        _ => Err(format!(
            "Unknown help topic: {}; run --help for usage",
            path.join(" ")
        )
        .into()),
    }
}

fn resolve_dispatch(
    args: &[String],
    desktop_launch_env: bool,
) -> Result<Dispatch<'_>, Box<dyn std::error::Error>> {
    #[cfg(not(feature = "desktop"))]
    let _ = desktop_launch_env;
    let Some((first, rest)) = args.split_first() else {
        #[cfg(feature = "desktop")]
        if desktop_launch_env {
            return Ok(Dispatch::DesktopStart {
                ocr_device: OcrDeviceOverride::Config,
            });
        }
        return Ok(Dispatch::MissingSubcommand {
            topic: HelpTopic::Root,
            command: "snapflow",
        });
    };

    match first.as_str() {
        "-h" | "--help" => Ok(Dispatch::Help(HelpTopic::Root)),
        "help" => Ok(Dispatch::Help(resolve_help_topic(rest)?)),
        "-v" | "--version" => {
            if has_help_flag(rest) {
                return Ok(Dispatch::Help(HelpTopic::Root));
            }
            if let Some(extra) = rest.first() {
                return Err(format!("{first} does not accept arguments: {extra}").into());
            }
            Ok(Dispatch::Version)
        }
        #[cfg(feature = "desktop")]
        "desktop" => resolve_desktop_dispatch(rest),
        "ocr" => {
            if has_help_flag(rest) {
                return Ok(Dispatch::Help(HelpTopic::Ocr));
            }
            Ok(Dispatch::Command("ocr", rest))
        }
        "translate" => {
            if has_help_flag(rest) {
                return Ok(Dispatch::Help(HelpTopic::Translate));
            }
            Ok(Dispatch::Command("translate", rest))
        }
        "models" => resolve_models_dispatch(rest),
        #[cfg(all(feature = "desktop", target_os = "linux"))]
        "clipboard-owner" => Ok(Dispatch::Command("clipboard-owner", rest)),
        other if other.starts_with('-') => {
            Err(format!("Unknown option: {other}; run --help for usage").into())
        }
        other => Err(format!("Unknown command: {other}; run --help for usage").into()),
    }
}

#[cfg(feature = "desktop")]
fn resolve_desktop_dispatch(rest: &[String]) -> Result<Dispatch<'_>, Box<dyn std::error::Error>> {
    let Some((subcommand, sub_rest)) = rest.split_first() else {
        return Ok(Dispatch::MissingSubcommand {
            topic: HelpTopic::Desktop,
            command: "desktop",
        });
    };
    match subcommand.as_str() {
        "-h" | "--help" => Ok(Dispatch::Help(HelpTopic::Desktop)),
        "help" => match sub_rest {
            [] => Ok(Dispatch::Help(HelpTopic::Desktop)),
            [topic] => {
                resolve_help_topic(&["desktop".to_string(), topic.clone()]).map(Dispatch::Help)
            }
            _ => Err(format!(
                "Unknown desktop help topic: {}; run `snapflow desktop --help`",
                sub_rest.join(" ")
            )
            .into()),
        },
        "start" if has_help_flag(sub_rest) => Ok(Dispatch::Help(HelpTopic::DesktopStart)),
        "start" => Ok(Dispatch::Command("desktop start", sub_rest)),
        "console" if has_help_flag(sub_rest) => Ok(Dispatch::Help(HelpTopic::DesktopConsole)),
        "console" => Ok(Dispatch::Command("desktop console", sub_rest)),
        "background" if has_help_flag(sub_rest) => Ok(Dispatch::Help(HelpTopic::DesktopBackground)),
        "background" => Ok(Dispatch::Command("desktop background", sub_rest)),
        "stop" if has_help_flag(sub_rest) => Ok(Dispatch::Help(HelpTopic::DesktopStop)),
        "stop" => Ok(Dispatch::Command("desktop stop", sub_rest)),
        "capture" if has_help_flag(sub_rest) => Ok(Dispatch::Help(HelpTopic::DesktopCapture)),
        "capture" => Ok(Dispatch::Command("desktop capture", sub_rest)),
        other => Err(
            format!("Unknown desktop subcommand: {other}; run `snapflow desktop --help`").into(),
        ),
    }
}

fn resolve_models_dispatch(rest: &[String]) -> Result<Dispatch<'_>, Box<dyn std::error::Error>> {
    let Some((subcommand, sub_rest)) = rest.split_first() else {
        return Ok(Dispatch::MissingSubcommand {
            topic: HelpTopic::Models,
            command: "models",
        });
    };
    match subcommand.as_str() {
        "-h" | "--help" => Ok(Dispatch::Help(HelpTopic::Models)),
        "help" => match sub_rest {
            [] => Ok(Dispatch::Help(HelpTopic::Models)),
            [topic] => {
                resolve_help_topic(&["models".to_string(), topic.clone()]).map(Dispatch::Help)
            }
            _ => Err(format!(
                "Unknown models help topic: {}; run `snapflow models --help`",
                sub_rest.join(" ")
            )
            .into()),
        },
        "list" if has_help_flag(sub_rest) => Ok(Dispatch::Help(HelpTopic::ModelsList)),
        "install" if has_help_flag(sub_rest) => Ok(Dispatch::Help(HelpTopic::ModelsInstall)),
        "uninstall" if has_help_flag(sub_rest) => Ok(Dispatch::Help(HelpTopic::ModelsUninstall)),
        _ => Ok(Dispatch::Command("models", rest)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    #[test]
    fn missing_subcommands_show_help_and_desktop_env_only_applies_without_args() {
        let empty = to_args(&[]);
        assert_eq!(
            resolve_dispatch(&empty, false).unwrap(),
            Dispatch::MissingSubcommand {
                topic: HelpTopic::Root,
                command: "snapflow",
            }
        );
        #[cfg(feature = "desktop")]
        {
            assert_eq!(
                resolve_dispatch(&empty, true).unwrap(),
                Dispatch::DesktopStart {
                    ocr_device: OcrDeviceOverride::Config,
                }
            );

            let desktop = to_args(&["desktop"]);
            assert_eq!(
                resolve_dispatch(&desktop, true).unwrap(),
                Dispatch::MissingSubcommand {
                    topic: HelpTopic::Desktop,
                    command: "desktop",
                }
            );
        }
        #[cfg(not(feature = "desktop"))]
        assert_eq!(
            resolve_dispatch(&empty, true).unwrap(),
            Dispatch::MissingSubcommand {
                topic: HelpTopic::Root,
                command: "snapflow",
            }
        );

        let models = to_args(&["models"]);
        assert_eq!(
            resolve_dispatch(&models, true).unwrap(),
            Dispatch::MissingSubcommand {
                topic: HelpTopic::Models,
                command: "models",
            }
        );

        let version = to_args(&["--version"]);
        assert_eq!(resolve_dispatch(&version, true).unwrap(), Dispatch::Version);

        let help = to_args(&["--help"]);
        assert_eq!(
            resolve_dispatch(&help, true).unwrap(),
            Dispatch::Help(HelpTopic::Root)
        );
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn parses_desktop_launch_env_values() {
        assert!(parse_truthy_env(Some("1")));
        assert!(parse_truthy_env(Some("true")));
        assert!(parse_truthy_env(Some("TRUE")));
        assert!(parse_truthy_env(Some(" 1 ")));
        assert!(!parse_truthy_env(None));
        assert!(!parse_truthy_env(Some("")));
        assert!(!parse_truthy_env(Some("0")));
        assert!(!parse_truthy_env(Some("false")));
    }

    #[test]
    fn dispatches_version_and_subcommands() {
        for flag in ["-v", "--version"] {
            let args = to_args(&[flag]);
            assert_eq!(resolve_dispatch(&args, false).unwrap(), Dispatch::Version);
        }

        let bad_version = to_args(&["-v", "extra"]);
        assert!(resolve_dispatch(&bad_version, false).is_err());

        for (raw, expected) in [(&["ocr"][..], "ocr"), (&["translate"][..], "translate")] {
            let args = to_args(raw);
            assert_eq!(
                resolve_dispatch(&args, false).unwrap(),
                Dispatch::Command(expected, &[])
            );
        }

        let after_double_dash = to_args(&["translate", "--", "-h"]);
        assert_eq!(
            resolve_dispatch(&after_double_dash, false).unwrap(),
            Dispatch::Command("translate", &after_double_dash[1..])
        );

        #[cfg(feature = "desktop")]
        for (raw, expected) in [
            (&["desktop", "start"][..], "desktop start"),
            (&["desktop", "console"][..], "desktop console"),
            (&["desktop", "background"][..], "desktop background"),
            (&["desktop", "stop"][..], "desktop stop"),
            (&["desktop", "capture"][..], "desktop capture"),
        ] {
            let args = to_args(raw);
            assert_eq!(
                resolve_dispatch(&args, false).unwrap(),
                Dispatch::Command(expected, &[])
            );
        }

        #[cfg(not(feature = "desktop"))]
        for raw in [
            &["desktop"][..],
            &["desktop", "start"][..],
            &["desktop", "capture"][..],
            &["capture"][..],
        ] {
            let args = to_args(raw);
            assert!(resolve_dispatch(&args, false).is_err());
        }
    }

    #[test]
    fn dispatches_root_and_subcommand_help() {
        #[allow(unused_mut)]
        let mut cases: Vec<(&[&str], HelpTopic)> = vec![
            (&["-h"], HelpTopic::Root),
            (&["--help"], HelpTopic::Root),
            (&["help"], HelpTopic::Root),
            (&["ocr", "-h"], HelpTopic::Ocr),
            (&["help", "ocr"], HelpTopic::Ocr),
            (&["translate", "-h"], HelpTopic::Translate),
            (&["translate", "--help"], HelpTopic::Translate),
            (&["help", "translate"], HelpTopic::Translate),
            (&["models", "--help"], HelpTopic::Models),
            (&["models", "help"], HelpTopic::Models),
            (&["help", "models"], HelpTopic::Models),
            (&["models", "list", "-h"], HelpTopic::ModelsList),
            (&["models", "help", "list"], HelpTopic::ModelsList),
            (&["help", "models", "list"], HelpTopic::ModelsList),
            (&["models", "install", "--help"], HelpTopic::ModelsInstall),
            (&["models", "uninstall", "-h"], HelpTopic::ModelsUninstall),
            (&["help", "models", "uninstall"], HelpTopic::ModelsUninstall),
        ];

        #[cfg(feature = "desktop")]
        cases.extend([
            (&["desktop", "--help"][..], HelpTopic::Desktop),
            (&["desktop", "help"][..], HelpTopic::Desktop),
            (&["help", "desktop"][..], HelpTopic::Desktop),
            (&["desktop", "start", "-h"][..], HelpTopic::DesktopStart),
            (&["desktop", "help", "start"][..], HelpTopic::DesktopStart),
            (&["help", "desktop", "start"][..], HelpTopic::DesktopStart),
            (
                &["desktop", "console", "--help"][..],
                HelpTopic::DesktopConsole,
            ),
            (
                &["desktop", "background", "-h"][..],
                HelpTopic::DesktopBackground,
            ),
            (&["desktop", "stop", "--help"][..], HelpTopic::DesktopStop),
            (&["help", "desktop", "stop"][..], HelpTopic::DesktopStop),
            (
                &["desktop", "capture", "--help"][..],
                HelpTopic::DesktopCapture,
            ),
            (
                &["desktop", "help", "capture"][..],
                HelpTopic::DesktopCapture,
            ),
            (
                &["help", "desktop", "capture"][..],
                HelpTopic::DesktopCapture,
            ),
        ]);

        for (raw, expected) in cases {
            let args = to_args(raw);
            assert_eq!(
                resolve_dispatch(&args, false).unwrap(),
                Dispatch::Help(expected),
                "unexpected dispatch for {raw:?}"
            );
        }
    }

    #[test]
    fn rejects_removed_and_unknown_commands_options_and_help_topics() {
        for raw in [
            &["--force-gpu"][..],
            &["--force-cpu"][..],
            &["--unknown"][..],
            &["console"][..],
            &["run"][..],
            &["capture"][..],
            &["capture", "--help"][..],
            &["help", "capture"][..],
            &["capture-frame"][..],
            &["bench-ocr"][..],
            &["desktop", "bg"][..],
            &["desktop", "unknown"][..],
            &["unknown"][..],
            &["unknown", "--help"][..],
            &["help", "run"][..],
            &["help", "desktop", "bg"][..],
            &["help", "models", "unknown"][..],
            &["models", "help", "unknown"][..],
        ] {
            let args = to_args(raw);
            assert!(
                resolve_dispatch(&args, false).is_err(),
                "expected error for {raw:?}"
            );
        }
    }
}
