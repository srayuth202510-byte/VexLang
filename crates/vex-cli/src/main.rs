#![forbid(unsafe_code)]
//! CLI entrypoint ของภาษา Vex (`vex`)
//!
//! เชื่อม pipeline ครบตั้งแต่ reading bytes → `vex-lexer` → `vex-parser` → `vex-sema` → `vex-ir` → `vex-backend-cranelift`

mod embedded_std;
mod fmt;
mod graph;
mod inspect;
mod manifest;
mod modules;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;
use vex_backend_cranelift::{
    ExecutionTrace, build_executable, run_jit_test_fn_with_trace, run_jit_with_args,
};
use vex_backend_llvm::{
    LlvmBuildOptions, build_executable_with_options as build_executable_llvm_with_options,
    parse_target, supported_targets_list,
};
use vex_diag::{
    Diagnostic, DiagnosticsReport, Lang, Severity, escape_json_str, explain_code,
    known_guide_topics, lookup_guide_topic, render_guide_index_json, render_guide_index_text,
};
use vex_ir::{
    IrModule, IrType, Verified, if_convert, inline_small_functions, instrument_trace, lower,
    rotate_loops,
};
use vex_sema::{CheckOptions, check_with_options};

const EXIT_COMPILE_ERROR: u8 = 1;
const EXIT_USAGE: u8 = 64;
const EXIT_SOFTWARE: u8 = 70;

/// รูปแบบผลลัพธ์ของคำสั่ง CLI (`--format=text|json`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputFormat {
    Text,
    Json,
}

/// คำสั่งย่อยทั้งหมดที่ `vex` รองรับ
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    Help,
    Version,
    Check,
    Build,
    Run,
    Explain,
    Guide,
    Test,
    Fmt,
    Inspect,
    Graph,
}

impl Command {
    /// คืนชื่อคำสั่งย่อยเป็นสตริงสำหรับแสดงในข้อความ error และ help
    const fn as_str(self) -> &'static str {
        match self {
            Self::Help => "help",
            Self::Version => "version",
            Self::Check => "check",
            Self::Build => "build",
            Self::Run => "run",
            Self::Explain => "explain",
            Self::Guide => "guide",
            Self::Test => "test",
            Self::Fmt => "fmt",
            Self::Inspect => "inspect",
            Self::Graph => "graph",
        }
    }
}

/// อาร์กิวเมนต์ที่แยกแล้วจาก command line ทั้งหมด
#[derive(Debug, Clone, PartialEq, Eq)]
struct CliArgs {
    command: Command,
    inputs: Vec<String>,
    /// สิ่งที่อยู่หลัง `--` ของ `vex run`
    program_args: Vec<String>,
    output: Option<String>,
    filter: Option<String>,
    release: bool,
    debug_info: bool,
    target: Option<String>,
    locked: bool,
    check_only: bool,
    write: bool,
    unsafe_only: bool,
    allow_process: bool,
    trace: bool,
    trace_arena: bool,
    format: OutputFormat,
    lang: Lang,
}

impl CliArgs {
    /// คืนไฟล์/โฟลเดอร์อินพุตตัวแรก (ถ้ามี)
    fn first_input(&self) -> Option<&str> {
        self.inputs.first().map(String::as_str)
    }
}

/// คืนข้อความวิธีใช้งาน `vex` ทั้งหมด
fn usage_text() -> &'static str {
    "Vex compiler & toolchain (Phase 3)\n\n\
     Usage: vex <command> [file.vex|dir] [options]\n\n\
     Commands:\n\
       check <file>      Type-check and verify IR\n\
       build <file>      Build a native binary (cranelift-object + cc; skips *_test.vex)\n\
       run <file>        Execute via cranelift-jit; `-- <args>` go to the program\n\
       test [path]       Run *_test.vex suites with Positive Evidence (E0920 on 0 ran)\n\
       guide [topic]     Show built-in Vex language guide (en/th, text/json)\n\
       explain <code>    Explain a Vex error code with examples (en/th)\n\
       fmt [file...]     Format source files canonically (--check, -w/--write)\n\
       inspect <file>    Inspect signatures, layouts, contracts, and unsafe blocks\n\
       graph [file|dir]  Print module import graph and IR call graph\n\n\
     Options:\n\
       -o, --output <path>  Output binary path for `vex build`\n\
       -f, --filter <substr> Filter tests by substring for `vex test`\n\
       --check              Check formatting without writing files (`vex fmt`)\n\
       -w, --write          Write formatted files in place (`vex fmt`)\n\
       --unsafe             Focus on unsafe/extern/zero_on_free entries (`vex inspect`)\n\
       --allow-process      Allow `std/process` in single-file mode (never overrides vex.toml)\n\
       --release            Build optimized binary via LLVM backend (forbids `dbg(...)`)\n\
       --debug              Emit full DWARF debug info with `vex build --release`\n\
       --target <triple>    Cross-compile target triple for `vex build --release`\n\
       --locked             Require `vex.lock` to exist and match exactly (E0241)\n\
       --trace              Record IR-level function/branch ring buffer (256 events, no secrets)\n\
       --trace-arena        Emit @arena metadata JSON lines to stderr (never logs payloads)\n\
       --format=text|json   Output format (default: text)\n\
       --json               Shorthand for --format=json\n\
       --lang=en|th         Diagnostic language (default: en)\n\
       -h, --help           Show help\n\
       -V, --version        Show version"
}

/// สร้าง `Box<Diagnostic>` ระดับ CLI โดยไม่ผูก `Span` ปลอม (`span: None` ตาม `P4`)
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

/// แยกและตรวจสอบอาร์กิวเมนต์ CLI แบบ fail-closed (`E0001`/`E0002`)
fn parse_args(args: &[String]) -> Result<CliArgs, Box<Diagnostic>> {
    if args.is_empty() {
        return Ok(CliArgs {
            command: Command::Help,
            inputs: Vec::new(),
            program_args: Vec::new(),
            output: None,
            filter: None,
            release: false,
            debug_info: false,
            target: None,
            locked: false,
            check_only: false,
            write: false,
            unsafe_only: false,
            allow_process: false,
            trace: false,
            trace_arena: false,
            format: OutputFormat::Text,
            lang: Lang::En,
        });
    }

    let mut command: Option<Command> = None;
    let mut inputs: Vec<String> = Vec::new();
    let mut program_args: Vec<String> = Vec::new();
    let mut output: Option<String> = None;
    let mut filter: Option<String> = None;
    let mut release = false;
    let mut debug_info = false;
    let mut target: Option<String> = None;
    let mut locked = false;
    let mut check_only = false;
    let mut write = false;
    let mut unsafe_only = false;
    let mut allow_process = false;
    let mut trace = false;
    let mut trace_arena = false;
    let mut format = OutputFormat::Text;
    let mut lang = Lang::En;
    let mut show_help = false;
    let mut show_version = false;

    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--" if command == Some(Command::Run) => {
                program_args = args[i + 1..].to_vec();
                break;
            }
            "-h" | "--help" => show_help = true,
            "-V" | "--version" => show_version = true,
            "--release" => release = true,
            "--debug" => debug_info = true,
            "--target" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    return Err(cli_err(
                        "E0001",
                        "invalid_cli_argument",
                        format!("missing target triple after `{arg}`"),
                        format!("ไม่ได้ระบุ target triple หลัง `{arg}`"),
                    ));
                };
                if val.is_empty() {
                    return Err(cli_err(
                        "E0001",
                        "invalid_cli_argument",
                        "target triple cannot be empty",
                        "target triple ต้องไม่ว่าง",
                    ));
                }
                target = Some(val.clone());
            }
            other if other.starts_with("--target=") => {
                let val = &other["--target=".len()..];
                if val.is_empty() {
                    return Err(cli_err(
                        "E0001",
                        "invalid_cli_argument",
                        "target triple cannot be empty",
                        "target triple ต้องไม่ว่าง",
                    ));
                }
                target = Some(val.to_string());
            }
            "--locked" => locked = true,
            "--check" => check_only = true,
            "-w" | "--write" => write = true,
            "--unsafe" => unsafe_only = true,
            "--allow-process" => allow_process = true,
            "--trace" => trace = true,
            "--trace-arena" => trace_arena = true,
            "--format=json" | "--json" => format = OutputFormat::Json,
            "--format=text" => format = OutputFormat::Text,
            "--lang=en" => lang = Lang::En,
            "--lang=th" => lang = Lang::Th,
            "-f" | "--filter" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    return Err(cli_err(
                        "E0001",
                        "invalid_cli_argument",
                        format!("missing filter substring after `{arg}`"),
                        format!("ไม่ได้ระบุข้อความกรองหลัง `{arg}`"),
                    ));
                };
                filter = Some(val.clone());
            }
            other if other.starts_with("-f=") => {
                filter = Some(other["-f=".len()..].to_string());
            }
            other if other.starts_with("--filter=") => {
                filter = Some(other["--filter=".len()..].to_string());
            }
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
            "guide" if command.is_none() => command = Some(Command::Guide),
            "test" if command.is_none() => command = Some(Command::Test),
            "fmt" if command.is_none() => command = Some(Command::Fmt),
            "inspect" if command.is_none() => command = Some(Command::Inspect),
            "graph" if command.is_none() => command = Some(Command::Graph),
            other if !other.starts_with('-') && command.is_some() => {
                inputs.push(other.to_string());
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

    if check_only && write {
        return Err(cli_err(
            "E0001",
            "invalid_cli_argument",
            "`--check` and `-w`/`--write` cannot be used together",
            "ไม่สามารถใช้ `--check` ร่วมกับ `-w`/`--write` ได้",
        ));
    }

    if resolved != Command::Fmt && inputs.len() > 1 {
        return Err(cli_err(
            "E0001",
            "invalid_cli_argument",
            format!("unexpected extra argument: `{}`", inputs[1]),
            format!("พบอาร์กิวเมนต์เกินมา: `{}`", inputs[1]),
        ));
    }

    if resolved == Command::Explain && inputs.is_empty() {
        return Err(cli_err(
            "E0002",
            "missing_error_code",
            "missing error code for `vex explain` (e.g. `vex explain E0205`)",
            "ไม่ได้ระบุรหัสข้อผิดพลาดสำหรับคำสั่ง `vex explain` (เช่น `vex explain E0205`)",
        ));
    }

    if matches!(
        resolved,
        Command::Check | Command::Run | Command::Build | Command::Fmt | Command::Inspect
    ) && inputs.is_empty()
    {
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

    if debug_info && resolved != Command::Build {
        return Err(cli_err(
            "E0001",
            "invalid_cli_argument",
            "`--debug` is only supported with `vex build`",
            "`--debug` ใช้ได้เฉพาะกับคำสั่ง `vex build` เท่านั้น",
        ));
    }

    if let Some(ref spec) = target {
        if resolved != Command::Build {
            return Err(cli_err(
                "E0001",
                "invalid_cli_argument",
                "`--target` is only supported with `vex build --release`",
                "`--target` ใช้ได้เฉพาะกับคำสั่ง `vex build --release` เท่านั้น",
            ));
        }
        if !release {
            return Err(cli_err(
                "E0001",
                "invalid_cli_argument",
                "`--target` requires `--release` to use the LLVM cross-compilation backend",
                "`--target` ต้องใช้ร่วมกับ `--release` เพื่อเลือก LLVM cross-compilation backend",
            ));
        }
        if let Err(msg) = parse_target(spec) {
            return Err(cli_err(
                "E0001",
                "invalid_cli_argument",
                msg,
                format!(
                    "ไม่รองรับ target `{spec}` (target ที่รองรับ: {})",
                    supported_targets_list()
                ),
            ));
        }
    }

    Ok(CliArgs {
        command: resolved,
        inputs,
        program_args,
        output,
        filter,
        release,
        debug_info,
        target,
        locked,
        check_only,
        write,
        unsafe_only,
        allow_process,
        trace,
        trace_arena,
        format,
        lang,
    })
}

/// แปลงรายการ diagnostic เป็นข้อความหรือ JSON ตาม `format` และ `lang`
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

/// แปลงรหัส diagnostic เป็น exit code มาตรฐานของ CLI (`E0003` -> 70, อื่นๆ -> 1)
fn diag_exit_code(diag: &Diagnostic) -> u8 {
    if diag.code == "E0003" {
        EXIT_SOFTWARE
    } else {
        EXIT_COMPILE_ERROR
    }
}

/// รัน `work` บน stack ที่พอสำหรับโค้ดที่ซ้อนลึกที่สุดที่ parser รับ (`BUG-051`)
fn on_big_stack<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(vex_parser::STACK_SIZE);
        match thread.spawn_scoped(scope, work) {
            Ok(handle) => handle
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
            Err(err) => {
                eprintln!("vex: cannot start the compiler thread: {err}");
                std::process::exit(i32::from(EXIT_SOFTWARE));
            }
        }
    })
}

/// ค้นหา `vex.toml` และตรวจ/ซิงก์ `vex.lock` ก่อนคอมไพล์ (fail-closed เมื่อใช้ `--locked`)
///
/// คำสั่งที่แค่ถามข้อมูลส่ง `write_lock` เป็น `false` เพื่อไม่แก้ไฟล์ของโปรเจกต์ (`BUG-056`)
fn load_and_verify_manifest(
    start_path: &Path,
    locked: bool,
    write_lock: bool,
) -> Result<Option<manifest::Manifest>, (u8, Vec<Diagnostic>)> {
    let Some(mp) = manifest::discover_manifest(start_path) else {
        if locked {
            return Err((
                EXIT_COMPILE_ERROR,
                vec![*manifest::missing_manifest_for_locked()],
            ));
        }
        return Ok(None);
    };
    let m = manifest::parse_manifest(&mp).map_err(|d| (diag_exit_code(&d), vec![*d]))?;
    let lock = if locked || write_lock {
        manifest::sync_or_verify_lock(&m, locked)
    } else {
        manifest::compute_lock_content(&m).map(drop)
    };
    lock.map_err(|d| (diag_exit_code(&d), vec![*d]))?;
    Ok(Some(m))
}

/// แปลงไฟล์ซอร์ส `.vex` (พร้อม manifest/modules) เป็น `IrModule<Verified>` แบบ fail-closed
fn compile_to_ir(
    path: &str,
    release: bool,
    locked: bool,
    write_lock: bool,
    allow_process: bool,
) -> Result<IrModule<Verified>, (u8, Vec<Diagnostic>)> {
    on_big_stack(|| compile_to_ir_here(path, release, locked, write_lock, allow_process))
}

fn compile_to_ir_here(
    path: &str,
    release: bool,
    locked: bool,
    write_lock: bool,
    allow_process: bool,
) -> Result<IrModule<Verified>, (u8, Vec<Diagnostic>)> {
    let entry = Path::new(path);
    let manifest = load_and_verify_manifest(entry, locked, write_lock)?;
    let ast = modules::load_program_ast(entry, manifest.as_ref())?;
    let mut opts = if release {
        CheckOptions::release()
    } else {
        CheckOptions::dev()
    };
    if let Some(ref m) = manifest {
        // ใน project mode ให้ยึด `vex.toml` เท่านั้น ห้าม `--allow-process` ข้ามสิทธิ์ (`D-060`)
        opts = opts.with_capabilities(m.capabilities.clone());
    } else {
        opts = opts.with_allow_process(allow_process);
    }
    let typed = check_with_options(ast, opts).map_err(|ds| (EXIT_COMPILE_ERROR, ds))?;
    lower(typed).map_err(|ds| (EXIT_COMPILE_ERROR, ds))
}

/// คำนวณชื่อไบนารีปลายทางเริ่มต้นจาก file stem ของซอร์สไฟล์
fn default_output_path(input: &str) -> PathBuf {
    let stem = Path::new(input)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("a.out");
    PathBuf::from(stem)
}

/// ตัวจ่ายคำสั่งหลัก คืน `(exit_code, output, print_to_stdout)`
fn run_with_args(args: &[String]) -> (u8, String, bool) {
    let parsed = match parse_args(args) {
        Ok(p) => p,
        Err(diag) => {
            let want_json = args.iter().any(|a| a == "--format=json" || a == "--json");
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
            let Some(path) = parsed.first_input() else {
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
            match compile_to_ir(
                path,
                parsed.release,
                parsed.locked,
                false,
                parsed.allow_process,
            ) {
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
            let Some(path) = parsed.first_input() else {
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
            let mut ir = match compile_to_ir(
                path,
                parsed.release,
                parsed.locked,
                true,
                parsed.allow_process,
            ) {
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
            let prepared = if parsed.trace {
                instrument_trace(ir)
            } else {
                inline_small_functions(ir)
                    .and_then(if_convert)
                    .and_then(rotate_loops)
            };
            ir = match prepared {
                Ok(ir) => ir,
                Err(diags) => {
                    let to_stdout = parsed.format == OutputFormat::Json;
                    return (
                        EXIT_COMPILE_ERROR,
                        render_diagnostics(diags, parsed.format, parsed.lang),
                        to_stdout,
                    );
                }
            };
            match run_jit_with_args(&ir, &parsed.program_args, parsed.trace_arena, parsed.trace) {
                Ok((code, trace_opt)) => {
                    if let Some(ref tr) = trace_opt {
                        eprintln!("{{\"trace\":{}}}", format_exec_trace_json(tr));
                    }
                    ((code & 0xff) as u8, String::new(), true)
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
        Command::Build => {
            let Some(path) = parsed.first_input() else {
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
            if path.ends_with("_test.vex") {
                let diag = *cli_err(
                    "E0001",
                    "test_file_not_buildable",
                    format!("`vex build` skips test file `{path}`; run it with `vex test`"),
                    format!("`vex build` ข้ามไฟล์เทสต์ `{path}` กรุณารันด้วย `vex test`"),
                );
                let to_stdout = parsed.format == OutputFormat::Json;
                return (
                    EXIT_USAGE,
                    render_diagnostics(vec![diag], parsed.format, parsed.lang),
                    to_stdout,
                );
            }
            let compiled = compile_to_ir(
                path,
                parsed.release,
                parsed.locked,
                true,
                parsed.allow_process,
            )
            .and_then(|ir| {
                inline_small_functions(ir)
                    .and_then(if_convert)
                    .and_then(rotate_loops)
                    .map_err(|diags| (EXIT_COMPILE_ERROR, diags))
            });
            let ir = match compiled {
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
            let build_res = if parsed.release {
                let parsed_target = match parsed.target.as_deref() {
                    Some(spec) => match parse_target(spec) {
                        Ok(t) => Some(t),
                        Err(msg) => {
                            let diag = *cli_err(
                                "E0001",
                                "invalid_cli_argument",
                                msg,
                                format!(
                                    "ไม่รองรับ target `{spec}` (target ที่รองรับ: {})",
                                    supported_targets_list()
                                ),
                            );
                            let to_stdout = parsed.format == OutputFormat::Json;
                            return (
                                EXIT_USAGE,
                                render_diagnostics(vec![diag], parsed.format, parsed.lang),
                                to_stdout,
                            );
                        }
                    },
                    None => None,
                };
                let opts = LlvmBuildOptions {
                    lang: parsed.lang,
                    debug_info: parsed.debug_info,
                    target: parsed_target,
                };
                build_executable_llvm_with_options(&ir, &out_path, &opts)
            } else {
                build_executable(&ir, &out_path, parsed.lang)
            };
            match build_res {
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
            let Some(code) = parsed.first_input() else {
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
        Command::Guide => match parsed.first_input() {
            None => {
                let out = match parsed.format {
                    OutputFormat::Text => render_guide_index_text(parsed.lang),
                    OutputFormat::Json => render_guide_index_json(parsed.lang),
                };
                (0, out, true)
            }
            Some(topic) => match lookup_guide_topic(topic) {
                Some(entry) => {
                    let out = match parsed.format {
                        OutputFormat::Text => entry.to_text(parsed.lang),
                        OutputFormat::Json => entry.to_json(parsed.lang),
                    };
                    (0, out, true)
                }
                None => {
                    let available = known_guide_topics().join(", ");
                    let diag = *cli_err(
                        "E0001",
                        "unknown_guide_topic",
                        format!("unknown guide topic `{topic}` (available: {available})"),
                        format!("ไม่รู้จักหัวข้อคู่มือ `{topic}` (หัวข้อที่มี: {available})"),
                    );
                    let to_stdout = parsed.format == OutputFormat::Json;
                    (
                        EXIT_USAGE,
                        render_diagnostics(vec![diag], parsed.format, parsed.lang),
                        to_stdout,
                    )
                }
            },
        },
        Command::Test => run_test_command(&parsed),
        Command::Fmt => on_big_stack(|| run_fmt_command(&parsed)),
        Command::Inspect => {
            let Some(path) = parsed.first_input() else {
                let diag = *cli_err(
                    "E0002",
                    "missing_input_file",
                    "missing input `.vex` file for `vex inspect`",
                    "ไม่ได้ระบุไฟล์ `.vex` สำหรับคำสั่ง `vex inspect`",
                );
                let to_stdout = parsed.format == OutputFormat::Json;
                return (
                    EXIT_USAGE,
                    render_diagnostics(vec![diag], parsed.format, parsed.lang),
                    to_stdout,
                );
            };
            on_big_stack(|| {
                inspect::run_inspect(
                    path,
                    inspect::InspectOptions {
                        unsafe_only: parsed.unsafe_only,
                        release: parsed.release,
                        locked: parsed.locked,
                        allow_process: parsed.allow_process,
                        format: parsed.format,
                        lang: parsed.lang,
                    },
                )
            })
        }
        Command::Graph => {
            let target = parsed.first_input().unwrap_or(".");
            on_big_stack(|| {
                graph::run_graph(
                    target,
                    parsed.release,
                    parsed.locked,
                    parsed.allow_process,
                    parsed.format,
                    parsed.lang,
                )
            })
        }
    }
}

/// รัน `vex fmt`: จัดรูปแบบทุกไฟล์ให้เสร็จก่อนเขียนจริง (รองรับ `--check` และ `-w`/`--write`)
fn run_fmt_command(parsed: &CliArgs) -> (u8, String, bool) {
    // อ่านและจัดรูปแบบทุกไฟล์ให้เสร็จก่อนเขียนไฟล์ใดๆ (fail-closed)
    struct FmtFileResult {
        path: String,
        changed: bool,
        formatted: String,
    }

    let mut results = Vec::with_capacity(parsed.inputs.len());
    for path in &parsed.inputs {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(err) => {
                let diag = Diagnostic {
                    code: "E0003",
                    kind: "file_io_error",
                    severity: Severity::Error,
                    span: None,
                    message_en: format!("failed to read `{path}`: {err}"),
                    message_th: format!("อ่านไฟล์ `{path}` ไม่สำเร็จ: {err}"),
                    suggested_edits: Vec::new(),
                };
                let to_stdout = parsed.format == OutputFormat::Json;
                return (
                    EXIT_SOFTWARE,
                    render_diagnostics(vec![diag], parsed.format, parsed.lang),
                    to_stdout,
                );
            }
        };
        let formatted = match fmt::format_source(path, &bytes) {
            Ok(s) => s,
            Err(diag) => {
                let to_stdout = parsed.format == OutputFormat::Json;
                return (
                    EXIT_COMPILE_ERROR,
                    render_diagnostics(vec![*diag], parsed.format, parsed.lang),
                    to_stdout,
                );
            }
        };
        let changed = formatted.as_bytes() != bytes.as_slice();
        results.push(FmtFileResult {
            path: path.clone(),
            changed,
            formatted,
        });
    }

    if parsed.check_only {
        let any_changed = results.iter().any(|r| r.changed);
        let ok = !any_changed;
        let exit_code = if ok { 0 } else { EXIT_COMPILE_ERROR };
        let out = match parsed.format {
            OutputFormat::Json => {
                let files_json: Vec<String> = results
                    .iter()
                    .map(|r| {
                        format!(
                            "{{\"file\":\"{}\",\"changed\":{}}}",
                            escape_json_str(&r.path),
                            r.changed
                        )
                    })
                    .collect();
                format!(
                    "{{\"ok\":{ok},\"files\":[{}],\"diagnostics\":[]}}",
                    files_json.join(",")
                )
            }
            OutputFormat::Text => {
                let mut lines = Vec::new();
                for r in &results {
                    if r.changed {
                        lines.push(match parsed.lang {
                            Lang::En => format!("needs formatting: {}", r.path),
                            Lang::Th => format!("ต้องจัดรูปแบบ: {}", r.path),
                        });
                    }
                }
                if lines.is_empty() {
                    lines.push(match parsed.lang {
                        Lang::En => "ok: all files formatted".to_string(),
                        Lang::Th => "ผ่าน: ทุกไฟล์จัดรูปแบบแล้ว".to_string(),
                    });
                }
                lines.join("\n")
            }
        };
        let to_stdout = parsed.format == OutputFormat::Json || ok;
        return (exit_code, out, to_stdout);
    }

    if parsed.write {
        for r in &results {
            if r.changed
                && let Err(err) = std::fs::write(&r.path, r.formatted.as_bytes())
            {
                let diag = Diagnostic {
                    code: "E0003",
                    kind: "file_io_error",
                    severity: Severity::Error,
                    span: None,
                    message_en: format!("failed to write `{}`: {err}", r.path),
                    message_th: format!("เขียนไฟล์ `{}` ไม่สำเร็จ: {err}", r.path),
                    suggested_edits: Vec::new(),
                };
                let to_stdout = parsed.format == OutputFormat::Json;
                return (
                    EXIT_SOFTWARE,
                    render_diagnostics(vec![diag], parsed.format, parsed.lang),
                    to_stdout,
                );
            }
        }
        let out = match parsed.format {
            OutputFormat::Json => {
                let files_json: Vec<String> = results
                    .iter()
                    .map(|r| {
                        format!(
                            "{{\"file\":\"{}\",\"changed\":{}}}",
                            escape_json_str(&r.path),
                            r.changed
                        )
                    })
                    .collect();
                format!(
                    "{{\"ok\":true,\"files\":[{}],\"diagnostics\":[]}}",
                    files_json.join(",")
                )
            }
            OutputFormat::Text => results
                .iter()
                .map(|r| {
                    if r.changed {
                        match parsed.lang {
                            Lang::En => format!("formatted: {}", r.path),
                            Lang::Th => format!("จัดรูปแบบแล้ว: {}", r.path),
                        }
                    } else {
                        match parsed.lang {
                            Lang::En => format!("unchanged: {}", r.path),
                            Lang::Th => format!("ไม่เปลี่ยนแปลง: {}", r.path),
                        }
                    }
                })
                .collect::<Vec<_>>()
                .join("\n"),
        };
        return (0, out, true);
    }

    let out = match parsed.format {
        OutputFormat::Json => {
            let files_json: Vec<String> = results
                .iter()
                .map(|r| {
                    format!(
                        "{{\"file\":\"{}\",\"changed\":{},\"formatted\":\"{}\"}}",
                        escape_json_str(&r.path),
                        r.changed,
                        escape_json_str(&r.formatted)
                    )
                })
                .collect();
            format!(
                "{{\"ok\":true,\"files\":[{}],\"diagnostics\":[]}}",
                files_json.join(",")
            )
        }
        OutputFormat::Text => results
            .iter()
            .map(|r| r.formatted.trim_end_matches('\n'))
            .collect::<Vec<_>>()
            .join("\n"),
    };
    (0, out, true)
}

/// ค้นหาไฟล์ `*_test.vex` ภายใต้ path โดยข้ามโฟลเดอร์ `target` และโฟลเดอร์ซ่อน
fn discover_test_files(root: &Path, out: &mut Vec<PathBuf>) -> Result<(), std::io::Error> {
    if root.is_file() {
        if root
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with("_test.vex"))
        {
            out.push(root.to_path_buf());
        }
        return Ok(());
    }
    if !root.is_dir() {
        return Ok(());
    }
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        // ลิงก์ที่ชี้ในโปรเจกต์พบจากที่อยู่จริงอยู่แล้ว ส่วนที่ชี้ออกนอกหรือวนกลับต้องไม่ตาม (`BUG-048`)
        if entry.file_type()?.is_symlink() {
            continue;
        }
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if path.is_dir() {
            if name_str == "target" || name_str.starts_with('.') {
                continue;
            }
            discover_test_files(&path, out)?;
        } else if name_str.ends_with("_test.vex") {
            out.push(path);
        }
    }
    Ok(())
}

/// ผลการรันเทสต์ 1 เคสสำหรับรายงาน `vex test --format=json`
struct TestCaseReport {
    file: String,
    name: String,
    passed: bool,
    duration_ms: u64,
    error_code: Option<String>,
    message: Option<String>,
    error_trace: Vec<String>,
    trace: Option<ExecutionTrace>,
}

/// แปลง execution trace จาก ring buffer เป็น JSON (`INH-002`: มีเฉพาะ metadata)
fn format_exec_trace_json(trace: &ExecutionTrace) -> String {
    let events_json: Vec<String> = trace
        .events
        .iter()
        .map(|ev| {
            format!(
                "{{\"kind\":\"{}\",\"function\":\"{}\",\"block\":{},\"file\":\"{}\",\"line\":{},\"col\":{}}}",
                escape_json_str(ev.kind),
                escape_json_str(&ev.function),
                ev.block,
                escape_json_str(&ev.file),
                ev.line,
                ev.col,
            )
        })
        .collect();
    format!(
        "{{\"events\":[{}],\"dropped\":{}}}",
        events_json.join(","),
        trace.dropped
    )
}

/// สรุปผลการรันชุดเทสต์ทั้งหมดสำหรับเรนเดอร์ JSON ตามสัญญา Positive Evidence (`D-013`)
struct TestSuiteSummary<'a> {
    ok: bool,
    tests_discovered: usize,
    tests_ran: usize,
    passed: usize,
    failed: usize,
    skipped: usize,
    cases: &'a [TestCaseReport],
    diags: &'a [Diagnostic],
}

/// เรนเดอร์รายงานชุดเทสต์เป็น JSON ตาม schema คงที่ของ `D-013`/`D-021`
fn render_test_json(summary: &TestSuiteSummary<'_>, lang: Lang) -> String {
    let mut cases_json = Vec::with_capacity(summary.cases.len());
    for c in summary.cases {
        let status = if c.passed { "passed" } else { "failed" };
        let err_code = match &c.error_code {
            Some(s) => format!("\"{}\"", escape_json_str(s)),
            None => "null".to_string(),
        };
        let msg = match &c.message {
            Some(s) => format!("\"{}\"", escape_json_str(s)),
            None => "null".to_string(),
        };
        let trace_items = c
            .error_trace
            .iter()
            .map(|t| format!("\"{}\"", escape_json_str(t)))
            .collect::<Vec<_>>()
            .join(",");
        let trace_field = match &c.trace {
            Some(tr) => format!(",\"trace\":{}", format_exec_trace_json(tr)),
            None => String::new(),
        };
        cases_json.push(format!(
            "{{\"file\":\"{}\",\"name\":\"{}\",\"status\":\"{status}\",\"duration_ms\":{},\"error_code\":{err_code},\"message\":{msg},\"error_trace\":[{trace_items}]{trace_field}}}",
            escape_json_str(&c.file),
            escape_json_str(&c.name),
            c.duration_ms,
        ));
    }
    let diag_report = DiagnosticsReport::from_diagnostics(summary.diags.to_vec()).to_json(lang);
    let diag_array = diag_report
        .split_once("\"diagnostics\":")
        .map_or("[]", |(_, rest)| rest.trim_end_matches('}'));
    format!(
        "{{\"ok\":{},\"tests_discovered\":{},\"tests_ran\":{},\"passed\":{},\"failed\":{},\"skipped\":{},\"cases\":[{}],\"diagnostics\":{diag_array}}}",
        summary.ok,
        summary.tests_discovered,
        summary.tests_ran,
        summary.passed,
        summary.failed,
        summary.skipped,
        cases_json.join(","),
    )
}

/// รันไฟล์ `*_test.vex` ทั้งหมดผ่าน JIT พร้อมบังคับ Positive Evidence (`0 tests ran` = `E0920`)
fn run_test_command(parsed: &CliArgs) -> (u8, String, bool) {
    let target = parsed.first_input().unwrap_or(".");
    if parsed.locked
        && let Err((code, diags)) = load_and_verify_manifest(Path::new(target), true, false)
    {
        let to_stdout = parsed.format == OutputFormat::Json;
        return (
            code,
            render_diagnostics(diags, parsed.format, parsed.lang),
            to_stdout,
        );
    }
    let mut files = Vec::new();
    if let Err(err) = discover_test_files(Path::new(target), &mut files) {
        let diag = Diagnostic {
            code: "E0003",
            kind: "file_io_error",
            severity: Severity::Error,
            span: None,
            message_en: format!("failed to scan `{target}`: {err}"),
            message_th: format!("ค้นหาไฟล์เทสต์ใน `{target}` ไม่สำเร็จ: {err}"),
            suggested_edits: Vec::new(),
        };
        let to_stdout = parsed.format == OutputFormat::Json;
        return (
            EXIT_SOFTWARE,
            render_diagnostics(vec![diag], parsed.format, parsed.lang),
            to_stdout,
        );
    }
    files.sort();

    let mut tests_discovered = 0usize;
    let mut tests_ran = 0usize;
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut skipped = 0usize;
    let mut cases = Vec::new();

    for file_path in &files {
        let Some(p_str) = file_path.to_str() else {
            continue;
        };
        let mut ir = match compile_to_ir(
            p_str,
            parsed.release,
            parsed.locked,
            true,
            parsed.allow_process,
        ) {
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
        let prepared = if parsed.trace {
            instrument_trace(ir)
        } else {
            inline_small_functions(ir).and_then(rotate_loops)
        };
        ir = match prepared {
            Ok(ir) => ir,
            Err(diags) => {
                let to_stdout = parsed.format == OutputFormat::Json;
                return (
                    EXIT_COMPILE_ERROR,
                    render_diagnostics(diags, parsed.format, parsed.lang),
                    to_stdout,
                );
            }
        };

        let mut test_names = Vec::new();
        for func in ir.functions() {
            if !func.name.starts_with("Test") {
                continue;
            }
            let ret_ok = match func.ret {
                IrType::Void => true,
                IrType::Result(rid) => ir
                    .results()
                    .get(rid.0 as usize)
                    .is_some_and(|r| r.ok == IrType::Void),
                _ => false,
            };
            if func.params.len() != 1 || func.params[0].ty != IrType::Ptr || !ret_ok {
                let diag = Diagnostic {
                    code: "E0202",
                    kind: "invalid_test_signature",
                    severity: Severity::Error,
                    span: Some(func.span.clone()),
                    message_en: format!(
                        "test function `{}` must have signature `func {}(inout t testing.T)` or return `Result[void, E]`",
                        func.name, func.name
                    ),
                    message_th: format!(
                        "ฟังก์ชันเทสต์ `{}` ต้องมีลายเซ็น `func {}(inout t testing.T)` หรือคืน `Result[void, E]`",
                        func.name, func.name
                    ),
                    suggested_edits: Vec::new(),
                };
                let to_stdout = parsed.format == OutputFormat::Json;
                return (
                    EXIT_COMPILE_ERROR,
                    render_diagnostics(vec![diag], parsed.format, parsed.lang),
                    to_stdout,
                );
            }
            test_names.push(func.name.clone());
        }

        let display_file = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(p_str)
            .to_string();

        for fn_name in test_names {
            tests_discovered += 1;
            if let Some(ref flt) = parsed.filter
                && !fn_name.contains(flt.as_str())
            {
                skipped += 1;
                continue;
            }
            tests_ran += 1;
            let start = Instant::now();
            match run_jit_test_fn_with_trace(&ir, &fn_name, parsed.trace_arena, parsed.trace) {
                Ok(outcome) => {
                    let duration_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(0);
                    if outcome.passed {
                        passed += 1;
                    } else {
                        failed += 1;
                    }
                    cases.push(TestCaseReport {
                        file: display_file.clone(),
                        name: fn_name,
                        passed: outcome.passed,
                        duration_ms,
                        error_code: outcome.error_code,
                        message: outcome.message,
                        error_trace: outcome.error_trace,
                        trace: outcome.trace,
                    });
                }
                Err(diag) => {
                    failed += 1;
                    cases.push(TestCaseReport {
                        file: display_file.clone(),
                        name: fn_name,
                        passed: false,
                        duration_ms: u64::try_from(start.elapsed().as_millis()).unwrap_or(0),
                        error_code: Some(diag.code.to_string()),
                        message: Some(diag.message_en),
                        error_trace: Vec::new(),
                        trace: None,
                    });
                }
            }
        }
    }

    // Positive Evidence on Green (D-003 / INH-001): ห้ามรายงาน 0 tests ran เป็นผ่าน
    let mut diags = Vec::new();
    if tests_ran == 0 {
        diags.push(Diagnostic {
            code: "E0920",
            kind: "zero_tests_ran",
            severity: Severity::Error,
            span: None,
            message_en: format!(
                "zero tests ran (discovered={tests_discovered}, skipped={skipped}); Positive Evidence forbids passing with 0 tests"
            ),
            message_th: format!(
                "รันเทสต์ได้ 0 ตัว (พบ={tests_discovered}, ข้าม={skipped}) กฎ Positive Evidence ห้ามรายงานผ่านเมื่อรัน 0 เทสต์"
            ),
            suggested_edits: Vec::new(),
        });
    }

    let ok = tests_ran > 0 && failed == 0;
    let exit_code = if ok { 0 } else { EXIT_COMPILE_ERROR };
    let out = match parsed.format {
        OutputFormat::Json => render_test_json(
            &TestSuiteSummary {
                ok,
                tests_discovered,
                tests_ran,
                passed,
                failed,
                skipped,
                cases: &cases,
                diags: &diags,
            },
            parsed.lang,
        ),
        OutputFormat::Text => {
            let mut lines = Vec::new();
            for c in &cases {
                let tag = match (parsed.lang, c.passed) {
                    (Lang::En, true) => "PASS",
                    (Lang::En, false) => "FAIL",
                    (Lang::Th, true) => "ผ่าน",
                    (Lang::Th, false) => "ไม่ผ่าน",
                };
                lines.push(format!(
                    "{tag} {}::{} ({}ms)",
                    c.file, c.name, c.duration_ms
                ));
                if let Some(ref msg) = c.message {
                    lines.push(format!("  {msg}"));
                }
                for frame in &c.error_trace {
                    lines.push(format!("  at {frame}"));
                }
                if let Some(ref tr) = c.trace {
                    lines.push(format!(
                        "  trace: {} events (dropped={})",
                        tr.events.len(),
                        tr.dropped
                    ));
                }
            }
            let summary = match parsed.lang {
                Lang::En => format!(
                    "summary: ok={ok} discovered={tests_discovered} ran={tests_ran} passed={passed} failed={failed} skipped={skipped}"
                ),
                Lang::Th => format!(
                    "สรุป: ผ่านทั้งหมด={ok} พบ={tests_discovered} รัน={tests_ran} ผ่าน={passed} ไม่ผ่าน={failed} ข้าม={skipped}"
                ),
            };
            lines.push(summary);
            for d in &diags {
                lines.push(d.to_text(parsed.lang));
            }
            lines.join("\n")
        }
    };
    let to_stdout = parsed.format == OutputFormat::Json || ok;
    (exit_code, out, to_stdout)
}

/// จุดเริ่มต้นโปรแกรม CLI `vex`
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
    fn fmt_without_file_returns_exit_64_and_json_shorthand_works() {
        let (code, out, to_stdout) = run_with_args(&s(&["fmt", "--json", "--lang=th"]));
        assert_eq!(code, EXIT_USAGE);
        assert!(to_stdout);
        assert!(out.starts_with("{\"ok\":false,\"diagnostics\":["));
        assert!(out.contains("\"code\":\"E0002\""));
        assert!(out.contains("\"file\":null,\"span\":null"));
    }

    #[test]
    fn vex_test_on_empty_dir_fails_closed_with_e0920() {
        let empty =
            std::env::temp_dir().join(format!("vex_cli_empty_tests_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&empty);
        std::fs::create_dir_all(&empty).unwrap();
        let (code, out, to_stdout) = run_with_args(&s(&[
            "test",
            empty.to_str().unwrap(),
            "--format=json",
            "--lang=th",
        ]));
        let _ = std::fs::remove_dir_all(&empty);
        assert_eq!(code, EXIT_COMPILE_ERROR);
        assert!(to_stdout);
        assert!(out.contains("\"ok\":false"));
        assert!(out.contains("\"tests_ran\":0"));
        assert!(out.contains("\"code\":\"E0920\""));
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

    #[test]
    fn guide_index_topic_and_unknown_topic_behave_correctly() {
        let (code, out, to_stdout) = run_with_args(&s(&["guide"]));
        assert_eq!(code, 0);
        assert!(to_stdout);
        assert!(out.contains("ownership"));
        assert!(out.contains("arena"));

        let (code, out, to_stdout) =
            run_with_args(&s(&["guide", "ownership", "--format=json", "--lang=th"]));
        assert_eq!(code, 0);
        assert!(to_stdout);
        assert!(out.starts_with("{\"ok\":true,\"command\":\"guide\",\"topic\":\"ownership\""));
        assert!(out.contains("\"rules\":["));

        let (code, out, to_stdout) =
            run_with_args(&s(&["guide", "bogus", "--format=json", "--lang=th"]));
        assert_eq!(code, EXIT_USAGE);
        assert!(to_stdout);
        assert!(out.contains("\"code\":\"E0001\""));
        assert!(out.contains("unknown_guide_topic"));
    }
}
