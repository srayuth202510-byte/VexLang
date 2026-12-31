//! หลาย task ใช้ slice ก้อนเดียวคนละช่วงได้เมื่อพิสูจน์ได้ว่าไม่ทับกัน (`D-047`, `05-concurrency.md` §3.4)

use std::path::PathBuf;
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_ranges_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        must(std::fs::create_dir_all(&dir), "create temp dir");
        Self(dir)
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

/// `LOOP {` ก้าวทีละ `k`; `show` พิมพ์ทั้ง `a`
fn program(body: &str) -> String {
    let body = body.replace("LOOP {", "for var i usize = 0; i + k <= full; i += k {");
    format!(
        r#"package main
use std/io
type Box struct {{
    xs []i64
}}
func fill(xs []i64, v i64) i64 {{
    for var i usize = 0; i < xs.len; i += 1 {{
        xs[i] = v
    }}
    return 0
}}
func bump(inout xs []i64, v i64) i64 {{
    for var i usize = 0; i < xs.len; i += 1 {{
        xs[i] += v
    }}
    return 0
}}
func mix(on bool, inout xs []i64, v i64, inout ys []i64) i64 {{
    if on {{
        bump(inout xs, v)
        bump(inout ys, v + 1)
    }}
    xs = ys
    return i64(xs.len) * 2
}}
func incr(inout x i64) {{
    x += 1
}}
func first(xs [][]i64) i64 {{
    xs[0][0] = 1
    return 0
}}
func par2(xs []i64, ys []i64) {{
    @scope {{
        spawn fill(xs, 1)
        spawn fill(ys, 2)
    }}
}}
func halves(xs []i64, n usize) {{
    @scope {{
        spawn fill(xs[:n], 1)
        spawn fill(xs[n:], 2)
    }}
}}
func work(ch Channel[[]i64]) {{
    for {{
        match ch.recv() {{
            Ok(q) {{
                fill(q, 5)
            }}
            Err(_) {{
                return
            }}
        }}
    }}
}}
func show(xs []i64) {{
    for var i usize = 0; i < xs.len; i += 1 {{
        io.print(xs[i])
    }}
    io.println("")
}}
func main() {{
    @arena(4KB) {{
        var a []i64 = arena_alloc(11)
        fill(a, 0)
        var rows [][]i64 = arena_alloc(2)
        rows[0] = a
        rows[1] = a
        var b = a
        var m usize = 4
        n := usize(4)
        q := a.len / 4
        k := usize(3)
        full := a.len / k * k
        {body}
    }}
}}
"#
    )
}

#[test]
fn disjoint_ranges_run_in_dev_and_release() {
    let cases = [
        (
            "@scope {\nspawn fill(a[0:4], 1)\nspawn fill(a[4:], 2)\n}\nshow(a)",
            "11112222222",
        ),
        (
            "@scope {\nspawn fill(a[n:], 2)\nspawn fill(a[:n], 1)\n}\nshow(a)",
            "11112222222",
        ),
        (
            "@scope {\nspawn bump(inout a[:n], 1)\nspawn bump(inout a[n:], 2)\n}\nshow(a)",
            "11112222222",
        ),
        (
            "@scope {\nspawn fill(a[:q], 1)\nspawn fill(a[q:2*q], 2)\nspawn fill(a[2*q:3*q], 3)\nspawn fill(a[3*q:], 4)\n}\nshow(a)",
            "11223344444",
        ),
        (
            "@scope {\nspawn fill(a[:n], 1)\na[n] = 3\na[n + 1] += 4\n}\nshow(a)",
            "11113400000",
        ),
        (
            "@scope {\nspawn bump(inout a[:n], 1)\na[n] = 3\nio.print(a[n])\n}\nshow(a)",
            "311113000000",
        ),
        (
            "@scope {\nLOOP {\nspawn fill(a[i:i+k], 7)\n}\nspawn fill(a[full:], 9)\n}\nshow(a)",
            "77777777799",
        ),
        (
            "@scope {\nLOOP {\nspawn fill(a[i:i+k], 7)\n}\nspawn bump(inout a[full:], 9)\n}\nshow(a)",
            "77777777799",
        ),
        (
            "@scope {\nvar ch Channel[[]i64] = chan_new(8)\nspawn work(ch)\nspawn work(ch)\nLOOP {\npart := a[i:i+k]\nch.send(move part)\n}\na[full] = 6\nch.close()\n}\nshow(a)",
            "55555555560",
        ),
        (
            "@scope {\nLOOP {\nspawn bump(inout a[i:i+k], 7)\n}\nspawn bump(inout a[full:], 9)\n}\nshow(a)",
            "77777777799",
        ),
        // ช่วงอยู่ใน payload เดียวกับอาร์กิวเมนต์อื่นและค่าคืน
        (
            "var d []i64 = arena_alloc(7)\n@scope {\nt := spawn mix(true, inout a[:n], 3, inout d[0:7])\nio.println(t.join())\n}\nshow(a)",
            "14\n33330000000",
        ),
        ("par2(a[:n], a[n:])\nshow(a)", "11112222222"),
        ("halves(a, 5)\nshow(a)", "11111222222"),
        (
            "l := a[:n]\nr := a[n:]\n@scope {\nspawn fill(l, 1)\nspawn fill(r, 2)\n}\nshow(a)",
            "11112222222",
        ),
        (
            "s := Box { xs: a }\n@scope {\nspawn fill(s.xs[:n], 1)\nspawn fill(s.xs[n:], 2)\n}\nshow(a)",
            "11112222222",
        ),
        // ตัวแม่เขียนช่องที่ task ของรอบก่อนๆ ผ่านไปแล้ว
        (
            "@scope {\nfor var i usize = 0; i < 11; i += 1 {\na[i] = 2\nspawn incr(inout a[i])\n}\n}\nshow(a)",
            "33333333333",
        ),
    ];
    let dir = TempDir::new("ok");
    let mut source = String::new();
    let mut want = String::new();
    for (i, (body, out)) in cases.iter().enumerate() {
        must(std::fs::write(dir.0.join("a.vex"), program(body)), "write");
        let run = dir.vex(&["run", "a.vex"]);
        let got = text(&run.stdout);
        assert!(
            run.status.success() && got.trim() == *out,
            "{body}\n=> {got}{}",
            text(&run.stderr)
        );
        // รวมทุกกรณีไว้ใน binary เดียว เพราะ build แบบ release ช้า
        let main = program(body).replace("func main()", &format!("func case{i}()"));
        let from = if i == 0 {
            0
        } else {
            must(main.find("func case").ok_or("no main"), "split")
        };
        source += &main[from..];
        want += &format!("{out}\n");
    }
    source += "func main() {\n";
    for i in 0..cases.len() {
        source += &format!("    case{i}()\n");
    }
    source += "}\n";
    must(std::fs::write(dir.0.join("all.vex"), source), "write");
    let build = dir.vex(&["build", "--release", "all.vex", "-o", "all"]);
    assert!(build.status.success(), "{}", text(&build.stderr));
    let run = must(Command::new(dir.0.join("all")).output(), "run all");
    assert_eq!(text(&run.stdout), want, "{}", text(&run.stderr));
}

#[test]
fn unproven_ranges_are_rejected_with_the_reason() {
    let unproven = "cannot be proven disjoint";
    let dir = TempDir::new("bad");
    let mut wrong = Vec::new();
    for (body, why) in [
        (
            "@scope {\nspawn fill(a[0:5], 1)\nspawn fill(a[4:], 2)\n}",
            "`a[0:5]` and `a[4:]` cannot be proven disjoint",
        ),
        (
            "@scope {\nspawn fill(a[:m], 1)\nspawn fill(a[m:], 2)\n}",
            "`m` can change, declare it with `:=`",
        ),
        (
            "@scope {\nspawn bump(inout a[:m], 1)\nspawn bump(inout a[m:], 2)\n}",
            "`m` can change",
        ),
        (
            "@scope {\nspawn fill(a[:n], 1)\nspawn fill(b[n:], 2)\n}",
            "from the same variable",
        ),
        (
            "@scope {\nLOOP {\nspawn fill(a[i:i+2*k], 1)\n}\n}",
            "step the loop by the length",
        ),
        (
            "@scope {\nLOOP {\nspawn bump(inout a[i:i+2*k], 1)\n}\n}",
            "step the loop by the length",
        ),
        (
            "@scope {\nspawn first(rows[:1])\nspawn first(rows[1:])\n}",
            "",
        ),
        // `a` ชี้ที่อื่นแล้ว ช่วงเดิมจึงเทียบกันไม่ได้
        (
            "@scope {\nspawn fill(a[n:], 1)\na = b[n:]\nspawn fill(a[:n], 2)\n}",
            "",
        ),
        // การตัดช่วงที่อาจไม่ถูกทำไม่บอกอะไร
        (
            "_ = q > 99 && a[q:2*q].len > 0\n@scope {\nspawn fill(a[:q], 1)\nspawn fill(a[2*q:], 2)\n}",
            unproven,
        ),
        (
            "if q > 99 {\n_ = a[q:2*q]\n}\n@scope {\nspawn fill(a[:q], 1)\nspawn fill(a[2*q:], 2)\n}",
            unproven,
        ),
        ("@scope {\nspawn fill(a[:n], 1)\n_ = a[n-1]\n}", unproven),
        // `i` อาจวนกลับมาทับช่วงเดิม
        (
            "@scope {\nLOOP {\nif i == 3 {\ncontinue\n}\nspawn fill(a[i:i+k], 1)\n}\n}",
            "step the loop",
        ),
        (
            "@scope {\nLOOP {\nif i > 1 {\nspawn fill(a[i:i+k], 1)\n}\n}\n}",
            "step the loop",
        ),
        (
            "@scope {\nLOOP {\nspawn fill(a[i:i+k], 1)\nif i == 3 {\ni -= k\n}\n}\n}",
            "`i` can change",
        ),
        (
            "@scope {\nfor var r = 0; r < 2; r += 1 {\nLOOP {\nspawn fill(a[i:i+k], 1)\n}\n}\n}",
            "step the loop",
        ),
        (
            "@scope {\nfor var r = 0; r < 2; r += 1 {\nspawn fill(a[:n], 1)\nspawn fill(a[n:], 1)\n}\n}",
            "step the loop",
        ),
        (
            "@scope {\nfor var i usize = 0; i + k <= a.len; i += k {\nspawn fill(a[i:i+k], 1)\n}\nspawn fill(a[full:], 2)\n}",
            unproven,
        ),
        ("par2(a[:n+1], a[n:])", "uses `a["),
        // `i64` หารแบบมีเครื่องหมาย
        (
            "v := i64(9)\n@scope {\nspawn fill(a[:usize(v / 2)], 1)\nspawn fill(a[usize(v / 2):], 2)\n}",
            unproven,
        ),
    ] {
        must(std::fs::write(dir.0.join("a.vex"), program(body)), "write");
        let out = dir.vex(&["check", "a.vex"]);
        let log = text(&out.stdout) + &text(&out.stderr);
        if out.status.success() || !log.contains("error[E0204]") || !log.contains(why) {
            wrong.push(format!("{body}\n=> {log}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}
