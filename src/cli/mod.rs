//! 命令行入口与子命令分发。

mod capture_frame;
mod help;
mod launch;
mod models;
mod ocr;
mod style;

use std::fmt::Display;
use std::time::Instant;

use help::HelpTopic;

#[derive(Debug, PartialEq, Eq)]
enum Dispatch<'a> {
    Help(HelpTopic),
    Version,
    Gui { force_gpu: bool },
    Command(&'a str, &'a [String]),
}

pub(crate) fn print_error(error: &dyn Display) {
    let prefix = style::Style::stderr().error("error:");
    eprintln!("{prefix} {error}");
}

pub(crate) fn run(process_started: Instant) -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match resolve_dispatch(&args)? {
        Dispatch::Help(topic) => {
            help::print_help(topic);
            Ok(())
        }
        Dispatch::Version => {
            help::print_version();
            Ok(())
        }
        Dispatch::Gui { force_gpu } => launch::cmd_gui(process_started, force_gpu),
        Dispatch::Command(command, rest) => {
            let rest_iter = rest.iter().cloned();
            match command {
                "ocr" => ocr::cmd_ocr(ocr::parse_options(rest_iter)?),
                "bench-ocr" => ocr::cmd_bench(ocr::parse_options(rest_iter)?),
                "capture" => launch::cmd_capture(
                    process_started,
                    launch::parse_capture_options(rest_iter)?,
                ),
                "run" => {
                    launch::cmd_run(process_started, launch::parse_force_gpu(rest_iter, "run")?)
                }
                "console" => launch::cmd_console(
                    process_started,
                    launch::parse_force_gpu(rest_iter, "console")?,
                ),
                "capture-frame" => capture_frame::cmd_capture_frame(
                    capture_frame::parse_capture_frame_options(rest_iter)?,
                ),
                "models" => models::cmd_models(rest_iter),
                #[cfg(target_os = "linux")]
                "clipboard-owner" => launch::cmd_clipboard_owner(rest_iter),
                _ => unreachable!("resolve_dispatch only returns known commands"),
            }
        }
    }
}

fn is_help_flag(arg: &str) -> bool {
    matches!(arg, "-h" | "--help")
}

fn has_help_flag(args: &[String]) -> bool {
    args.iter().any(|arg| is_help_flag(arg))
}

fn resolve_help_topic(path: &[String]) -> Result<HelpTopic, Box<dyn std::error::Error>> {
    match path {
        [] => Ok(HelpTopic::Root),
        [first] => match first.as_str() {
            "help" | "-h" | "--help" => Ok(HelpTopic::Root),
            "console" => Ok(HelpTopic::Console),
            "run" => Ok(HelpTopic::Run),
            "capture" => Ok(HelpTopic::Capture),
            "ocr" => Ok(HelpTopic::Ocr),
            "bench-ocr" => Ok(HelpTopic::BenchOcr),
            "capture-frame" => Ok(HelpTopic::CaptureFrame),
            "models" => Ok(HelpTopic::Models),
            other => Err(format!("Unknown command: {other}; run --help for usage").into()),
        },
        [first, second] if first == "models" => match second.as_str() {
            "help" | "-h" | "--help" => Ok(HelpTopic::Models),
            "list" => Ok(HelpTopic::ModelsList),
            "install" => Ok(HelpTopic::ModelsInstall),
            "uninstall" => Ok(HelpTopic::ModelsUninstall),
            other => {
                Err(format!("Unknown models subcommand: {other}; run `snapflow models --help`").into())
            }
        },
        _ => Err(format!(
            "Unknown help topic: {}; run --help for usage",
            path.join(" ")
        )
        .into()),
    }
}

fn resolve_dispatch(args: &[String]) -> Result<Dispatch<'_>, Box<dyn std::error::Error>> {
    let Some((first, rest)) = args.split_first() else {
        return Ok(Dispatch::Gui { force_gpu: false });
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
        "--force-gpu" => {
            if has_help_flag(rest) {
                return Ok(Dispatch::Help(HelpTopic::Root));
            }
            launch::parse_force_gpu(rest.iter().cloned(), "snapflow")?;
            Ok(Dispatch::Gui { force_gpu: true })
        }
        "console" => {
            if has_help_flag(rest) {
                return Ok(Dispatch::Help(HelpTopic::Console));
            }
            Ok(Dispatch::Command("console", rest))
        }
        "run" => {
            if has_help_flag(rest) {
                return Ok(Dispatch::Help(HelpTopic::Run));
            }
            Ok(Dispatch::Command("run", rest))
        }
        "capture" => {
            if has_help_flag(rest) {
                return Ok(Dispatch::Help(HelpTopic::Capture));
            }
            Ok(Dispatch::Command("capture", rest))
        }
        "ocr" => {
            if has_help_flag(rest) {
                return Ok(Dispatch::Help(HelpTopic::Ocr));
            }
            Ok(Dispatch::Command("ocr", rest))
        }
        "bench-ocr" => {
            if has_help_flag(rest) {
                return Ok(Dispatch::Help(HelpTopic::BenchOcr));
            }
            Ok(Dispatch::Command("bench-ocr", rest))
        }
        "capture-frame" => {
            if has_help_flag(rest) {
                return Ok(Dispatch::Help(HelpTopic::CaptureFrame));
            }
            Ok(Dispatch::Command("capture-frame", rest))
        }
        "models" => resolve_models_dispatch(rest),
        #[cfg(target_os = "linux")]
        "clipboard-owner" => Ok(Dispatch::Command("clipboard-owner", rest)),
        other if other.starts_with('-') => {
            Err(format!("Unknown option: {other}; run --help for usage").into())
        }
        other => Err(format!("Unknown command: {other}; run --help for usage").into()),
    }
}

fn resolve_models_dispatch(rest: &[String]) -> Result<Dispatch<'_>, Box<dyn std::error::Error>> {
    let Some((subcommand, sub_rest)) = rest.split_first() else {
        return Ok(Dispatch::Command("models", rest));
    };
    match subcommand.as_str() {
        "-h" | "--help" => Ok(Dispatch::Help(HelpTopic::Models)),
        "help" => match sub_rest {
            [] => Ok(Dispatch::Help(HelpTopic::Models)),
            [topic] => resolve_help_topic(&["models".to_string(), topic.clone()]).map(Dispatch::Help),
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
    fn dispatches_version_and_gui_flags() {
        let empty = to_args(&[]);
        assert_eq!(
            resolve_dispatch(&empty).unwrap(),
            Dispatch::Gui { force_gpu: false }
        );

        let gpu = to_args(&["--force-gpu"]);
        assert_eq!(
            resolve_dispatch(&gpu).unwrap(),
            Dispatch::Gui { force_gpu: true }
        );

        for flag in ["-v", "--version"] {
            let args = to_args(&[flag]);
            assert_eq!(resolve_dispatch(&args).unwrap(), Dispatch::Version);
        }

        let bad_version = to_args(&["-v", "extra"]);
        assert!(resolve_dispatch(&bad_version).is_err());
    }

    #[test]
    fn dispatches_root_and_subcommand_help() {
        let cases: &[(&[&str], HelpTopic)] = &[
            (&["-h"], HelpTopic::Root),
            (&["--help"], HelpTopic::Root),
            (&["help"], HelpTopic::Root),
            (&["--force-gpu", "--help"], HelpTopic::Root),
            (&["console", "--help"], HelpTopic::Console),
            (&["help", "console"], HelpTopic::Console),
            (&["run", "-h"], HelpTopic::Run),
            (&["capture", "--help"], HelpTopic::Capture),
            (&["ocr", "-h"], HelpTopic::Ocr),
            (&["help", "ocr"], HelpTopic::Ocr),
            (&["bench-ocr", "--help"], HelpTopic::BenchOcr),
            (&["capture-frame", "-h"], HelpTopic::CaptureFrame),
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

        for (raw, expected) in cases {
            let args = to_args(raw);
            assert_eq!(
                resolve_dispatch(&args).unwrap(),
                Dispatch::Help(*expected),
                "unexpected dispatch for {raw:?}"
            );
        }
    }

    #[test]
    fn rejects_unknown_commands_options_and_help_topics() {
        for raw in [
            &["--unknown"][..],
            &["unknown"][..],
            &["unknown", "--help"][..],
            &["help", "unknown"][..],
            &["help", "models", "unknown"][..],
            &["models", "help", "unknown"][..],
        ] {
            let args = to_args(raw);
            assert!(resolve_dispatch(&args).is_err(), "expected error for {raw:?}");
        }
    }
}
