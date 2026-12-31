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
func two(inout xs []i64, inout ys []i64) {{
    fill(xs, 1)
    fill(ys, 2)
}}
func three(inout xs []i64, inout ys []i64, inout zs []i64) {{
    two(inout xs, inout ys)
    fill(zs, 3)
}}
func swap(inout x i64, inout y i64) {{
    t := x
    x = y
    y = t
}}
func head(inout x i64, inout ys []i64) {{
    x = 5
    fill(ys, 6)
}}
func copy(xs []i64, inout ys []i64) {{
    ys[0] = xs[0] + 7
}}
func move_on(inout x usize) i64 {{
    x = 1
    return 0
}}
func cut(inout xs []i64) usize {{
    xs = xs[1:]
    return xs.len
}}
func mid(inout xs []i64, v i64, inout ys []i64) {{
    fill(xs, v)
    fill(ys, v)
}}
func deep(inout xs [][]i64, inout ys [][]i64) {{
    xs[0][0] = 1
    ys[0][0] = 2
}}
func sort(inout xs []i64) {{
    if xs.len < 2 {{
        return
    }}
    for var i usize = 0; i + 1 < xs.len; i += 1 {{
        if xs[i] > xs[i + 1] {{
            swap(inout xs[i], inout xs[i + 1])
        }}
    }}
    sort(inout xs[:xs.len - 1])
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
        // ในการเรียกเดียว (`D-051`)
        ("two(inout a[:n], inout a[n:])\nshow(a)", "11112222222"),
        ("two(inout a[n:], inout a[:n])\nshow(a)", "22221111111"),
        ("two(inout a[:4], inout a[4:])\nshow(a)", "11112222222"),
        ("two(inout a[0:2], inout a[3:4])\nshow(a)", "11020000000"),
        (
            "two(inout a[:a.len / 2], inout a[a.len / 2:])\nshow(a)",
            "11111222222",
        ),
        ("two(inout a[:n], inout a[n + 1:])\nshow(a)", "11110222222"),
        ("head(inout a[n], inout a[n + 1:])\nshow(a)", "00005666666"),
        (
            "three(inout a[:2], inout a[2:n], inout a[n:])\nshow(a)",
            "11223333333",
        ),
        (
            "a[0] = 8\nswap(inout a[0], inout a[1])\nshow(a)",
            "08000000000",
        ),
        (
            "a[4] = 8\nvar i = m\nswap(inout a[i], inout a[i + 1])\ni += 2\nswap(inout a[i - 1], inout a[i])\nshow(a)",
            "00000080000",
        ),
        (
            "for var i usize = 0; i < a.len; i += 1 {\na[i] = i64(i * 7 % 11 % 10)\n}\nsort(inout a)\nshow(a)",
            "00123456789",
        ),
        ("two(inout a[:m], inout a[m:])\nshow(a)", "11112222222"),
        (
            "m += 1\ntwo(inout a[:m], inout a[m:])\nm = 2\ntwo(inout a[:m], inout a[m:])\nshow(a)",
            "11222222222",
        ),
        ("a[0] = 1\ncopy(a[:n], inout a[n:])\nshow(a)", "10008000000"),
        (
            "var s = Box { xs: a }\ntwo(inout s.xs[:n], inout s.xs[n:])\nshow(a)",
            "11112222222",
        ),
        (
            "@scope {\nspawn two(inout a[:n], inout a[n:q * 3])\nspawn fill(a[q * 3:], 3)\n}\nshow(a)",
            "11112233333",
        ),
        // `a` ชี้ที่อื่นก่อนหน้านี้ แต่ไม่ใช่ระหว่างการเรียก
        (
            "a = a[1:]\ntwo(inout a[:a.len / 2], inout a[a.len / 2:])\nshow(b)",
            "01111122222",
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
        // ในการเรียกเดียว (`D-051`)
        (
            "two(inout a[:5], inout a[4:])",
            "`a[:5]` and `a[4:]` cannot be proven disjoint",
        ),
        ("two(inout a[:n + 1], inout a[n:])", unproven),
        ("swap(inout a[m], inout a[m])", unproven),
        ("swap(inout a[m], inout a[n])", unproven),
        ("two(inout a[:n], inout a[q:])", unproven),
        (
            "two(inout a[:usize(first(rows))], inout a[usize(first(rows)):])",
            unproven,
        ),
        (
            "mid(inout a[:m], move_on(inout m), inout a[m:])",
            "`m` can change",
        ),
        ("p := &m\ntwo(inout a[:m], inout a[m:])", "`m` can change"),
        (
            "mid(inout a[:n], mix(true, inout a, 1, inout b), inout a[n:])",
            "",
        ),
        // `a` เลื่อนไประหว่างคำนวณอาร์กิวเมนต์ `a[:n]` จึงทับของเดิม
        ("two(inout a[n:cut(inout a)], inout a[:n])", ""),
        ("two(inout a[:n], inout a)", ""),
        ("two(inout a[1:][:2], inout a[4:])", ""),
        ("deep(inout rows[:1], inout rows[1:])", ""),
        ("copy(a[:n + 1], inout a[n:])", unproven),
        // ขอบที่รู้ก่อน `b` ชี้ที่อื่นใช้กับ `b` ตัวใหม่ไม่ได้
        (
            "_ = b[:n]\nb = b[:2]\ntwo(inout a[:n], inout a[b.len:])",
            unproven,
        ),
        (
            "@scope {\nspawn two(inout a[:n], inout a[n:])\nspawn fill(a[3:5], 1)\n}",
            unproven,
        ),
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

/// ทุกคู่ของขอบ: คู่ที่ผ่านการตรวจต้องไม่ทับกันจริงตอนรัน และคู่ที่ถูกปฏิเสธเพราะทับกันต้องมี (`D-051`)
#[test]
fn accepted_calls_never_overlap() {
    const EDGES: [&str; 6] = ["", "n", "n + 1", "m", "m - 1", "a.len / 2"];
    let mut calls = Vec::new();
    for x in EDGES {
        for y in EDGES {
            for z in EDGES {
                for w in EDGES {
                    calls.push((x, y, z, w));
                }
            }
        }
    }
    let source = |calls: &[(&str, &str, &str, &str)]| {
        let mut out = String::from(
            "package main\nuse std/io\nfunc two(inout x []i64, inout y []i64) i64 {\n    for var i usize = 0; i < x.len; i += 1 { x[i] = 1 }\n    for var i usize = 0; i < y.len; i += 1 { y[i] = 2 }\n    var bad = 0\n    for var i usize = 0; i < x.len; i += 1 { if x[i] != 1 { bad = 1 } }\n    return bad\n}\nfunc ok(x usize, y usize, n usize) bool { return x <= y && y <= n }\n",
        );
        // การเรียกของ `c{i}` อยู่บรรทัดเดียว จึงหาตัวที่ถูกปฏิเสธจากเลขบรรทัดได้
        for (i, (x, y, z, w)) in calls.iter().enumerate() {
            let from = |e: &str| if e.is_empty() { "0" } else { e }.to_string();
            let to = |e: &str| if e.is_empty() { "a.len" } else { e }.to_string();
            out += &format!(
                "func c{i}(p []i64, n usize, k usize) i64 {{ var a = p; var m = k; if !ok({}, {}, a.len) || !ok({}, {}, a.len) {{ return 0 }}; return two(inout a[{x}:{y}], inout a[{z}:{w}]) }}\n",
                from(x),
                to(y),
                from(z),
                to(w),
            );
        }
        out
    };
    let dir = TempDir::new("pairs");
    must(
        std::fs::write(dir.0.join("a.vex"), source(&calls) + "func main() { }\n"),
        "write",
    );
    let log = text(&dir.vex(&["check", "a.vex"]).stderr);
    assert_eq!(
        log.matches("error[").count(),
        log.matches("error[E0204]").count(),
        "{log}"
    );
    let head = source(&[]).lines().count() + 1;
    let rejected: std::collections::BTreeSet<usize> = log
        .split("a.vex:")
        .skip(1)
        .filter_map(|rest| rest.split(':').next()?.parse::<usize>().ok())
        .map(|line| line - head)
        .collect();
    let accepted: Vec<_> = (calls.iter().enumerate())
        .filter(|(i, _)| !rejected.contains(i))
        .map(|(_, call)| *call)
        .collect();
    assert!(accepted.contains(&("", "n", "n", "")) && accepted.contains(&("m", "", "", "m - 1")));
    assert!(!accepted.contains(&("", "n", "m", "")) && !accepted.contains(&("", "", "", "")));

    let mut run = source(&accepted)
        + "func main() {\n    @arena(1KB) {\n        var a []i64 = arena_alloc(7)\n        for var n usize = 0; n < 8; n += 1 {\n            for var m usize = 1; m < 8; m += 1 {\n                for var len usize = 0; len < 8; len += 1 {\n";
    for (i, call) in accepted.iter().enumerate() {
        run += &format!(
            "if c{i}(a[:len], n, m) != 0 {{ io.println(\"overlap [{}:{}] [{}:{}]\") }}\n",
            call.0, call.1, call.2, call.3
        );
    }
    run += "                }\n            }\n        }\n        io.println(\"done\")\n    }\n}\n";
    must(std::fs::write(dir.0.join("b.vex"), run), "write");
    let out = dir.vex(&["run", "b.vex"]);
    assert_eq!(text(&out.stdout), "done\n", "{}", text(&out.stderr));
}
