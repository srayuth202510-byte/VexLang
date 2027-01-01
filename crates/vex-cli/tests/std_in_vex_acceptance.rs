//! โมดูล `std` ที่เขียนด้วย Vex และฝังไปกับ compiler (`D-052`)

use std::path::PathBuf;
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_std_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        must(std::fs::create_dir_all(dir.join("std")), "create temp dir");
        Self(dir)
    }

    fn write(&self, name: &str, src: &str) {
        must(std::fs::write(self.0.join(name), src), "write source");
    }

    fn vex(&self, args: &[&str]) -> Output {
        must(
            Command::new(env!("CARGO_BIN_EXE_vex"))
                .args(args)
                .current_dir(&self.0)
                .output(),
            "run vex",
        )
    }

    /// รัน `main.vex` ทั้งแบบ dev และ `--release` แล้วเทียบ stdout
    fn check_both(&self, expected: &str) {
        let dev = self.vex(&["run", "--lang=en", "main.vex"]);
        assert!(dev.status.success(), "{dev:?}");
        assert_eq!(text(&dev.stdout), expected, "dev");
        let built = self.vex(&[
            "build",
            "--release",
            "--lang=en",
            "main.vex",
            "-o",
            "main.bin",
        ]);
        assert!(built.status.success(), "{built:?}");
        let native = must(Command::new(self.0.join("main.bin")).output(), "run binary");
        assert!(native.status.success(), "{native:?}");
        assert_eq!(text(&native.stdout), expected, "release");
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn must<T, E: std::fmt::Display>(res: Result<T, E>, what: &str) -> T {
    match res {
        Ok(v) => v,
        Err(e) => panic!("{what}: {e}"),
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

const REVERSE: &str = "package main
use std/io
use std/slices
func main() {
    @arena(1KB) {
        var a []i64 = arena_alloc(3)
        for var i usize = 0; i < a.len; i += 1 { a[i] = i64(i) + 1 }
        slices.reverse(inout a)
        io.println(a[0], a[1], a[2])
    }
}
";

#[test]
fn embedded_module_runs_in_dev_and_release() {
    let dir = TempDir::new("run");
    dir.write("main.vex", REVERSE);
    dir.check_both("321\n");
}

#[test]
fn user_files_do_not_replace_embedded_modules() {
    let dir = TempDir::new("shadow");
    dir.write("main.vex", REVERSE);
    dir.write("std/slices.vex", "not vex at all");
    dir.write("slices.vex", "not vex at all");
    dir.check_both("321\n");

    dir.write(
        "slices.vex",
        "package slices\npub func reverse(n i64) i64 { return n + 1 }\n",
    );
    dir.write(
        "main.vex",
        "package main\nuse std/io\nuse slices\nfunc main() { io.println(slices.reverse(6)) }\n",
    );
    dir.check_both("7\n");
}

#[test]
fn embedded_module_is_shared() {
    let dir = TempDir::new("shared");
    dir.write(
        "flip.vex",
        "package flip\nuse std/slices\npub func twice(inout a []i64) {\n    slices.reverse(inout a)\n    slices.reverse(inout a)\n}\n",
    );
    dir.write(
        "main.vex",
        &REVERSE
            .replace("use std/slices\n", "use std/slices\nuse flip\n")
            .replace(
                "        io.println",
                "        flip.twice(inout a)\n        io.println",
            ),
    );
    dir.check_both("321\n");
}

#[test]
fn unknown_std_module_is_rejected() {
    let dir = TempDir::new("unknown");
    dir.write("main.vex", "package main\nuse std/slice\nfunc main() { }\n");
    let out = dir.vex(&["check", "--lang=en", "main.vex"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let err = text(&out.stderr);
    assert!(err.contains("E0201"), "{err}");
    assert!(
        err.contains("unknown standard library module `std/slice`"),
        "{err}"
    );
}

#[test]
fn graph_lists_embedded_modules() {
    let dir = TempDir::new("graph");
    dir.write("main.vex", REVERSE);
    let out = dir.vex(&["graph", "main.vex", "--json"]);
    let json = text(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    assert!(json.contains("\"ok\":true"), "{json}");
    assert!(json.contains("std/slices"), "{json}");
}

/// เทสต์ที่เขียนด้วย Vex ต้องรันครบทุกตัว
#[test]
fn std_tests_pass() {
    let std_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../std");
    let mut expected = 0;
    for entry in must(std::fs::read_dir(&std_dir), "list std") {
        let path = must(entry, "list std").path();
        if path.to_string_lossy().ends_with("_test.vex") {
            let src = must(std::fs::read_to_string(&path), "read tests");
            expected += src.lines().filter(|l| l.starts_with("func Test")).count();
        }
    }
    assert!(expected > 0, "no tests in {}", std_dir.display());
    let dir = TempDir::new("suite");
    let out = dir.vex(&[
        "test",
        "--format=json",
        "--lang=en",
        &std_dir.to_string_lossy(),
    ]);
    let json = text(&out.stdout);
    assert!(out.status.success(), "{json}{}", text(&out.stderr));
    assert!(json.contains("\"ok\":true"), "{json}");
    assert!(
        json.contains(&format!("\"tests_ran\":{expected},")),
        "{json}"
    );
}

#[test]
fn sort_matches_rust_in_dev_and_release() {
    let mut values: Vec<i64> = Vec::new();
    let mut x: u64 = 12345;
    for _ in 0..100_000 {
        x = (x * 1_103_515_245 + 12345) % 2_147_483_648;
        values.push(must(i64::try_from(x), "fits") - 1_000_000_000);
    }
    values.sort_unstable();
    let hash = values
        .iter()
        .fold(0_i64, |h, v| h.wrapping_mul(31).wrapping_add(*v));

    let dir = TempDir::new("sort");
    dir.write(
        "main.vex",
        "package main
use std/io
use std/slices
func main() {
    @arena(1MB) {
        var a []i64 = arena_alloc(100000)
        var x u64 = 12345
        for var i usize = 0; i < a.len; i += 1 {
            x = (x * 1103515245 + 12345) % 2147483648
            a[i] = i64(x) - 1000000000
        }
        slices.sort(inout a)
        var h i64 = 0
        for var i usize = 0; i < a.len; i += 1 { h = h *% 31 +% a[i] }
        io.println(h)
    }
}
",
    );
    dir.check_both(&format!("{hash}\n"));
}

/// `<` รองรับเฉพาะตัวเลข การเรียง struct จึงต้องคอมไพล์ไม่ผ่าน
#[test]
fn sorting_structs_fails_closed() {
    let dir = TempDir::new("structs");
    dir.write(
        "main.vex",
        "package main
use std/slices
type P struct { k i64 }
func main() {
    @arena(1KB) {
        var a []P = arena_alloc(3)
        slices.sort(inout a)
    }
}
",
    );
    let out = dir.vex(&["check", "--lang=en", "main.vex"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(text(&out.stderr).contains("E0202"), "{out:?}");
}

#[test]
fn strings_run_in_dev_and_release() {
    let dir = TempDir::new("strings");
    dir.write(
        "main.vex",
        r#"package main
use std/collections
use std/io
use std/strings
func total(line str) Result[i64, str] {
    var parts Vec[str] = collections.vec_new(1)
    n := strings.split(line, ",", inout parts)?
    var sum i64 = 0
    for var i usize = 0; i < n; i += 1 {
        sum += strings.parse_i64(strings.trim(parts.get(i)?))?
    }
    return Ok(sum)
}
func show(line str) {
    match total(line) {
        Ok(n) { io.println(n) }
        Err(e) { io.println(e) }
    }
}
func main() {
    show("10, -3 ,\t5")
    show("1,,2")
    show("1,x")
    show("-9223372036854775808")
    show("99999999999999999999")
}
"#,
    );
    dir.check_both("12\nempty number\nnot a number\n-9223372036854775808\nnumber out of range\n");
}

/// ชิ้นที่ได้ชี้เข้าไปในข้อความเดิม จึงเก็บไว้นาน `@arena` ของข้อความนั้นไม่ได้
#[test]
fn split_keeps_arena_text_inside() {
    let dir = TempDir::new("escape");
    dir.write(
        "main.vex",
        r#"package main
use std/collections
use std/strings
func main() {
    var out Vec[str] = collections.vec_new(1)
    @arena(1KB) {
        s := arena_str("a,b")
        match strings.split(s, ",", inout out) {
            Ok(_) { }
            Err(_) { }
        }
    }
}
"#,
    );
    let out = dir.vex(&["check", "--lang=en", "main.vex"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(text(&out.stderr).contains("E0209"), "{out:?}");
}

/// ข้อความที่จงใจทำให้ค้นช้า: แบบเทียบทีละตำแหน่งใช้ราว 10^11 ถึง 10^12 ครั้งต่อกรณี
/// เวลาที่ให้จึงแยกสองแบบออกได้โดยไม่ขึ้นกับความเร็วเครื่อง
#[test]
fn hostile_text_does_not_hang_search() {
    let dir = TempDir::new("hostile");
    dir.write(
        "main.vex",
        r#"package main
use std/collections
use std/io
use std/strings
use std/text
func show(s str, part str) {
    match strings.find(s, part) {
        Ok(at) { io.println(at) }
        Err(e) { io.println(e) }
    }
}
func pieces(s str, sep str) {
    var out Vec[str] = collections.vec_new(1)
    match strings.split(s, sep, inout out) {
        Ok(n) { io.println(n) }
        Err(e) { io.println(e) }
    }
}
func main() Result[void, str] {
    n := 1000000
    @arena(8MB) {
        var b []u8 = arena_alloc(usize(n))
        for var i usize = 0; i < b.len; i += 1 { b[i] = 'a' }
        s := text.from_utf8(b, 0, b.len)?
        half := b.len / 2
        b[0] = 'b'
        show(s, text.from_utf8(b, 0, half)?)
        b[0] = 'a'
        b[half - 1] = 'b'
        show(s, text.from_utf8(b, 0, half)?)
        b[half - 1] = 'a'
        b[half / 2] = 'b'
        part := text.from_utf8(b, 0, half)?
        show(s, part)
        pieces(s, part)
        io.println(strings.contains(s, part))
        // หลายชิ้นสั้น ๆ และตัวคั่นที่เกือบตรงทุกตำแหน่ง
        for var i usize = 0; i < b.len; i += 1 {
            b[i] = 'a'
            if i % 1001 == 1000 { b[i] = 'b' }
        }
        pieces(text.from_utf8(b, 0, b.len)?, text.from_utf8(b, 1, 1001)?)
    }
    return Ok()
}
"#,
    );
    let built = dir.vex(&["build", "--release", "main.vex", "-o", "main.bin"]);
    assert!(built.status.success(), "{built:?}");
    let mut child = must(
        Command::new(dir.0.join("main.bin"))
            .stdout(std::process::Stdio::piped())
            .spawn(),
        "run binary",
    );
    let start = std::time::Instant::now();
    while must(child.try_wait(), "wait").is_none() {
        if start.elapsed() > std::time::Duration::from_secs(10) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("search did not finish in 10 seconds");
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let out = must(child.wait_with_output(), "read output");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        text(&out.stdout),
        "not found\nnot found\nnot found\n1\nfalse\n1000\n"
    );
}

/// `D-055`: ผลทศนิยมตรงกับ Rust ทุก bit ทั้ง dev และ `--release`
#[test]
fn math_matches_rust_in_dev_and_release() {
    let dir = TempDir::new("math");
    let mut values = vec![
        0.0,
        -0.0,
        0.5,
        -0.5,
        0.499_999_999_999_999_94,
        2.5,
        -2.5,
        4_503_599_627_370_495.5,
        -4_503_599_627_370_495.5,
        4_503_599_627_370_496.0,
        1e300,
        f64::MIN_POSITIVE,
        5e-324,
    ];
    let mut state: u64 = 7;
    for _ in 0..300 {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        // ยกกำลังระหว่าง -60 ถึง 67 ครอบคลุมทั้งค่าที่มีเศษและไม่มี
        let exponent = 963 + (state >> 57);
        values.push(f64::from_bits(
            state << 63 | exponent << 52 | (state >> 5 & ((1 << 52) - 1)),
        ));
    }
    let calls: String = values
        .iter()
        .map(|v| {
            format!(
                "show({v:.1100})
"
            )
        })
        .collect();
    dir.write(
        "main.vex",
        &format!(
            "package main\nuse std/io\nuse std/math\nfunc show(x f64) {{\nio.println(math.sqrt(x), \" \", math.floor(x), \" \", math.ceil(x), \" \", math.trunc(x), \" \", math.round(x), \" \", math.abs(x))\n}}\nfunc main() {{\n{calls}}}\n"
        ),
    );
    let dev = dir.vex(&["run", "--lang=en", "main.vex"]);
    assert!(dev.status.success(), "{dev:?}");
    let shown = text(&dev.stdout);
    assert_eq!(shown.lines().count(), values.len());
    for (line, x) in shown.lines().zip(&values) {
        let want = [x.sqrt(), x.floor(), x.ceil(), x.trunc(), x.round(), x.abs()];
        let got: Vec<f64> = line.split(' ').filter_map(|s| s.parse().ok()).collect();
        let same = got.len() == want.len()
            && got
                .iter()
                .zip(want)
                .all(|(g, w)| g.to_bits() == w.to_bits() || (g.is_nan() && w.is_nan()));
        assert!(same, "{x:?}: got {line}, want {want:?}");
    }
    dir.check_both(&shown);
}

/// ชื่อภายในของ `sqrt` ใช้ได้เฉพาะใน `std` ที่ฝังไว้ และไม่กันชื่อเดียวกันของผู้ใช้
#[test]
fn internal_sqrt_is_not_reachable_from_user_code() {
    let dir = TempDir::new("math_internal");
    let refused = |main: &str| {
        dir.write("main.vex", main);
        let out = dir.vex(&["check", "--lang=en", "main.vex"]);
        assert!(text(&out.stderr).contains("E0201"), "{main}: {out:?}");
    };
    refused("package main\nfunc main() { _ = f64_sqrt(2.0) }\n");
    refused("package main\nuse std/math\nfunc main() { _ = math.f64_sqrt(2.0) }\n");
    refused("package main\nfunc main() { _ = f64_to_bits(2.0) }\n");
    refused("package main\nfunc main() { _ = f64_from_bits(2) }\n");
    dir.write(
        "math.vex",
        "package math\npub func sqrt(x f64) f64 { return f64_sqrt(x) }\n",
    );
    refused("package main\nuse math\nfunc main() { _ = math.sqrt(2.0) }\n");

    dir.write(
        "main.vex",
        "package main\nuse std/io\nuse std/math\nfunc f64_sqrt(x f64) f64 { return x + 1.0 }\nfunc main() { io.println(f64_sqrt(4.0), \" \", math.sqrt(4.0)) }\n",
    );
    dir.check_both("5.0 2.0\n");
}

/// `floor`, `ceil`, `trunc` และ `round` เป็นคำสั่งปัดเศษของ CPU ไม่ใช่การแปลงผ่าน `i64`
#[cfg(target_arch = "x86_64")]
#[test]
fn rounding_uses_the_cpu_instruction_in_release() {
    let dir = TempDir::new("math_round");
    for name in ["floor", "ceil", "trunc", "round"] {
        dir.write(
            "main.vex",
            &format!(
                "package main\nuse std/io\nuse std/math\nfunc main() {{\nvar x f64 = 0.25\nvar s f64 = 0.0\nfor var i = 0; i < 1000; i += 1 {{ s += math.{name}(x)\nx = x * 1.01 }}\nio.println(s)\n}}\n"
            ),
        );
        let out = dir.vex(&["build", "--release", "main.vex", "-o", "main.bin"]);
        assert!(out.status.success(), "{out:?}");
        let code = must(std::fs::read(dir.0.join("main.bin")), "read binary");
        // `roundsd`/`roundpd`: 66 [REX] 0F 3A 0B/09
        let is_round = |b: &[u8]| b[0] == 0x0f && b[1] == 0x3a && matches!(b[2], 0x0b | 0x09);
        assert!(code.windows(3).any(is_round), "{name}");
    }
}

/// ชนิดที่ `std` รับไม่ได้ต้องรายงานที่บรรทัดของผู้ใช้ จุดเรียกละหนึ่งรายการ
#[test]
fn std_type_errors_point_at_the_user_call() {
    let dir = TempDir::new("error_location");
    dir.write(
        "main.vex",
        "package main
use std/math
use std/slices
type P struct { k i64 }
func size[T](x T) T { return math.abs(x) }
func flip[T](x T) T { return -x }
func main() {
    _ = math.abs(u8(3))
    _ = math.abs(u8(4))
    _ = size(u16(5))
    _ = flip(u8(6))
    _ = math.abs(7)
    @arena(1KB) {
        var a []P = arena_alloc(3)
        slices.sort(inout a)
    }
}
",
    );
    let out = dir.vex(&["check", "--lang=en", "main.vex"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let shown = text(&out.stderr);
    let mut places: Vec<&str> = shown
        .lines()
        .filter_map(|l| l.trim().strip_prefix("--> "))
        .filter_map(|l| l.split(" (").next())
        .collect();
    places.sort_unstable();
    assert_eq!(
        places,
        [
            "main.vex:15:9",
            "main.vex:5:30",
            "main.vex:6:30",
            "main.vex:8:9",
            "main.vex:9:9"
        ],
        "{shown}"
    );
    assert!(
        shown.contains(
            "error[E0202]: `math.abs` cannot be used with `u8`: unary `-` requires signed integer or float, found `u8`"
        ),
        "{shown}"
    );
    assert!(
        shown.contains("`slices.sort` cannot be used with `P`: "),
        "{shown}"
    );

    // กฎ ownership ตรวจทีหลังชนิด จึงต้องย้ายตำแหน่งแยกกัน
    dir.write(
        "main.vex",
        "package main
use std/slices
func main() {
    @arena(1KB) {
        var a []Vec[i64] = arena_alloc(2)
        slices.reverse(inout a)
    }
}
",
    );
    let out = dir.vex(&["check", "--lang=en", "main.vex"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let shown = text(&out.stderr);
    assert_eq!(shown.matches("-->").count(), 1, "{shown}");
    assert!(shown.contains("--> main.vex:6:9"), "{shown}");
    assert!(
        shown.contains("error[E0204]: `slices.reverse` cannot be used with `Vec[i64]`: "),
        "{shown}"
    );
}

/// `exp`, `log`, `sin`, `cos` ต่างจากค่าจริงไม่เกิน 1 หลักท้าย และ dev กับ `--release` ตรงกันทุก bit
///
/// ค่าของ Rust มาจาก libm ของเครื่องซึ่งคลาดได้เองเล็กน้อย จึงยอมให้ต่างกัน 1 หลักท้าย
#[test]
fn transcendental_math_is_close_to_rust_and_same_in_release() {
    let dir = TempDir::new("math_waves");
    let mut angles = vec![
        std::f64::consts::FRAC_PI_4,
        1_647_098.999_999_999_8,
        1_647_099.0,
        -1_647_099.0,
        1e22,
        f64::MAX,
        // ค่า `f64` ที่ใกล้จำนวนเท่าของ pi/2 มากที่สุด
        6_381_956_970_095_103.0 * 2f64.powi(797),
    ];
    let mut powers = vec![1.0, 709.78, -708.5, -740.0, -745.1, 0.346_573_59];
    let mut sizes = vec![
        5e-324,
        1e-310,
        f64::MIN_POSITIVE,
        f64::MAX,
        0.999_999_999_999_999_9,
    ];
    let mut state: u64 = 11;
    for i in 0..60_i32 {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let unit = (state >> 11) as f64 / 2f64.powi(53);
        angles.push((unit - 0.5) * 2f64.powi(i));
        angles.push(f64::from(i) * std::f64::consts::FRAC_PI_2);
        powers.push((unit - 0.5) * 1400.0);
        sizes.push((unit + 0.5) * 2f64.powi(i * 30 - 900));
        sizes.push(0.5 + unit * 1.5);
    }
    let mut calls = String::new();
    let mut want = Vec::new();
    let mut add = |name: &str, x: f64, y: f64| {
        calls += &format!("io.println(math.{name}({x:.1100}))\n");
        want.push((format!("{name}({x:?})"), y));
    };
    for x in angles {
        add("sin", x, x.sin());
        add("cos", x, x.cos());
    }
    for x in powers {
        add("exp", x, x.exp());
    }
    for x in sizes {
        add("log", x, x.ln());
    }
    dir.write(
        "main.vex",
        &format!("package main\nuse std/io\nuse std/math\nfunc main() {{\n{calls}}}\n"),
    );
    let dev = dir.vex(&["run", "--lang=en", "main.vex"]);
    assert!(dev.status.success(), "{dev:?}");
    let shown = text(&dev.stdout);
    assert_eq!(shown.lines().count(), want.len());
    for (line, (call, y)) in shown.lines().zip(&want) {
        let got: f64 = must(line.parse(), "parse result");
        let apart = got.to_bits().abs_diff(y.to_bits());
        assert!(apart <= 1, "{call}: got {got:?}, want {y:?}");
    }
    dir.check_both(&shown);
}
