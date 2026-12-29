#![forbid(unsafe_code)]
//! CLI entrypoint ของภาษา Vex (`vex`)

use std::process::ExitCode;
use vex_diag::{Diagnostic, DiagnosticsReport, Lang, Severity, escape_json_str};

// เชื่อม pipeline crate เพื่อให้คอมไพเลอร์ตรวจความเข้ากันได้ของ workspace ตั้งแต่ Phase 1
use vex_backend_cranelift as _;
use vex_ir as _;
use vex_lexer as _;
use vex_parser as _;
use vex_sema as _;

const EXIT_USAGE: u8 = 64;
const EXIT_SOFTWARE: u8 = 70;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputFormat {
    Text,
    Json,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    Help,
    Version,
    Check,
    Build,
    Run,
    Test,
    Fmt,
    Inspect,
    Graph,
}

impl Command {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Help => "help",
            Self::Version => "version",
            Self::Check => "check",
            Self::Build => "build",
            Self::Run => "run",
            Self::Test => "test",
            Self::Fmt => "fmt",
            Self::Inspect => "inspect",
            Self::Graph => "graph",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CliArgs {
    command: Command,
    format: OutputFormat,
    lang: Lang,
}

fn usage_text() -> &'static str {
    "Vex compiler & toolchain (Phase 1 skeleton)\n\n\
     Usage: vex <command> [options]\n\n\
     Commands:\n\
       check      Type-check and verify ownership/exclusivity\n\
       build      Build a native binary\n\
       run        Execute via cranelift-jit\n\
       test       Run *_test.vex suites with Positive Evidence\n\
       fmt        Format source files canonically\n\
       inspect    Inspect signatures, layouts, and unsafe blocks\n\
       graph      Print module/call graph\n\n\
     Options:\n\
       --format=text|json   Output format (default: text)\n\
       --lang=en|th         Diagnostic language (default: en)\n\
       -h, --help           Show help\n\
       -V, --version        Show version"
}

fn parse_args(args: &[String]) -> Result<CliArgs, Box<Diagnostic>> {
    if args.is_empty() {
        return Ok(CliArgs {
            command: Command::Help,
            format: OutputFormat::Text,
            lang: Lang::En,
        });
    }

    let mut command: Option<Command> = None;
    let mut format = OutputFormat::Text;
    let mut lang = Lang::En;
    let mut show_help = false;
    let mut show_version = false;

    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => show_help = true,
            "-V" | "--version" => show_version = true,
            "--format=json" => format = OutputFormat::Json,
            "--format=text" => format = OutputFormat::Text,
            "--lang=en" => lang = Lang::En,
            "--lang=th" => lang = Lang::Th,
            "check" if command.is_none() => command = Some(Command::Check),
            "build" if command.is_none() => command = Some(Command::Build),
            "run" if command.is_none() => command = Some(Command::Run),
            "test" if command.is_none() => command = Some(Command::Test),
            "fmt" if command.is_none() => command = Some(Command::Fmt),
            "inspect" if command.is_none() => command = Some(Command::Inspect),
            "graph" if command.is_none() => command = Some(Command::Graph),
            other => {
                return Err(Box::new(Diagnostic {
                    code: "E0001",
                    kind: "invalid_cli_argument",
                    severity: Severity::Error,
                    span: None,
                    message_en: format!("unknown or unexpected argument: `{other}`"),
                    message_th: format!("ไม่รู้จักหรือพบอาร์กิวเมนต์ที่ไม่คาดคิด: `{other}`"),
                    suggested_edits: Vec::new(),
                }));
            }
        }
    }

    let resolved = if show_help {
        Command::Help
    } else if show_version {
        Command::Version
    } else if let Some(cmd) = command {
        cmd
    } else {
        return Err(Box::new(Diagnostic {
            code: "E0002",
            kind: "missing_cli_command",
            severity: Severity::Error,
            span: None,
            message_en: "missing command; run `vex --help` for usage".to_string(),
            message_th: "ไม่ได้ระบุคำสั่ง โปรดรัน `vex --help` เพื่อดูวิธีใช้งาน".to_string(),
            suggested_edits: Vec::new(),
        }));
    };

    Ok(CliArgs {
        command: resolved,
        format,
        lang,
    })
}

fn render_diagnostic(diag: Diagnostic, format: OutputFormat, lang: Lang) -> String {
    match format {
        OutputFormat::Json => DiagnosticsReport::from_diagnostics(vec![diag]).to_json(lang),
        OutputFormat::Text => diag.to_text(lang),
    }
}

fn run_with_args(args: &[String]) -> (u8, String, bool) {
    let parsed = match parse_args(args) {
        Ok(p) => p,
        Err(diag) => {
            let want_json = args.iter().any(|a| a == "--format=json");
            let lang = if args.iter().any(|a| a == "--lang=th") {
                Lang::Th
            } else {
                Lang::En
            };
            let fmt = if want_json {
                OutputFormat::Json
            } else {
                OutputFormat::Text
            };
            return (EXIT_USAGE, render_diagnostic(*diag, fmt, lang), want_json);
        }
    };

    match parsed.command {
        Command::Help => {
            let out = match parsed.format {
                OutputFormat::Text => usage_text().to_string(),
                OutputFormat::Json => format!(
                    "{{\"ok\":true,\"command\":\"help\",\"usage\":\"{}\"}}",
                    escape_json_str(usage_text())
                ),
            };
            (0, out, true)
        }
        Command::Version => {
            let version = env!("CARGO_PKG_VERSION");
            let out = match parsed.format {
                OutputFormat::Text => format!("vex {version}"),
                OutputFormat::Json => format!(
                    "{{\"ok\":true,\"command\":\"version\",\"version\":\"{}\"}}",
                    escape_json_str(version)
                ),
            };
            (0, out, true)
        }
        cmd => {
            let diag = Diagnostic {
                code: "E0900",
                kind: "command_unimplemented",
                severity: Severity::Error,
                span: None,
                message_en: format!(
                    "command `vex {}` is not implemented yet (Phase 1 skeleton)",
                    cmd.as_str()
                ),
                message_th: format!("คำสั่ง `vex {}` ยังไม่ได้พัฒนาในโครงเริ่มต้น Phase 1", cmd.as_str()),
                suggested_edits: Vec::new(),
            };
            let to_stdout = parsed.format == OutputFormat::Json;
            (
                EXIT_SOFTWARE,
                render_diagnostic(diag, parsed.format, parsed.lang),
                to_stdout,
            )
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (code, output, to_stdout) = run_with_args(&args);
    if to_stdout {
        println!("{output}");
    } else {
        eprintln!("{output}");
    }
    ExitCode::from(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn version_and_help_succeed_in_text_and_json() {
        let (code, out, to_stdout) = run_with_args(&s(&["--version"]));
        assert_eq!(code, 0);
        assert!(to_stdout);
        assert_eq!(out, "vex 0.1.0");

        let (code, out, to_stdout) = run_with_args(&s(&["--version", "--format=json"]));
        assert_eq!(code, 0);
        assert!(to_stdout);
        assert_eq!(
            out,
            "{\"ok\":true,\"command\":\"version\",\"version\":\"0.1.0\"}"
        );

        let (code, out, to_stdout) = run_with_args(&s(&["--help"]));
        assert_eq!(code, 0);
        assert!(to_stdout);
        assert!(out.contains("Usage: vex"));

        let (code, out, to_stdout) = run_with_args(&s(&["--help", "--format=json"]));
        assert_eq!(code, 0);
        assert!(to_stdout);
        assert!(out.starts_with("{\"ok\":true,\"command\":\"help\",\"usage\":\""));

        let (code, out, to_stdout) = run_with_args(&s(&["--format=json", "--help"]));
        assert_eq!(code, 0);
        assert!(to_stdout);
        assert!(out.starts_with("{\"ok\":true,\"command\":\"help\",\"usage\":\""));
    }

    #[test]
    fn check_json_th_fails_closed_with_exit_70_and_null_span() {
        let (code, out, to_stdout) = run_with_args(&s(&["check", "--format=json", "--lang=th"]));
        assert_eq!(code, EXIT_SOFTWARE);
        assert!(to_stdout);
        assert!(out.starts_with("{\"ok\":false,\"diagnostics\":["));
        assert!(out.contains("\"code\":\"E0900\""));
        assert!(out.contains("\"file\":null,\"span\":null"));
        assert!(out.contains("คำสั่ง `vex check` ยังไม่ได้พัฒนาในโครงเริ่มต้น Phase 1"));
    }

    #[test]
    fn unknown_flag_returns_exit_64() {
        let (code, out, _) = run_with_args(&s(&["--bogus"]));
        assert_eq!(code, EXIT_USAGE);
        assert!(out.contains("E0001"));
    }

    #[test]
    fn missing_command_with_flags_returns_exit_64_json() {
        let (code, out, to_stdout) = run_with_args(&s(&["--format=json", "--lang=th"]));
        assert_eq!(code, EXIT_USAGE);
        assert!(to_stdout);
        assert!(out.contains("\"code\":\"E0002\""));
        assert!(out.contains("\"file\":null,\"span\":null"));
        assert!(out.contains("ไม่ได้ระบุคำสั่ง"));
    }
}
