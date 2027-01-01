//! `--help` 与 `--version` 输出。

use std::fmt::Write as _;

use super::style::Style;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const BANNER: &str = include_str!("../../banner.txt");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HelpTopic {
    Root,
    #[cfg(feature = "desktop")]
    Desktop,
    #[cfg(feature = "desktop")]
    DesktopStart,
    #[cfg(feature = "desktop")]
    DesktopConsole,
    #[cfg(feature = "desktop")]
    DesktopBackground,
    #[cfg(feature = "desktop")]
    DesktopStop,
    #[cfg(feature = "desktop")]
    DesktopCapture,
    Ocr,
    Translate,
    Models,
    ModelsList,
    ModelsInstall,
    ModelsUninstall,
}

struct Row {
    styled: String,
    width: usize,
    description: String,
}

struct OptionSpec {
    short: Option<&'static str>,
    long: &'static str,
    value: Option<&'static str>,
    description: &'static str,
}

impl OptionSpec {
    const fn flag(long: &'static str, description: &'static str) -> Self {
        Self {
            short: None,
            long,
            value: None,
            description,
        }
    }

    const fn short_flag(
        short: &'static str,
        long: &'static str,
        description: &'static str,
    ) -> Self {
        Self {
            short: Some(short),
            long,
            value: None,
            description,
        }
    }

    const fn value_opt(long: &'static str, value: &'static str, description: &'static str) -> Self {
        Self {
            short: None,
            long,
            value: Some(value),
            description,
        }
    }

    const fn short_value_opt(
        short: &'static str,
        long: &'static str,
        value: &'static str,
        description: &'static str,
    ) -> Self {
        Self {
            short: Some(short),
            long,
            value: Some(value),
            description,
        }
    }
}

const OPT_HELP: OptionSpec = OptionSpec::short_flag("-h", "--help", "Print help");
const OPT_VERSION: OptionSpec = OptionSpec::short_flag("-v", "--version", "Print version");
const OPT_FORCE_GPU: OptionSpec = OptionSpec::flag(
    "--force-gpu",
    "Force GPU OCR execution provider (CoreML on macOS, DirectML/WebGPU via Cargo features)",
);
const OPT_FORCE_CPU: OptionSpec = OptionSpec::flag(
    "--force-cpu",
    "Force CPU OCR execution provider (overrides [general] ocr_use_gpu)",
);

pub(super) fn render_version(style: Style) -> String {
    let mut out = String::new();
    write_brand_header(&mut out, style);
    out
}

pub(super) fn print_version() {
    print!("{}", render_version(Style::stdout()));
}

pub(super) fn print_help(topic: HelpTopic) {
    print!("{}", render_help(topic, Style::stdout()));
}

pub(super) fn render_help(topic: HelpTopic, style: Style) -> String {
    let mut out = String::new();
    match topic {
        HelpTopic::Root => render_root(&mut out, style),
        #[cfg(feature = "desktop")]
        HelpTopic::Desktop => render_desktop(&mut out, style),
        #[cfg(feature = "desktop")]
        HelpTopic::DesktopStart => render_simple(
            &mut out,
            style,
            "Start the desktop app (opens console or stays in tray per settings)",
            "snapflow desktop start",
            "[OPTIONS]",
            &[],
            &[OPT_FORCE_GPU, OPT_FORCE_CPU, OPT_HELP],
        ),
        #[cfg(feature = "desktop")]
        HelpTopic::DesktopConsole => render_simple(
            &mut out,
            style,
            "Open the console (starts the app if not running)",
            "snapflow desktop console",
            "[OPTIONS]",
            &[],
            &[OPT_FORCE_GPU, OPT_FORCE_CPU, OPT_HELP],
        ),
        #[cfg(feature = "desktop")]
        HelpTopic::DesktopBackground => render_simple(
            &mut out,
            style,
            "Run in the background and listen for global hotkeys",
            "snapflow desktop background",
            "[OPTIONS]",
            &[],
            &[OPT_FORCE_GPU, OPT_FORCE_CPU, OPT_HELP],
        ),
        #[cfg(feature = "desktop")]
        HelpTopic::DesktopStop => render_simple(
            &mut out,
            style,
            "Stop the running desktop instance",
            "snapflow desktop stop",
            "[OPTIONS]",
            &[],
            &[OPT_HELP],
        ),
        #[cfg(feature = "desktop")]
        HelpTopic::DesktopCapture => render_simple(
            &mut out,
            style,
            "Trigger interactive screen capture via running instance or one-shot mode",
            "snapflow desktop capture",
            "[OPTIONS]",
            &[],
            &[
                OptionSpec::value_opt(
                    "--action",
                    "<ACTION>",
                    "Capture action: clipboard (default) or translate",
                ),
                OptionSpec::value_opt("--display", "<TARGET>", "Target display name or ID"),
                OPT_FORCE_GPU,
                OPT_FORCE_CPU,
                OPT_HELP,
            ],
        ),
        HelpTopic::Ocr => render_simple(
            &mut out,
            style,
            "Run OCR on one or more image files",
            "snapflow ocr",
            "[OPTIONS] <IMAGE>...",
            &[("<IMAGE>...", "Image file paths to recognize")],
            &[
                OptionSpec::value_opt("--model", "<DIR>", "Path to a specific OCR model directory"),
                OptionSpec::flag("--json", "Output results as JSON"),
                OptionSpec::flag("--no-verify", "Skip model file hash verification"),
                OptionSpec::value_opt("--threads", "<N>", "Number of inference threads"),
                OPT_FORCE_GPU,
                OPT_FORCE_CPU,
                OPT_HELP,
            ],
        ),
        HelpTopic::Translate => render_simple(
            &mut out,
            style,
            "Translate text or images from files or stdin",
            "snapflow translate",
            "[OPTIONS] [INPUT]...",
            &[(
                "[INPUT]...",
                "Input file paths, or `-` for stdin (defaults to stdin)",
            )],
            &[
                OptionSpec::flag("--text", "Treat input as UTF-8 text (default)"),
                OptionSpec::flag("--image", "Run OCR on input images before translating"),
                OptionSpec::value_opt(
                    "--from",
                    "<LANG>",
                    "Source language: auto (default), zh, or en",
                ),
                OptionSpec::value_opt(
                    "--to",
                    "<LANG>",
                    "Target language: zh or en (defaults to config or opposite of --from)",
                ),
                OptionSpec::short_value_opt(
                    "-o",
                    "--output",
                    "<FILE>",
                    "Write output to a file instead of stdout (`-` for stdout)",
                ),
                OptionSpec::flag("--json", "Output results as JSON"),
                OptionSpec::value_opt(
                    "--model",
                    "<DIR>",
                    "Path to translation models root directory",
                ),
                OptionSpec::value_opt(
                    "--ocr-model",
                    "<DIR>",
                    "Path to a specific OCR model directory (with --image)",
                ),
                OptionSpec::flag("--no-verify", "Skip model file hash verification"),
                OptionSpec::value_opt("--threads", "<N>", "Number of inference threads"),
                OptionSpec::flag(
                    "--force-gpu",
                    "Force GPU execution provider for OCR (with --image)",
                ),
                OptionSpec::flag(
                    "--force-cpu",
                    "Force CPU execution provider for OCR (with --image)",
                ),
                OPT_HELP,
            ],
        ),
        HelpTopic::Models => render_models(&mut out, style),
        HelpTopic::ModelsList => render_simple(
            &mut out,
            style,
            "List available and installed models",
            "snapflow models list",
            "[OPTIONS]",
            &[],
            &[
                OptionSpec::flag("--json", "Output model inventory as JSON"),
                OPT_HELP,
            ],
        ),
        HelpTopic::ModelsInstall => render_simple(
            &mut out,
            style,
            "Download and install a model",
            "snapflow models install",
            "[OPTIONS] <MODEL_ID>",
            &[(
                "<MODEL_ID>",
                "Model ID as <type>:<name>[:<version>] (e.g. ocr:pp-ocrv6-small:1.0.0)",
            )],
            &[
                OptionSpec::flag("--force", "Re-download and overwrite if already installed"),
                OPT_HELP,
            ],
        ),
        HelpTopic::ModelsUninstall => render_simple(
            &mut out,
            style,
            "Remove an installed model",
            "snapflow models uninstall",
            "[OPTIONS] <MODEL_ID>",
            &[(
                "<MODEL_ID>",
                "Model ID as <type>:<name>[:<version>] (e.g. ocr:pp-ocrv6-small:1.0.0)",
            )],
            &[
                OptionSpec::flag("--force", "Allow removing the currently active OCR model"),
                OPT_HELP,
            ],
        ),
    }
    out
}

fn write_brand_header(out: &mut String, style: Style) {
    for line in BANNER.trim_end_matches(['\r', '\n']).lines() {
        let _ = writeln!(out, "{}", style.banner(line.trim_end()));
    }
    let _ = writeln!(out);
    #[cfg(feature = "desktop")]
    let version_tag = format!("(v{VERSION})");
    #[cfg(not(feature = "desktop"))]
    let version_tag = format!("(v{VERSION}, cli)");
    let _ = writeln!(
        out,
        "{}    {}",
        style.bold(":: SnapFlow ::"),
        style.dim(&version_tag)
    );
    #[cfg(feature = "desktop")]
    let _ = writeln!(out, "— Screenshot OCR and local translation tool");
    #[cfg(not(feature = "desktop"))]
    let _ = writeln!(out, "— Headless OCR and local translation CLI");
}

fn render_root(out: &mut String, style: Style) {
    write_brand_header(out, style);
    let _ = writeln!(out);
    write_usage(out, style, "snapflow", "[OPTIONS] <COMMAND>");

    let commands: &[(&str, &str)] = &[
        #[cfg(feature = "desktop")]
        (
            "desktop",
            "Manage the desktop app (start, console, background, stop, capture)",
        ),
        ("ocr", "Run OCR on one or more image files"),
        ("translate", "Translate text or images from files or stdin"),
        ("models", "Manage OCR and translation models"),
    ];
    write_commands(out, style, commands);
    write_options(out, style, &[OPT_HELP, OPT_VERSION]);
    write_hint(out, style, "snapflow <command> --help");
}

#[cfg(feature = "desktop")]
fn render_desktop(out: &mut String, style: Style) {
    let _ = writeln!(out, "Manage the desktop app");
    let _ = writeln!(out);
    write_usage(out, style, "snapflow desktop", "<COMMAND>");

    let commands = [
        (
            "start",
            "Start the desktop app (opens console per settings)",
        ),
        (
            "console",
            "Open the console (starts the app if not running)",
        ),
        (
            "background",
            "Run in the background and listen for global hotkeys",
        ),
        ("stop", "Stop the running desktop instance"),
        ("capture", "Trigger interactive screen capture"),
    ];
    write_commands(out, style, &commands);
    write_options(out, style, &[OPT_HELP]);
    write_hint(out, style, "snapflow desktop <command> --help");
}

fn render_models(out: &mut String, style: Style) {
    let _ = writeln!(out, "Manage OCR and translation models");
    let _ = writeln!(out);
    write_usage(out, style, "snapflow models", "<COMMAND>");

    let commands = [
        ("list", "List available and installed models"),
        ("install", "Download and install a model"),
        ("uninstall", "Remove an installed model"),
    ];
    write_commands(out, style, &commands);
    write_options(out, style, &[OPT_HELP]);
    write_hint(out, style, "snapflow models <command> --help");
}

fn render_simple(
    out: &mut String,
    style: Style,
    summary: &str,
    command: &str,
    usage_args: &str,
    arguments: &[(&str, &str)],
    options: &[OptionSpec],
) {
    let _ = writeln!(out, "{summary}");
    let _ = writeln!(out);
    write_usage(out, style, command, usage_args);
    if !arguments.is_empty() {
        write_arguments(out, style, arguments);
    }
    write_options(out, style, options);
}

fn write_usage(out: &mut String, style: Style, command: &str, args: &str) {
    let _ = writeln!(
        out,
        "{} {} {}",
        style.header("Usage:"),
        style.literal(command),
        style.placeholder(args)
    );
}

fn write_commands(out: &mut String, style: Style, commands: &[(&str, &str)]) {
    let rows: Vec<Row> = commands
        .iter()
        .map(|(name, desc)| Row {
            styled: style.literal(name),
            width: name.len(),
            description: (*desc).to_string(),
        })
        .collect();
    write_section(out, style, "Commands:", &rows);
}

fn write_arguments(out: &mut String, style: Style, arguments: &[(&str, &str)]) {
    let rows: Vec<Row> = arguments
        .iter()
        .map(|(name, desc)| Row {
            styled: style.placeholder(name),
            width: name.len(),
            description: (*desc).to_string(),
        })
        .collect();
    write_section(out, style, "Arguments:", &rows);
}

fn write_options(out: &mut String, style: Style, options: &[OptionSpec]) {
    let has_short = options.iter().any(|opt| opt.short.is_some());
    let rows: Vec<Row> = options
        .iter()
        .map(|opt| {
            let mut styled = String::new();
            let mut width = 0usize;
            if let Some(short) = opt.short {
                styled.push_str(&style.literal(short));
                styled.push_str(", ");
                width += short.len() + 2;
            } else if has_short {
                styled.push_str("    ");
                width += 4;
            }
            styled.push_str(&style.literal(opt.long));
            width += opt.long.len();
            if let Some(value) = opt.value {
                styled.push(' ');
                styled.push_str(&style.placeholder(value));
                width += 1 + value.len();
            }
            Row {
                styled,
                width,
                description: opt.description.to_string(),
            }
        })
        .collect();
    write_section(out, style, "Options:", &rows);
}

fn write_section(out: &mut String, style: Style, title: &str, rows: &[Row]) {
    let col_width = rows.iter().map(|row| row.width).max().unwrap_or(0);
    let _ = writeln!(out);
    let _ = writeln!(out, "{}", style.header(title));
    for row in rows {
        let padding = col_width.saturating_sub(row.width) + 2;
        let _ = writeln!(
            out,
            "  {}{}{}",
            row.styled,
            " ".repeat(padding),
            row.description
        );
    }
}

fn write_hint(out: &mut String, style: Style, command: &str) {
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "{}",
        style.dim(&format!("Run `{command}` for more information."))
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_TOPICS: &[HelpTopic] = &[
        HelpTopic::Root,
        #[cfg(feature = "desktop")]
        HelpTopic::Desktop,
        #[cfg(feature = "desktop")]
        HelpTopic::DesktopStart,
        #[cfg(feature = "desktop")]
        HelpTopic::DesktopConsole,
        #[cfg(feature = "desktop")]
        HelpTopic::DesktopBackground,
        #[cfg(feature = "desktop")]
        HelpTopic::DesktopStop,
        #[cfg(feature = "desktop")]
        HelpTopic::DesktopCapture,
        HelpTopic::Ocr,
        HelpTopic::Translate,
        HelpTopic::Models,
        HelpTopic::ModelsList,
        HelpTopic::ModelsInstall,
        HelpTopic::ModelsUninstall,
    ];

    fn strip_ansi(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        let mut chars = input.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\x1b' && chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if next == 'm' {
                        break;
                    }
                }
            } else {
                out.push(ch);
            }
        }
        out
    }

    #[test]
    fn version_output_includes_banner_and_package_version() {
        let plain = render_version(Style::plain());
        let ansi = render_version(Style::ansi());
        #[cfg(feature = "desktop")]
        let expected_suffix = format!(
            "\n:: SnapFlow ::    (v{})\n— Screenshot OCR and local translation tool\n",
            env!("CARGO_PKG_VERSION")
        );
        #[cfg(not(feature = "desktop"))]
        let expected_suffix = format!(
            "\n:: SnapFlow ::    (v{}, cli)\n— Headless OCR and local translation CLI\n",
            env!("CARGO_PKG_VERSION")
        );
        assert!(!plain.contains('\x1b'));
        assert!(ansi.contains("\x1b[1;36m"));
        assert_eq!(strip_ansi(&ansi), plain);
        assert!(plain.contains("._// //_|/_//  //_/|/|/"));
        assert!(plain.ends_with(&expected_suffix));
    }

    #[test]
    fn ansi_help_strips_to_exact_plain_help_for_every_topic() {
        for &topic in ALL_TOPICS {
            let plain = render_help(topic, Style::plain());
            let ansi = render_help(topic, Style::ansi());
            assert!(
                !plain.contains('\x1b'),
                "plain help for {topic:?} leaked ANSI"
            );
            assert!(
                ansi.contains("\x1b[1;32m"),
                "ansi help for {topic:?} missing bold header"
            );
            assert!(
                ansi.contains("\x1b[1;36m"),
                "ansi help for {topic:?} missing bold literal"
            );
            assert_eq!(
                strip_ansi(&ansi),
                plain,
                "ANSI layout diverged from plain layout for {topic:?}"
            );
        }
    }

    #[test]
    fn root_help_lists_current_commands_and_omits_removed_commands_and_notes() {
        let plain = render_help(HelpTopic::Root, Style::plain());
        assert!(plain.starts_with(&render_version(Style::plain())));
        #[cfg(feature = "desktop")]
        {
            assert!(plain.contains("desktop"));
            assert!(!plain.contains("\n  capture"));
            let desktop = render_help(HelpTopic::Desktop, Style::plain());
            assert!(desktop.contains("  capture"));
        }
        #[cfg(not(feature = "desktop"))]
        {
            assert!(!plain.contains("desktop"));
            assert!(!plain.contains("capture"));
        }
        assert!(plain.contains("ocr"));
        assert!(plain.contains("translate"));
        assert!(plain.contains("models"));
        assert!(plain.contains("-v, --version"));
        assert!(plain.contains("-h, --help"));
        for banned in [
            "capture-frame",
            "bench-ocr",
            "XDG_CONFIG_HOME",
            "APPDATA",
            "SNAPFLOW_MODEL_DIR",
            "SNAPFLOW_TRANSLATE_MODEL_DIR",
            "Available models:",
            "open_console_on_launch",
            "Model ids use",
        ] {
            assert!(
                !plain.contains(banned),
                "root help should not contain `{banned}`"
            );
        }
    }
}
