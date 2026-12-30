//! ตารางอายุหน่วยความจำของ `D-037`: ทุกชนิดค่า × ทุกเส้นทาง × ทุกทางออกจาก `@arena`
//!
//! แต่ละกรณีรันสองครั้งด้วยโปรแกรมเดียวกัน ต่างกันแค่ค่าเริ่มต้น: ค่าใน `@arena` ต้องเป็น `E0209`
//! และคู่ปลอดภัย (ค่าของผู้เรียก) ต้องผ่าน จึงรู้ว่าถูกปฏิเสธเพราะอายุจริง ไม่ใช่เพราะโปรแกรมเขียนผิด
//!
//! ฟีเจอร์ที่เพิ่มชนิดซึ่งถือหน่วยความจำได้ หรือเพิ่มทางออกใหม่ ต้องเพิ่มแถวในตารางนี้

use vex_lexer::tokenize;
use vex_parser::parse;
use vex_sema::{CheckOptions, check_with_options};

/// `(ชนิด, ค่าใน arena ชั้นใน, ค่าที่ผู้เรียกเป็นเจ้าของ)`
const TYPES: &[(&str, &str, &str)] = &[
    ("str", "arena_str(\"in\")", "\"lit\""),
    ("[]u8", "ib", "pb"),
    ("[]str", "is", "ps"),
    ("[][]str", "iss", "pss"),
    ("*mut u8", "&ib[0]", "&pb[0]"),
    ("S", "S { m: arena_str(\"in\") }", "S { m: \"lit\" }"),
    ("E", "E.M(arena_str(\"in\"))", "E.M(\"lit\")"),
    ("Result[str, i64]", "Ok(arena_str(\"in\"))", "Ok(\"lit\")"),
];

/// ทางที่ค่า `%X` เดินมาถึงตัวแปร `v`; `%L` คือค่าของผู้เรียก
const PATHS: &[(&str, &str)] = &[
    ("direct", "var v %T = %X"),
    ("call", "var a %T = %X\n v := id(a)"),
    ("generic", "var a %T = %X\n v := gen(a)"),
    ("field", "var a %T = %X\n h := H { f: a }\n v := h.f"),
    ("try", "var a %T = %X\n v := unwrap(a)"),
    (
        "match",
        "var a %T = %X\n var v %T = %L\n match wrap(a) {\n Ok(q) { v = q }\n Err(z) { }\n }",
    ),
    (
        "branch",
        "var a %T = %X\n var v %T = %L\n if ib.len > 2 { v = a }",
    ),
    (
        "loop",
        "var a %T = %X\n var v %T = %L\n var w %T = %L\n for var k i64 = 0; k < 3; k = k + 1 {\n v = w\n w = a\n }",
    ),
    ("inout", "var a %T = %X\n var v %T = %L\n set(inout v, a)"),
    (
        "pointer",
        "var a %T = %X\n var v %T = %L\n var p = &v\n unsafe { *p = a }",
    ),
    ("slice", SLICE_PATH),
    ("vec", VEC_PATH),
];

const SLICE_PATH: &str = "var a []%T = arena_alloc(1)\n a[0] = %X\n b := a[0:1]\n v := b[0]";
const VEC_PATH: &str =
    "var a %T = %X\n var c Vec[%T] = collections.vec_new(1)\n c.push(a)\n v := first(c)";

/// อ่านค่าอายุยาวออกจากที่เก็บชั้นในยังถูกปฏิเสธเกินจริง (`KL-008`)
const TOO_STRICT_PATHS: &[&str] = &["slice", "vec"];

/// ทางออก: `(ชื่อ, ชนิดที่ `f` คืน, คำสั่งที่พา `v` ออก, บรรทัดท้ายของ `f`)`
const EXITS: &[(&str, &str, &str, &str)] = &[
    ("return", "%T", "return v", "return %L"),
    (
        "return Ok",
        "Result[%T, i64]",
        "return Ok(v)",
        "return Err(1)",
    ),
    (
        "return Err",
        "Result[i64, %T]",
        "return Err(v)",
        "return Ok(1)",
    ),
    (
        "return struct",
        "H",
        "return H { f: v }",
        "return H { f: %L }",
    ),
    ("try", "Result[i64, %T]", "_ = fail(v)?", "return Ok(1)"),
    (
        "match Err",
        "Result[i64, %T]",
        "match fail(v) {\n Ok(q) { }\n Err(e) { return Err(e) }\n }",
        "return Ok(1)",
    ),
    ("variable", "i64", "ov = v", "return 1"),
    ("element", "i64", "oe[0] = v", "return 1"),
    ("alias", "i64", "al := oe\n al[0] = v", "return 1"),
    ("field", "i64", "oh.f = v", "return 1"),
    ("pointer", "i64", "unsafe { *op = v }", "return 1"),
    ("defer", "i64", "defer { ov = v }", "return 1"),
    ("vec", "i64", "oc.push(v)", "return 1"),
    ("map", "i64", "om.insert(\"k\", v)", "return 1"),
    ("slotmap", "i64", "_ = os.Insert(v)", "return 1"),
    ("parameter", "i64", "pv = v", "return 1"),
    ("parameter element", "i64", "pe[0] = v", "return 1"),
    ("parameter alias", "i64", "al := pe\n al[0] = v", "return 1"),
    ("inout", "i64", "set(inout ov, v)", "return 1"),
    ("inout element", "i64", "put(inout oe, v)", "return 1"),
    ("inout range", "i64", "put(inout oe[0:1], v)", "return 1"),
    ("inout pointer", "i64", "set_at(inout op, v)", "return 1"),
    ("inout vec", "i64", "push(inout oc, v)", "return 1"),
];

const TEMPLATE: &str = r#"package main
use std/collections

type S struct {
    m str
}

type E enum {
    None
    M(str)
}

type H struct {
    f %T
}

func id(v %T) %T { return v }
func gen[A](v A) A { return v }
func wrap(v %T) Result[%T, i64] { return Ok(v) }
func fail(v %T) Result[i64, %T] { return Err(v) }
func pass(v %T) Result[%T, i64] {
    x := wrap(v)?
    return Ok(x)
}
func unwrap(v %T) %T {
    match pass(v) {
        Ok(q) { return q }
        Err(e) { return v }
    }
}
func first(c Vec[%T]) %T {
    match c.get(0) {
        Ok(q) { return q }
        Err(e) { return first(c) }
    }
}
func set(inout t %T, v %T) { t = v }
func set_at(inout p *mut %T, v %T) { unsafe { *p = v } }
func put(inout b []%T, v %T) { b[0] = v }
func push(inout c Vec[%T], v %T) { c.push(v) }

func f(pb []u8, ps []str, inout pss [][]str, inout pv %T, inout pe []%T) %R {
    @arena(4096) {
        var ov %T = %L
        var oe []%T = arena_alloc(1)
        var oh = H { f: %L }
        var op = &oe[0]
        var oc Vec[%T] = collections.vec_new(1)
        var om Map[str, %T] = collections.map_new(1)
        var os SlotMap[%T] = slotmap_new(1)
        @arena(1024) {
            var ib []u8 = arena_alloc(4)
            var is []str = arena_alloc(1)
            var iss [][]str = arena_alloc(1)
            %PATH
            %EXIT
        }
    }
    %TAIL
}

func main() i32 { return 0 }
"#;

/// รหัส error ทั้งหมดของโปรแกรม หรือว่างเมื่อผ่าน
fn codes(src: &str) -> Vec<&'static str> {
    let tokens = match tokenize("matrix.vex", src) {
        Ok(t) => t,
        Err(e) => panic!("lexer: {}\n{src}", e.message_en),
    };
    let ast = match parse("matrix.vex", &tokens) {
        Ok(a) => a,
        Err(e) => panic!("parser: {}\n{src}", e.message_en),
    };
    match check_with_options(ast, CheckOptions::dev()) {
        Ok(_) => Vec::new(),
        Err(ds) => ds.iter().map(|d| d.code).collect(),
    }
}

fn is_escape(codes: &[&str]) -> bool {
    !codes.is_empty() && codes.iter().all(|c| *c == "E0209")
}

/// รายงานทุกกรณีที่ผิดพร้อมกัน จะได้เห็นว่าหลุดทั้งแถวหรือทั้งคอลัมน์
fn assert_none(failures: &[String]) {
    let shown = failures.iter().take(20).cloned().collect::<Vec<_>>();
    assert!(
        failures.is_empty(),
        "{} case(s) failed:\n{}",
        failures.len(),
        shown.join("\n")
    );
}

#[test]
fn every_exit_checks_every_type_and_path() {
    let mut failures = Vec::new();
    let mut ran = 0;
    for (ty, inner, outer) in TYPES {
        for (path_name, path) in PATHS {
            for (exit_name, ret, exit, tail) in EXITS {
                let program = |value: &str| {
                    TEMPLATE
                        .replace("%PATH", path)
                        .replace("%EXIT", exit)
                        .replace("%TAIL", tail)
                        .replace("%R", ret)
                        .replace("%X", value)
                        .replace("%L", outer)
                        .replace("%T", ty)
                };
                let name = format!("{ty} via {path_name} out by {exit_name}");
                let got = codes(&program(inner));
                if !is_escape(&got) {
                    failures.push(format!("escaped: {name}: {got:?}"));
                }
                let got = codes(&program(outer));
                if TOO_STRICT_PATHS.contains(path_name) {
                    // ผ่านแล้วแปลว่าข้อจำกัดหายไป ให้ลบเส้นทางนี้ออกจาก `TOO_STRICT_PATHS`
                    if !is_escape(&got) {
                        failures.push(format!("KL-008 no longer applies: {name}: {got:?}"));
                    }
                } else if !got.is_empty() {
                    failures.push(format!("rejected safe twin: {name}: {got:?}"));
                }
                ran += 1;
            }
        }
    }
    assert_none(&failures);
    assert_eq!(ran, TYPES.len() * PATHS.len() * EXITS.len());
    assert!(ran >= 2200, "the matrix must not shrink: {ran}");
}

const SPECIAL: &str = r#"package main
use std/collections
use std/text

type S struct {
    m str
}

type E enum {
    None
    M(str)
}

type V struct {
    v Vec[str]
}

type P struct {
    p *mut str
}

type B struct {
    b []str
}

type N struct {
    h B
}

func fail(s str) Result[i64, str] { return Err(s) }
func wrap(b []str) Result[[]str, i64] { return Ok(b) }
func same(p *mut str) *mut str { return p }
func store(inout h B, s str) { h.b[0] = s }
func store_deep(inout n N, s str) { n.h.b[0] = s }
func store_vec(inout h V, s str) { h.v.push(s) }
func grow(move v Vec[str], s str) Vec[str] {
    var q = v
    q.push(s)
    return q
}

func main() i32 {
    @arena(4096) {
        var o []str = arena_alloc(2)
        var ov str = "outer"
        var c Vec[str] = collections.vec_new(4)
        var m Map[str, str] = collections.map_new(4)
        var v = V { v: collections.vec_new(4) }
        var b = B { b: o }
        var n = N { h: b }
        var p = P { p: &o[0] }
        @arena(1024) {
            s := %X
            %BODY
        }
    }
    return 0
}
"#;

#[test]
fn unusual_exits_follow_the_same_rule() {
    let mut failures = Vec::new();
    for body in [
        // ที่เก็บที่ซ้อนอยู่ในที่เก็บอื่น
        "m.insert(s, \"v\")",
        "v.v.push(s)",
        "n.h.b[0] = s",
        "unsafe { *p.p = s }",
        "o[0:1][0] = s",
        // ชื่ออื่นของหน่วยความจำชั้นนอก
        "g := n\n g.h.b[0] = s",
        "match wrap(o) {\n Ok(q) { q[0] = s }\n Err(e) { }\n }",
        "var t Vec[B] = collections.vec_new(1)\n t.push(b)\n match t.get(0) {\n Ok(q) { q.b[0] = s }\n Err(e) { }\n }",
        "var t Map[str, []str] = collections.map_new(1)\n t.insert(\"k\", o)\n match t.get(\"k\") {\n Ok(q) { q[0] = s }\n Err(e) { }\n }",
        // ผ่าน pointer
        "var q = &ov\n r := q\n unsafe { *r = s }",
        "r := same(&ov)\n unsafe { *r = s }",
        "var q []*mut str = arena_alloc(1)\n q[0] = &ov\n unsafe { *q[0] = s }",
        "var q = &b.b\n unsafe { (*q)[0] = s }",
        "var q S = S { m: \"a\" }\n var r = &q\n unsafe { (*r).m = s }\n ov = q.m",
        // ผ่านฟังก์ชัน
        "store(inout b, s)",
        "store_deep(inout n, s)",
        "store_vec(inout v, s)",
        "c = grow(move c, s)",
        // นิพจน์ที่ส่งค่าเดิมต่อ
        "ov = unsafe { s }",
        "ov = dbg(s)",
        "ov = s[0:1]",
        "ov = text.nfc(s)",
        "z := E.M(s)\n match z {\n M(q) { ov = q }\n None { }\n }",
        "match fail(s) {\n Ok(q) { }\n Err(e) { o[0] = e }\n }",
        // ค่ามาถึงในรอบหลังๆ ของลูป
        "var x str = \"x\"\n var y str = \"x\"\n for var k i64 = 0; k < 4; k = k + 1 {\n o[0] = y\n y = x\n x = s\n }",
        "defer { o[0] = s }",
    ] {
        let got = codes(
            &SPECIAL
                .replace("%BODY", body)
                .replace("%X", "arena_str(\"in\")"),
        );
        if !is_escape(&got) {
            failures.push(format!("escaped: {body}: {got:?}"));
        }
        let got = codes(&SPECIAL.replace("%BODY", body).replace("%X", "\"lit\""));
        if !got.is_empty() {
            failures.push(format!("rejected safe twin: {body}: {got:?}"));
        }
    }
    assert_none(&failures);
}

/// ฟังก์ชันที่เก็บของพารามิเตอร์หนึ่งลงในอีกตัว ผิดที่หัวฟังก์ชันจนกว่าจะประกาศ `inout` (`D-033`)
#[test]
fn storing_one_parameter_in_another_needs_inout() {
    let mut failures = Vec::new();
    for (params, body) in [
        ("%M b []str, s str", "b[0] = s"),
        ("%M b []str, s str", "var q = b\n q[0] = s"),
        ("%M b []str, s str", "var q = b\n put(inout q, s)"),
        ("%M b [][]str, s []str", "b[0] = s"),
        ("%M h B, s str", "h.b[0] = s"),
        ("%M p *mut str, s str", "unsafe { *p = s }"),
        ("%M b []str, h B", "b[0] = h.b[0]"),
    ] {
        let program = |mode: &str| {
            format!(
                "package main\ntype B struct {{\n    b []str\n}}\nfunc put(inout b []str, s str) {{ b[0] = s }}\nfunc f({}) {{\n    {body}\n}}\nfunc main() i32 {{ return 0 }}\n",
                params.replace("%M", mode)
            )
        };
        let got = codes(&program(""));
        if !is_escape(&got) {
            failures.push(format!(
                "accepted without inout: ({params}) {body}: {got:?}"
            ));
        }
        let got = codes(&program("inout"));
        if !got.is_empty() {
            failures.push(format!("rejected with inout: ({params}) {body}: {got:?}"));
        }
    }
    assert_none(&failures);
}

/// ผลลัพธ์ชี้ของอาร์กิวเมนต์ได้เมื่อมีชนิดที่ถือหน่วยความจำร่วมกันเท่านั้น (`D-036`)
#[test]
fn results_point_only_into_arguments_that_share_a_type() {
    let mut failures = Vec::new();
    for (arg_ty, arg, ret_ty, escapes) in [
        ("str", "s", "str", true),
        ("[]str", "words", "str", true),
        ("str", "s", "B", true),
        ("[]str", "words", "B", true),
        ("[]u8", "bytes", "[]u8", true),
        ("*mut u8", "&bytes[0]", "str", true),
        ("[]u8", "bytes", "str", false),
        ("[]u8", "bytes", "B", false),
        ("str", "s", "[]u8", false),
        ("[]i64", "nums", "[]u8", false),
        ("i64", "nums[0]", "str", false),
    ] {
        for exit in ["return make(ARG)", "v := make(ARG)\n return v"] {
            let src = format!(
                "package main\ntype B struct {{\n    b []str\n}}\nfunc make(v {arg_ty}) {ret_ty} {{ return make(v) }}\nfunc f() {ret_ty} {{\n    @arena(1024) {{\n        s := arena_str(\"in\")\n        var words []str = arena_alloc(1)\n        var bytes []u8 = arena_alloc(1)\n        var nums []i64 = arena_alloc(1)\n        {}\n    }}\n}}\nfunc main() i32 {{ return 0 }}\n",
                exit.replace("ARG", arg)
            );
            let got = codes(&src);
            if escapes != is_escape(&got) || !escapes && !got.is_empty() {
                failures.push(format!("{arg_ty} -> {ret_ty} ({exit}): {got:?}"));
            }
        }
    }
    assert_none(&failures);
}
