//! `--help` 与 `--version` 输出。

use std::fmt::Write as _;

use super::style::Style;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const BANNER: &str = include_str!("../../banner.txt");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HelpTopic {
    Root,
    Console,
    Run,
    Capture,
    Ocr,
    BenchOcr,
    CaptureFrame,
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
    default: Option<&'static str>,
}

impl OptionSpec {
    const fn flag(long: &'static str, description: &'static str) -> Self {
        Self {
            short: None,
            long,
            value: None,
            description,
            default: None,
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
            default: None,
        }
    }

    const fn value_opt(
        long: &'static str,
        value: &'static str,
        description: &'static str,
    ) -> Self {
        Self {
            short: None,
            long,
            value: Some(value),
            description,
            default: None,
        }
    }

    const fn with_default(mut self, default: &'static str) -> Self {
        self.default = Some(default);
        self
    }
}

const OPT_HELP: OptionSpec = OptionSpec::short_flag("-h", "--help", "Print help");
const OPT_VERSION: OptionSpec = OptionSpec::short_flag("-v", "--version", "Print version");
const OPT_FORCE_GPU: OptionSpec = OptionSpec::flag(
    "--force-gpu",
    "Use GPU execution provider when available (CoreML on macOS)",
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
        HelpTopic::Console => render_simple(
            &mut out,
            style,
            "Open the console (starts the app if not running)",
            "snapflow console",
            "[OPTIONS]",
            &[],
            &[OPT_FORCE_GPU, OPT_HELP],
        ),
        HelpTopic::Run => render_simple(
            &mut out,
            style,
            "Run in the background and listen for global hotkeys",
            "snapflow run",
            "[OPTIONS]",
            &[],
            &[OPT_FORCE_GPU, OPT_HELP],
        ),
        HelpTopic::Capture => render_simple(
            &mut out,
            style,
            "Trigger interactive screen capture via running instance or one-shot mode",
            "snapflow capture",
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
                OPT_HELP,
            ],
        ),
        HelpTopic::BenchOcr => render_simple(
            &mut out,
            style,
            "Benchmark OCR stages on image files",
            "snapflow bench-ocr",
            "[OPTIONS] <IMAGE>...",
            &[("<IMAGE>...", "Image file paths to benchmark")],
            &[
                OptionSpec::value_opt("--model", "<DIR>", "Path to a specific OCR model directory"),
                OptionSpec::value_opt("--rounds", "<N>", "Number of benchmark rounds")
                    .with_default("3"),
                OptionSpec::flag("--no-verify", "Skip model file hash verification"),
                OptionSpec::value_opt("--threads", "<N>", "Number of inference threads"),
                OPT_FORCE_GPU,
                OPT_HELP,
            ],
        ),
        HelpTopic::CaptureFrame => render_simple(
            &mut out,
            style,
            "Capture a single display frame or list displays",
            "snapflow capture-frame",
            "[OPTIONS]",
            &[],
            &[
                OptionSpec::flag("--list", "List available displays and cursor position"),
                OptionSpec::value_opt("--display", "<ID|NAME>", "Target display ID or name"),
                OptionSpec::value_opt("--output", "<PATH>", "Save captured frame as PNG"),
                OptionSpec::flag("--json", "Output capture metadata as JSON"),
                OptionSpec::flag(
                    "--request-permission",
                    "Request screen recording permission if needed",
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
    let _ = writeln!(
        out,
        "{}    {}",
        style.bold(":: SnapFlow ::"),
        style.dim(&format!("(v{VERSION})"))
    );
    let _ = writeln!(out, "— Screenshot OCR and local translation tool");
}

fn render_root(out: &mut String, style: Style) {
    write_brand_header(out, style);
    let _ = writeln!(out);
    write_usage(out, style, "snapflow", "[OPTIONS] [COMMAND]");

    let commands = [
        ("console", "Open the console (starts the app if not running)"),
        ("run", "Run in the background and listen for global hotkeys"),
        ("capture", "Trigger interactive screen capture"),
        ("ocr", "Run OCR on one or more image files"),
        ("bench-ocr", "Benchmark OCR stages on image files"),
        ("capture-frame", "Capture a single display frame or list displays"),
        ("models", "Manage OCR and translation models"),
    ];
    write_commands(out, style, &commands);
    write_options(out, style, &[OPT_FORCE_GPU, OPT_HELP, OPT_VERSION]);
    write_hint(out, style, "snapflow <command> --help");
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
            let description = match opt.default {
                Some(default) => format!(
                    "{} {}",
                    opt.description,
                    style.dim(&format!("[default: {default}]"))
                ),
                None => opt.description.to_string(),
            };
            Row {
                styled,
                width,
                description,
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

    const ALL_TOPICS: [HelpTopic; 11] = [
        HelpTopic::Root,
        HelpTopic::Console,
        HelpTopic::Run,
        HelpTopic::Capture,
        HelpTopic::Ocr,
        HelpTopic::BenchOcr,
        HelpTopic::CaptureFrame,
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
        let expected_title = format!(":: SnapFlow ::    (v{})", env!("CARGO_PKG_VERSION"));
        assert!(!plain.contains('\x1b'));
        assert!(ansi.contains("\x1b[1;36m"));
        assert_eq!(strip_ansi(&ansi), plain);
        assert!(plain.contains("._// //_|/_//  //_/|/|/"));
        assert!(plain.ends_with(&format!(
            "\n{expected_title}\n— Screenshot OCR and local translation tool\n"
        )));
    }

    #[test]
    fn ansi_help_strips_to_exact_plain_help_for_every_topic() {
        for topic in ALL_TOPICS {
            let plain = render_help(topic, Style::plain());
            let ansi = render_help(topic, Style::ansi());
            assert!(!plain.contains('\x1b'), "plain help for {topic:?} leaked ANSI");
            assert!(ansi.contains("\x1b[1;32m"), "ansi help for {topic:?} missing bold header");
            assert!(ansi.contains("\x1b[1;36m"), "ansi help for {topic:?} missing bold literal");
            assert_eq!(
                strip_ansi(&ansi),
                plain,
                "ANSI layout diverged from plain layout for {topic:?}"
            );
        }
    }

    #[test]
    fn root_help_documents_version_and_omits_verbose_notes() {
        let plain = render_help(HelpTopic::Root, Style::plain());
        assert!(plain.starts_with(&render_version(Style::plain())));
        assert!(plain.contains("-v, --version"));
        assert!(plain.contains("-h, --help"));
        assert!(plain.contains("console"));
        assert!(plain.contains("models"));
        for banned in [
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
                "root help should not contain verbose note `{banned}`"
            );
        }
    }
}
