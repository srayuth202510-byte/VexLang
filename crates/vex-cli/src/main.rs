#![forbid(unsafe_code)]
//! CLI entrypoint ของภาษา Vex (`vex`)
//!
//! เชื่อม pipeline ครบตั้งแต่ reading bytes → `vex-lexer` → `vex-parser` → `vex-sema` → `vex-ir` → `vex-backend-cranelift`

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use vex_backend_cranelift::{build_executable, run_jit_with_options};
use vex_diag::{Diagnostic, DiagnosticsReport, Lang, Severity, escape_json_str, explain_code};
use vex_ir::{IrModule, Verified, lower};
use vex_lexer::tokenize_bytes;
use vex_parser::parse;
use vex_sema::{CheckOptions, check_with_options};

const EXIT_COMPILE_ERROR: u8 = 1;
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
    Explain,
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
            Self::Explain => "explain",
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
    input: Option<String>,
    output: Option<String>,
    release: bool,
    trace_arena: bool,
    format: OutputFormat,
    lang: Lang,
}

fn usage_text() -> &'static str {
    "Vex compiler & toolchain (Phase 2)\n\n\
     Usage: vex <command> [file.vex] [options]\n\n\
     Commands:\n\
       check <file>      Type-check and verify IR\n\
       build <file>      Build a native binary (cranelift-object + cc)\n\
       run <file>        Execute via cranelift-jit\n\
       explain <code>    Explain a Vex error code with examples (en/th)\n\
       test              Run *_test.vex suites with Positive Evidence (planned)\n\
       fmt               Format source files canonically (planned)\n\
       inspect           Inspect signatures, layouts, and unsafe blocks (planned)\n\
       graph             Print module/call graph (planned)\n\n\
     Options:\n\
       -o, --output <path>  Output binary path for `vex build`\n\
       --release            Enable release rules (forbids `dbg(...)`)\n\
       --trace-arena        Emit @arena metadata JSON lines to stderr (never logs payloads)\n\
       --format=text|json   Output format (default: text)\n\
       --lang=en|th         Diagnostic language (default: en)\n\
       -h, --help           Show help\n\
       -V, --version        Show version"
}

fn cli_err(
    code: &'static str,
    kind: &'static str,
    message_en: impl Into<String>,
    message_th: impl Into<String>,
) -> Box<Diagnostic> {
    Box::new(Diagnostic {
        code,
        kind,
        severity: Severity::Error,
        span: None,
        message_en: message_en.into(),
        message_th: message_th.into(),
        suggested_edits: Vec::new(),
    })
}

fn parse_args(args: &[String]) -> Result<CliArgs, Box<Diagnostic>> {
    if args.is_empty() {
        return Ok(CliArgs {
            command: Command::Help,
            input: None,
            output: None,
            release: false,
            trace_arena: false,
            format: OutputFormat::Text,
            lang: Lang::En,
        });
    }

    let mut command: Option<Command> = None;
    let mut input: Option<String> = None;
    let mut output: Option<String> = None;
    let mut release = false;
    let mut trace_arena = false;
    let mut format = OutputFormat::Text;
    let mut lang = Lang::En;
    let mut show_help = false;
    let mut show_version = false;

    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" => show_help = true,
            "-V" | "--version" => show_version = true,
            "--release" => release = true,
            "--trace-arena" => trace_arena = true,
            "--format=json" => format = OutputFormat::Json,
            "--format=text" => format = OutputFormat::Text,
            "--lang=en" => lang = Lang::En,
            "--lang=th" => lang = Lang::Th,
            "-o" | "--output" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    return Err(cli_err(
                        "E0001",
                        "invalid_cli_argument",
                        format!("missing path value after `{arg}`"),
                        format!("ไม่ได้ระบุ path หลัง `{arg}`"),
                    ));
                };
                output = Some(val.clone());
            }
            other if other.starts_with("-o=") => {
                output = Some(other["-o=".len()..].to_string());
            }
            other if other.starts_with("--output=") => {
                output = Some(other["--output=".len()..].to_string());
            }
            "check" if command.is_none() => command = Some(Command::Check),
            "build" if command.is_none() => command = Some(Command::Build),
            "run" if command.is_none() => command = Some(Command::Run),
            "explain" if command.is_none() => command = Some(Command::Explain),
            "test" if command.is_none() => command = Some(Command::Test),
            "fmt" if command.is_none() => command = Some(Command::Fmt),
            "inspect" if command.is_none() => command = Some(Command::Inspect),
            "graph" if command.is_none() => command = Some(Command::Graph),
            other if !other.starts_with('-') && command.is_some() && input.is_none() => {
                input = Some(other.to_string());
            }
            other => {
                return Err(cli_err(
                    "E0001",
                    "invalid_cli_argument",
                    format!("unknown or unexpected argument: `{other}`"),
                    format!("ไม่รู้จักหรือพบอาร์กิวเมนต์ที่ไม่คาดคิด: `{other}`"),
                ));
            }
        }
        i += 1;
    }

    let resolved = if show_help {
        Command::Help
    } else if show_version {
        Command::Version
    } else if let Some(cmd) = command {
        cmd
    } else {
        return Err(cli_err(
            "E0002",
            "missing_cli_command",
            "missing command; run `vex --help` for usage",
            "ไม่ได้ระบุคำสั่ง โปรดรัน `vex --help` เพื่อดูวิธีใช้งาน",
        ));
    };

    if resolved == Command::Explain && input.is_none() {
        return Err(cli_err(
            "E0002",
            "missing_error_code",
            "missing error code for `vex explain` (e.g. `vex explain E0205`)",
            "ไม่ได้ระบุรหัสข้อผิดพลาดสำหรับคำสั่ง `vex explain` (เช่น `vex explain E0205`)",
        ));
    }

    if matches!(resolved, Command::Check | Command::Run | Command::Build) && input.is_none() {
        return Err(cli_err(
            "E0002",
            "missing_input_file",
            format!("missing input `.vex` file for `vex {}`", resolved.as_str()),
            format!("ไม่ได้ระบุไฟล์ `.vex` สำหรับคำสั่ง `vex {}`", resolved.as_str()),
        ));
    }

    if let Some(ref out) = output
        && out.is_empty()
    {
        return Err(cli_err(
            "E0001",
            "invalid_cli_argument",
            "output path cannot be empty",
            "path ปลายทางต้องไม่ว่าง",
        ));
    }

    Ok(CliArgs {
        command: resolved,
        input,
        output,
        release,
        trace_arena,
        format,
        lang,
    })
}

fn render_diagnostics(diags: Vec<Diagnostic>, format: OutputFormat, lang: Lang) -> String {
    match format {
        OutputFormat::Json => DiagnosticsReport::from_diagnostics(diags).to_json(lang),
        OutputFormat::Text => diags
            .iter()
            .map(|d| d.to_text(lang))
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// แปลงไฟล์ซอร์ส `.vex` เป็น `IrModule<Verified>` แบบ fail-closed พร้อมคืน exit code ที่เหมาะสม
fn compile_to_ir(path: &str, release: bool) -> Result<IrModule<Verified>, (u8, Vec<Diagnostic>)> {
    let bytes = std::fs::read(path).map_err(|err| {
        (
            EXIT_SOFTWARE,
            vec![Diagnostic {
                code: "E0003",
                kind: "file_io_error",
                severity: Severity::Error,
                span: None,
                message_en: format!("failed to read `{path}`: {err}"),
                message_th: format!("อ่านไฟล์ `{path}` ไม่สำเร็จ: {err}"),
                suggested_edits: Vec::new(),
            }],
        )
    })?;

    let tokens = tokenize_bytes(path, &bytes).map_err(|d| (EXIT_COMPILE_ERROR, vec![*d]))?;
    let ast = parse(path, &tokens).map_err(|d| (EXIT_COMPILE_ERROR, vec![*d]))?;
    let opts = if release {
        CheckOptions::release()
    } else {
        CheckOptions::dev()
    };
    let typed = check_with_options(ast, opts).map_err(|ds| (EXIT_COMPILE_ERROR, ds))?;
    lower(typed).map_err(|ds| (EXIT_COMPILE_ERROR, ds))
}

fn default_output_path(input: &str) -> PathBuf {
    let stem = Path::new(input)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("a.out");
    PathBuf::from(stem)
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
            return (
                EXIT_USAGE,
                render_diagnostics(vec![*diag], fmt, lang),
                want_json,
            );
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
        Command::Check => {
            let Some(path) = parsed.input.as_deref() else {
                let diag = *cli_err(
                    "E0002",
                    "missing_input_file",
                    "missing input `.vex` file for `vex check`",
                    "ไม่ได้ระบุไฟล์ `.vex` สำหรับคำสั่ง `vex check`",
                );
                let to_stdout = parsed.format == OutputFormat::Json;
                return (
                    EXIT_USAGE,
                    render_diagnostics(vec![diag], parsed.format, parsed.lang),
                    to_stdout,
                );
            };
            match compile_to_ir(path, parsed.release) {
                Ok(_ir) => {
                    let out = match parsed.format {
                        OutputFormat::Json => {
                            DiagnosticsReport::from_diagnostics(Vec::new()).to_json(parsed.lang)
                        }
                        OutputFormat::Text => match parsed.lang {
                            Lang::En => format!("ok: {path}"),
                            Lang::Th => format!("ผ่านการตรวจสอบ: {path}"),
                        },
                    };
                    (0, out, true)
                }
                Err((code, diags)) => {
                    let to_stdout = parsed.format == OutputFormat::Json;
                    (
                        code,
                        render_diagnostics(diags, parsed.format, parsed.lang),
                        to_stdout,
                    )
                }
            }
        }
        Command::Run => {
            let Some(path) = parsed.input.as_deref() else {
                let diag = *cli_err(
                    "E0002",
                    "missing_input_file",
                    "missing input `.vex` file for `vex run`",
                    "ไม่ได้ระบุไฟล์ `.vex` สำหรับคำสั่ง `vex run`",
                );
                let to_stdout = parsed.format == OutputFormat::Json;
                return (
                    EXIT_USAGE,
                    render_diagnostics(vec![diag], parsed.format, parsed.lang),
                    to_stdout,
                );
            };
            let ir = match compile_to_ir(path, parsed.release) {
                Ok(ir) => ir,
                Err((code, diags)) => {
                    let to_stdout = parsed.format == OutputFormat::Json;
                    return (
                        code,
                        render_diagnostics(diags, parsed.format, parsed.lang),
                        to_stdout,
                    );
                }
            };
            match run_jit_with_options(&ir, parsed.trace_arena) {
                Ok(code) => ((code & 0xff) as u8, String::new(), true),
                Err(diag) => {
                    let to_stdout = parsed.format == OutputFormat::Json;
                    (
                        EXIT_COMPILE_ERROR,
                        render_diagnostics(vec![*diag], parsed.format, parsed.lang),
                        to_stdout,
                    )
                }
            }
        }
        Command::Build => {
            let Some(path) = parsed.input.as_deref() else {
                let diag = *cli_err(
                    "E0002",
                    "missing_input_file",
                    "missing input `.vex` file for `vex build`",
                    "ไม่ได้ระบุไฟล์ `.vex` สำหรับคำสั่ง `vex build`",
                );
                let to_stdout = parsed.format == OutputFormat::Json;
                return (
                    EXIT_USAGE,
                    render_diagnostics(vec![diag], parsed.format, parsed.lang),
                    to_stdout,
                );
            };
            let ir = match compile_to_ir(path, parsed.release) {
                Ok(ir) => ir,
                Err((code, diags)) => {
                    let to_stdout = parsed.format == OutputFormat::Json;
                    return (
                        code,
                        render_diagnostics(diags, parsed.format, parsed.lang),
                        to_stdout,
                    );
                }
            };
            let out_path = parsed
                .output
                .as_deref()
                .map_or_else(|| default_output_path(path), PathBuf::from);
            match build_executable(&ir, &out_path, parsed.lang) {
                Ok(()) => {
                    let out = match parsed.format {
                        OutputFormat::Json => {
                            DiagnosticsReport::from_diagnostics(Vec::new()).to_json(parsed.lang)
                        }
                        OutputFormat::Text => match parsed.lang {
                            Lang::En => format!("built: {}", out_path.display()),
                            Lang::Th => format!("สร้างไบนารีแล้ว: {}", out_path.display()),
                        },
                    };
                    (0, out, true)
                }
                Err(diag) => {
                    let to_stdout = parsed.format == OutputFormat::Json;
                    (
                        EXIT_COMPILE_ERROR,
                        render_diagnostics(vec![*diag], parsed.format, parsed.lang),
                        to_stdout,
                    )
                }
            }
        }
        Command::Explain => {
            let Some(code) = parsed.input.as_deref() else {
                let diag = *cli_err(
                    "E0002",
                    "missing_error_code",
                    "missing error code for `vex explain` (e.g. `vex explain E0205`)",
                    "ไม่ได้ระบุรหัสข้อผิดพลาดสำหรับคำสั่ง `vex explain` (เช่น `vex explain E0205`)",
                );
                let to_stdout = parsed.format == OutputFormat::Json;
                return (
                    EXIT_USAGE,
                    render_diagnostics(vec![diag], parsed.format, parsed.lang),
                    to_stdout,
                );
            };
            match explain_code(code) {
                Some(exp) => {
                    let out = match parsed.format {
                        OutputFormat::Text => exp.to_text(parsed.lang),
                        OutputFormat::Json => exp.to_json(parsed.lang),
                    };
                    (0, out, true)
                }
                None => {
                    let diag = *cli_err(
                        "E0001",
                        "unknown_error_code",
                        format!("unknown error code `{code}`"),
                        format!("ไม่รู้จักรหัสข้อผิดพลาด `{code}`"),
                    );
                    let to_stdout = parsed.format == OutputFormat::Json;
                    (
                        EXIT_USAGE,
                        render_diagnostics(vec![diag], parsed.format, parsed.lang),
                        to_stdout,
                    )
                }
            }
        }
        cmd => {
            let diag = Diagnostic {
                code: "E0900",
                kind: "command_unimplemented",
                severity: Severity::Error,
                span: None,
                message_en: format!(
                    "command `vex {}` is not implemented yet (Phase 1 MVP)",
                    cmd.as_str()
                ),
                message_th: format!("คำสั่ง `vex {}` ยังไม่ได้พัฒนาใน Phase 1 MVP", cmd.as_str()),
                suggested_edits: Vec::new(),
            };
            let to_stdout = parsed.format == OutputFormat::Json;
            (
                EXIT_SOFTWARE,
                render_diagnostics(vec![diag], parsed.format, parsed.lang),
                to_stdout,
            )
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (code, output, to_stdout) = run_with_args(&args);
    if !output.is_empty() {
        if to_stdout {
            println!("{output}");
        } else {
            eprintln!("{output}");
        }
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
    fn unimplemented_test_command_fails_closed_with_exit_70_and_null_span() {
        let (code, out, to_stdout) = run_with_args(&s(&["test", "--format=json", "--lang=th"]));
        assert_eq!(code, EXIT_SOFTWARE);
        assert!(to_stdout);
        assert!(out.starts_with("{\"ok\":false,\"diagnostics\":["));
        assert!(out.contains("\"code\":\"E0900\""));
        assert!(out.contains("\"file\":null,\"span\":null"));
        assert!(out.contains("คำสั่ง `vex test` ยังไม่ได้พัฒนา"));
    }

    #[test]
    fn check_without_file_returns_exit_64() {
        let (code, out, to_stdout) = run_with_args(&s(&["check", "--format=json", "--lang=th"]));
        assert_eq!(code, EXIT_USAGE);
        assert!(to_stdout);
        assert!(out.contains("\"code\":\"E0002\""));
        assert!(out.contains("\"file\":null,\"span\":null"));
    }

    #[test]
    fn check_nonexistent_file_returns_exit_70_with_e0003() {
        let (code, out, to_stdout) = run_with_args(&s(&[
            "check",
            "/tmp/definitely_missing_vex_file.vex",
            "--format=json",
        ]));
        assert_eq!(code, EXIT_SOFTWARE);
        assert!(to_stdout);
        assert!(out.contains("\"code\":\"E0003\""));
        assert!(out.contains("\"file\":null,\"span\":null"));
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

    #[test]
    fn explain_known_code_succeeds_in_text_th_and_json_en() {
        let (code, out, to_stdout) =
            run_with_args(&s(&["explain", "E0205", "--format=text", "--lang=th"]));
        assert_eq!(code, 0);
        assert!(to_stdout);
        assert!(out.contains("[E0205]"));
        assert!(out.contains("var x = 1"));

        let (code, out, to_stdout) =
            run_with_args(&s(&["explain", "e0210", "--format=json", "--lang=en"]));
        assert_eq!(code, 0);
        assert!(to_stdout);
        assert!(out.starts_with("{\"ok\":true,\"command\":\"explain\",\"code\":\"E0210\""));
        assert!(out.contains("\"bad_example\""));
        assert!(out.contains("\"good_example\""));
    }

    #[test]
    fn explain_missing_or_unknown_code_fails_closed_with_exit_64() {
        let (code, out, to_stdout) = run_with_args(&s(&["explain", "--format=json", "--lang=th"]));
        assert_eq!(code, EXIT_USAGE);
        assert!(to_stdout);
        assert!(out.contains("\"code\":\"E0002\""));
        assert!(out.contains("\"file\":null,\"span\":null"));

        let (code, out, to_stdout) =
            run_with_args(&s(&["explain", "E9999", "--format=json", "--lang=th"]));
        assert_eq!(code, EXIT_USAGE);
        assert!(to_stdout);
        assert!(out.contains("\"code\":\"E0001\""));
        assert!(out.contains("\"file\":null,\"span\":null"));
    }
}
