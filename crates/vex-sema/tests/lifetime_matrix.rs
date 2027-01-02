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

/// `(ชนิด, เส้นทาง)` ที่ยังถูกปฏิเสธเกินจริง: ฟังก์ชันที่คืน raw pointer อาจชี้ของอาร์กิวเมนต์ใดก็ได้ (`D-036`)
const TOO_STRICT: &[(&str, &str)] = &[("*mut u8", "vec")];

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

func f(pb []u8, inout ps []str, inout pss [][]str, inout pv %T, inout pe []%T) %R {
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
                if TOO_STRICT.contains(&(*ty, *path_name)) {
                    // ผ่านแล้วแปลว่าข้อจำกัดหายไป ให้ลบแถวนี้ออกจาก `TOO_STRICT`
                    if !is_escape(&got) {
                        failures.push(format!("no longer too strict: {name}: {got:?}"));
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

type K struct {
    kids []K
    m str
}

func adopt(a []K, inout b []K) []K {
    b[0].kids = a
    return b
}
func same_kids(a []K) []K { return a }
func fail(s str) Result[i64, str] { return Err(s) }
func wrap(b []str) Result[[]str, i64] { return Ok(b) }
func same(p *mut str) *mut str { return p }
func put(inout b []str, s str) { b[0] = s }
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
        "ov = unsafe {\n t := s\n t\n }",
        "ov = unsafe {\n t := s\n t[1:]\n }",
        "o[0] = unsafe {\n var t []str = arena_alloc(1)\n t[0] = s\n t[0]\n }",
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
        // ยังไม่มีข้อความใดถูกเก็บลงไป จึงไม่มีอะไรหลุด
        ("[]str", "empty", "str", false),
        ("[]u8", "bytes", "str", false),
        ("[]u8", "bytes", "B", false),
        ("str", "s", "[]u8", false),
        ("[]i64", "nums", "[]u8", false),
        ("i64", "nums[0]", "str", false),
    ] {
        for exit in ["return make(ARG)", "v := make(ARG)\n return v"] {
            let src = format!(
                "package main\ntype B struct {{\n    b []str\n}}\nfunc make(v {arg_ty}) {ret_ty} {{ return make(v) }}\nfunc f() {ret_ty} {{\n    @arena(1024) {{\n        s := arena_str(\"in\")\n        var empty []str = arena_alloc(1)\n        var words []str = arena_alloc(1)\n        words[0] = s\n        var bytes []u8 = arena_alloc(1)\n        var nums []i64 = arena_alloc(1)\n        {}\n    }}\n}}\nfunc main() i32 {{ return 0 }}\n",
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

/// ฟังก์ชันเก็บอาร์กิวเมนต์ลงใน `inout` หรือ `Channel` ได้เมื่อมีชนิดที่ถือหน่วยความจำร่วมกันเท่านั้น
#[test]
fn calls_store_only_what_the_target_type_can_hold() {
    let mut failures = Vec::new();
    for (target_ty, target, arg_ty, arg, escapes) in [
        // เก็บได้ จึงต้องปฏิเสธ
        ("inout []u8", "inout ob", "[]u8", "bytes", true),
        ("inout Vec[str]", "inout ovs", "str", "s", true),
        ("inout Vec[str]", "inout ovs", "[]str", "words", true),
        ("inout Vec[[]u8]", "inout ovb", "[]u8", "bytes", true),
        ("inout W", "inout w", "str", "s", true),
        ("inout E", "inout e", "str", "s", true),
        ("inout []str", "inout os", "S", "S { m: s }", true),
        ("inout []str", "inout os", "E", "E.M(s)", true),
        ("inout []u8", "inout ob", "*mut u8", "&bytes[0]", true),
        ("inout Vec[u8]", "inout ov", "*mut u8", "&bytes[0]", true),
        ("inout *mut u8", "inout op", "str", "s", true),
        ("Channel[str]", "oc", "str", "s", true),
        ("Channel[str]", "oc", "S", "S { m: s }", true),
        // เก็บไม่ได้ จึงต้องผ่าน
        ("inout Vec[u8]", "inout ov", "str", "s", false),
        ("inout Vec[u8]", "inout ov", "[]u8", "bytes", false),
        ("inout Vec[u8]", "inout ov", "[]str", "words", false),
        ("inout Vec[u8]", "inout ov", "S", "S { m: s }", false),
        ("inout Vec[u8]", "inout ov", "E", "E.M(s)", false),
        ("inout Vec[u8]", "inout n.v", "str", "s", false),
        ("inout N", "inout n", "str", "s", false),
        ("inout Map[i64, i64]", "inout om", "str", "s", false),
        ("inout []u8", "inout ob", "str", "s", false),
        ("inout []i64", "inout oi", "[]u8", "bytes", false),
        ("inout str", "inout ot", "[]u8", "bytes", false),
        ("Channel[str]", "oc", "[]u8", "bytes", false),
    ] {
        let (mode, ty) = target_ty
            .strip_prefix("inout ")
            .map_or(("", target_ty), |t| ("inout ", t));
        // ฟังก์ชัน generic รับ container ตรงๆ ไม่ได้ (`E0212`)
        let container = ty.starts_with("Vec") || ty.starts_with("Map");
        for (generics, param) in [("", arg_ty), ("[A]", "A")] {
            if container && !generics.is_empty() {
                continue;
            }
            let src = format!(
                r#"package main
use std/collections

type S struct {{
    m str
}}

type E enum {{
    None
    M(str)
}}

type N struct {{
    v Vec[u8]
}}

type W struct {{
    v Vec[u8]
    m str
}}

func put{generics}({mode}t {ty}, a {param}) {{ }}

func main() i32 {{
    @arena(4096) {{
        var ob []u8 = arena_alloc(4)
        var os []str = arena_alloc(1)
        var oi []i64 = arena_alloc(1)
        var ot str = "lit"
        var op = &ob[0]
        var ov Vec[u8] = collections.vec_new(1)
        var ovs Vec[str] = collections.vec_new(1)
        var ovb Vec[[]u8] = collections.vec_new(1)
        var om Map[i64, i64] = collections.map_new(1)
        var n = N {{ v: collections.vec_new(1) }}
        var w = W {{ v: collections.vec_new(1), m: "lit" }}
        var e = E.None
        var oc Channel[str] = chan_new(1)
        @arena(1024) {{
            s := arena_str("in")
            var words []str = arena_alloc(1)
            words[0] = s
            var bytes []u8 = arena_alloc(1)
            put({target}, {arg})
        }}
    }}
    return 0
}}
"#
            );
            let got = codes(&src);
            if escapes != is_escape(&got) || !escapes && !got.is_empty() {
                failures.push(format!("{arg_ty} into {target_ty}{generics}: {got:?}"));
            }
        }
    }
    assert_none(&failures);
}

/// ใน `f` เองก็เช่นกัน: ส่งพารามิเตอร์คู่กันได้เมื่อปลายทางเก็บมันไม่ได้ (`D-033`)
#[test]
fn parameters_pass_beside_targets_that_cannot_hold_them() {
    for (value, escapes) in [("[]u8", false), ("str", true)] {
        let src = format!(
            "package main\nfunc put(inout b []str, s {value}) {{ }}\nfunc f(b []str, s {value}) {{\n    var q = b\n    put(inout q, s)\n}}\nfunc main() i32 {{ return 0 }}\n"
        );
        let got = codes(&src);
        assert_eq!(is_escape(&got), escapes, "[]str beside {value}: {got:?}");
        assert!(escapes || got.is_empty(), "{got:?}");
    }
}

/// ส่งชื่ออื่นของพารามิเตอร์เป็น `inout` ได้เมื่อสิ่งที่ฟังก์ชันย้ายข้ามช่องได้อยู่ในหน่วยความจำก้อนเดียว (`D-033` ข้อ 2)
#[test]
fn another_name_of_a_parameter_passes_as_inout() {
    let mut failures = Vec::new();
    for (param, value, ty, escapes) in [
        ("b []str", "b", "[]str", false),
        ("b [][]u8", "b", "[][]u8", false),
        ("b []S", "b", "[]S", false),
        ("b [][]i64", "b[0:1]", "[][]i64", false),
        ("n N", "n.b", "[][]u8", false),
        // ชั้นในหลายก้อนอาจมาจากคนละ arena (`D-033` ข้อ 4)
        ("b [][]str", "b", "[][]str", true),
        ("b [][][]u8", "b", "[][][]u8", true),
        ("b []T", "b", "[]T", true),
        ("n N", "n", "N", true),
        // ของพารามิเตอร์อื่น
        ("b [][]u8, s []u8", "b", "[][]u8, x []u8", true),
    ] {
        let extra = if param.contains(", s") { ", s" } else { "" };
        let src = format!(
            "package main\ntype S struct {{\n    m str\n}}\ntype T struct {{\n    w []str\n}}\ntype N struct {{\n    b [][]u8\n    c []u8\n}}\nfunc put(inout t {ty}) {{ }}\nfunc f({param}) {{\n    var q = {value}\n    put(inout q{extra})\n}}\nfunc main() i32 {{ return 0 }}\n"
        );
        let got = codes(&src);
        if escapes != is_escape(&got) || !escapes && !got.is_empty() {
            failures.push(format!("{param}: {value}: {got:?}"));
        }
    }
    assert_none(&failures);
}

/// เมื่อมี raw pointer ชนิดของการจองพิสูจน์อะไรไม่ได้ เพราะแปลงเป็นชนิดใดก็ได้ (`P1`)
#[test]
fn allocation_types_prove_nothing_through_raw_pointers() {
    let mut failures = Vec::new();
    for body in [
        "ov = text_at(&bytes[0])",
        "p := &bytes[0]\n ov = text_at(p)",
        "ov = text_of(Q { p: &bytes[0], b: bytes })",
        "qs[0] = Q { p: &bytes[0], b: bytes }\n ov = texts_of(qs)[0]",
        "var ks []K = arena_alloc(1)\n ov = text_in(&ks[0])",
        "var ks []K = arena_alloc(1)\n u := same(ks)\n ov = text_in(&u[0])",
    ] {
        let src = format!(
            r#"package main
type Q struct {{
    p *mut u8
    b []u8
}}
type K struct {{
    kids []K
    m str
}}
func same(k []K) []K {{ return k }}
func text_at(p *mut u8) str {{ return text_at(p) }}
func text_in(p *mut K) str {{ return text_in(p) }}
func text_of(q Q) str {{ return text_of(q) }}
func texts_of(q []Q) []str {{ return texts_of(q) }}
func main() i32 {{
    @arena(4096) {{
        var ov str = "lit"
        @arena(1024) {{
            var bytes []u8 = arena_alloc(4)
            var qs []Q = arena_alloc(1)
            {body}
        }}
    }}
    return 0
}}
"#
        );
        let got = codes(&src);
        if !is_escape(&got) {
            failures.push(format!("escaped: {body}: {got:?}"));
        }
    }
    assert_none(&failures);
}

/// ที่เก็บชั้นในคืนของชั้นนอกออกไปได้ แต่ถ้ามีของชั้นในปนอยู่แม้ชิ้นเดียวต้องปฏิเสธ
#[test]
fn reading_inner_storage_follows_what_was_stored() {
    let mut failures = Vec::new();
    for body in [
        "var t []str = arena_alloc(2)\n t[0] = \"lit\"\n t[1] = s\n ov = t[0]",
        "var t []str = arena_alloc(1)\n var u = t\n u[0] = s\n ov = t[0]",
        "var t []str = arena_alloc(1)\n u := t[0:1]\n u[0] = s\n ov = t[0]",
        "var t []str = arena_alloc(1)\n p := &t[0]\n unsafe { *p = s }\n ov = t[0]",
        "var t []str = arena_alloc(1)\n p := &t\n unsafe { (*p)[0] = s }\n ov = t[0]",
        "var t [][]str = arena_alloc(1)\n var u []str = arena_alloc(1)\n t[0] = u\n u[0] = s\n ov = t[0][0]",
        "var t [][]str = arena_alloc(1)\n var u []str = arena_alloc(1)\n t[0] = u\n t[0][0] = s\n ov = u[0]",
        "var t []S = arena_alloc(1)\n t[0].m = s\n ov = t[0].m",
        "var t = B { b: arena_alloc(1) }\n t.b[0] = s\n ov = t.b[0]",
        "var t = B { b: arena_alloc(1) }\n store(inout t, s)\n ov = t.b[0]",
        "var t []str = arena_alloc(1)\n put(inout t, s)\n ov = t[0]",
        "var t []str = arena_alloc(1)\n var u = t\n put(inout t, s)\n ov = u[0]",
        "var t []str = arena_alloc(1)\n put(inout t[0:1], s)\n ov = t[0]",
        "var t [][]str = arena_alloc(1)\n t[0] = arena_alloc(1)\n put(inout t[0], s)\n ov = t[0][0]",
        "var u []str = arena_alloc(1)\n var t = B { b: u }\n store(inout t, s)\n ov = u[0]",
        "var t Vec[str] = collections.vec_new(1)\n t.push(s)\n match t.get(0) {\n Ok(q) { ov = q }\n Err(e) { }\n }",
        "var t Map[str, str] = collections.map_new(1)\n t.insert(\"k\", s)\n match t.get(\"k\") {\n Ok(q) { ov = q }\n Err(e) { }\n }",
        "var t []str = arena_alloc(1)\n for var k i64 = 0; k < 2; k = k + 1 {\n ov = t[0]\n t[0] = s\n }",
        "var t []str = arena_alloc(1)\n if s.len > 1 { t[0] = s }\n ov = t[0]",
    ] {
        for (value, escapes) in [("arena_str(\"in\")", true), ("\"lit\"", false)] {
            let got = codes(&SPECIAL.replace("%BODY", body).replace("%X", value));
            if escapes != is_escape(&got) || !escapes && !got.is_empty() {
                failures.push(format!("s := {value}: {body}: {got:?}"));
            }
        }
    }
    assert_none(&failures);
    // ชนิดที่ซ้อนตัวเอง: `a` ไปอยู่ลึกลงอีกชั้นหลังการเรียก
    let setup =
        "var a []K = arena_alloc(1)\n var t []K = arena_alloc(1)\n a[0].m = s\n t[0].m = \"lit\"\n";
    for (exit, held) in [
        ("u := adopt(a, inout t)\n ov = u[0].kids[0].m", true),
        ("u := adopt(a, inout t)\n ov = t[0].kids[0].m", true),
        ("u := same_kids(a)\n ov = u[0].m", true),
        ("u := same_kids(a)\n ov = u[0].kids[0].m", true),
        ("u := same_kids(t)\n ov = u[0].m", false),
        ("u := same_kids(a)\n u[0].m = s\n ov = a[0].m", true),
        (
            "u := same_kids(t)\n u[0].m = arena_str(\"in\")\n ov = t[0].m",
            false,
        ),
        ("k := same_kids(a)[0]\n ov = k.m", true),
        (
            "var oa []K = same_kids(t)\n oa[0].kids = a\n ov = oa[0].kids[0].m",
            true,
        ),
    ] {
        for (value, inner) in [("arena_str(\"in\")", true), ("\"lit\"", false)] {
            let escapes = inner && held || exit.contains("= arena_str");
            let got = codes(
                &SPECIAL
                    .replace("%BODY", &format!("{setup} {exit}"))
                    .replace("%X", value),
            );
            if escapes != is_escape(&got) || !escapes && !got.is_empty() {
                failures.push(format!("s := {value}: {exit}: {got:?}"));
            }
        }
    }
    // ตัวที่เก็บเองยังหลุดไม่ได้ แม้ของข้างในอยู่นานพอ
    for exit in [
        "ok[0].kids = same_kids(a)",
        "ok[0] = same_kids(a)[0]\n ok[0].kids = same_kids(a)",
        "ok = same_kids(a)",
        "op = &same_kids(a)[0]",
    ] {
        let outer =
            "        var ok []K = arena_alloc(1)\n        var op = &ok[0]\n        @arena(1024) {";
        let got = codes(
            &SPECIAL
                .replace("        @arena(1024) {", outer)
                .replace("%BODY", &format!("{setup} {exit}"))
                .replace("%X", "\"lit\""),
        );
        if !is_escape(&got) {
            failures.push(format!("escaped: {exit}: {got:?}"));
        }
    }
    assert_none(&failures);
}

/// กรณีที่ข้อมูลอายุมาจากที่อื่นนอกจากตัวแปร: ค่าท้ายบล็อก, pointer จาก C และค่าที่ฟังก์ชันห่อไว้
#[test]
fn values_without_a_named_owner_are_still_tracked() {
    let program = |body: &str| {
        format!(
            r#"package main
use std/collections

type K struct {{
    kids []K
}}

extern "C" {{
    func foreign() *mut str
}}

func pack(b []str) Vec[[]str] {{
    var v Vec[[]str] = collections.vec_new(1)
    v.push(b)
    return v
}}
func adopt(a []K, inout b []K) []K {{
    b[0].kids = a
    return b
}}
func make(x []u8) str {{ return "fixed" }}
func label(b []str, x []u8) {{ b[0] = make(x) }}

func main() i32 {{
    @arena(4096) {{
        var o []str = arena_alloc(1)
        var ks []K = arena_alloc(1)
        var ov str = "outer"
        @arena(1024, zero_on_free) {{
            s := arena_str("in")
            {body}
        }}
    }}
    return 0
}}
"#
        )
    };
    assert_eq!(codes(&program("_ = s.len")), Vec::<&str>::new());
    let mut failures = Vec::new();
    for (body, code) in [
        // ตัวแปรในบล็อกตายก่อน pointer ที่คืนออกมา (`BUG-031`)
        ("p := unsafe {\n var t i64 = 1\n &t\n }\n _ = p", "E0209"),
        (
            "var p *mut i64 = unsafe {\n var t i64 = 1\n &t\n }\n _ = p",
            "E0209",
        ),
        ("u := unsafe {\n t := s\n t\n }\n _ = dbg(u)", "E0221"),
        (
            "p := unsafe { foreign() }\n unsafe { *p = s }\n ov = unsafe { *p }",
            "E0209",
        ),
        (
            "var b []str = arena_alloc(1)\n r := pack(b)\n match r.get(0) {\n Ok(q) { o = q }\n Err(e) { }\n }",
            "E0209",
        ),
        (
            "var a []K = arena_alloc(1)\n var t []K = arena_alloc(1)\n u := adopt(a, inout t)\n ks = u[0].kids",
            "E0209",
        ),
    ] {
        let got = codes(&program(body));
        if got.is_empty() || got.iter().any(|c| *c != code) {
            failures.push(format!("expected {code}: {body}: {got:?}"));
        }
    }
    assert_none(&failures);
}

/// เวลาตรวจต้องไม่พุ่งตามจำนวนการเรียก `inout` ในฟังก์ชันเดียว
///
/// เดิมเวลาโตราวกำลังสี่ของจำนวนครั้ง ขนาดนี้จึงใช้เวลาหลายนาที เพดานเผื่อไว้มากสำหรับเครื่องที่ช้า
#[test]
fn many_inout_calls_in_one_function_check_quickly() {
    let mut body = String::new();
    for i in 0..400 {
        body.push_str(&format!(
            "        c{i} := join(inout b, x, arena_str(\"v\"))\n        x = c{i}\n"
        ));
    }
    let program = |last: &str| {
        format!(
            "package main\nfunc join(inout b []str, a str, c str) str {{\n    b[0] = a\n    return c\n}}\nfunc main() i32 {{\n    var out str = \"\"\n    @arena(65536) {{\n        var b []str = arena_alloc(4)\n        var x str = \"\"\n{body}{last}\n    }}\n    return 0\n}}\n"
        )
    };
    let start = std::time::Instant::now();
    assert_eq!(codes(&program("")), Vec::<&str>::new());
    // ผ่านไปกี่ครั้งก็ยังจำได้ว่าค่าอยู่ใน `@arena`
    assert_eq!(codes(&program("        out = b[0]")), ["E0209"]);
    let took = start.elapsed();
    assert!(took.as_secs() < 20, "took {took:?}");
}

/// แถวบังคับจาก `05-concurrency.md` §4.1 (`D-037`, `D-041`):
/// `Task[T]`, `CancelToken` และค่าที่คืนจาก `t.join()` ต้องไม่หลุดอายุที่ปลอดภัย
#[test]
fn concurrency_scope_and_task_join_lifetimes() {
    let cases = [
        (
            "task_return_escape",
            "package main\nfunc f() i64 { return 1 }\nfunc bad() Task[i64] { @scope { t := spawn f()\n return t } }\n",
            "package main\nfunc f() i64 { return 1 }\nfunc good() i64 { @scope { t := spawn f()\n return t.join() } }\n",
        ),
        (
            "task_assign_escape",
            "package main\nfunc f() i64 { return 1 }\nfunc main() { @scope { var out Task[i64] = spawn f()\n @scope { t := spawn f()\n out = t }\n _ = out.join() } }\n",
            "package main\nfunc f() i64 { return 1 }\nfunc main() { var out i64 = 0\n @scope { t := spawn f()\n out = t.join() } }\n",
        ),
        (
            "cancel_token_return_escape",
            "package main\nfunc bad() CancelToken { @scope(tok) { return tok } }\n",
            "package main\nfunc id(tok CancelToken) CancelToken { return tok }\nfunc good() { @scope(tok) { _ = id(tok) } }\n",
        ),
        (
            "cancel_token_assign_escape",
            "package main\nfunc main() { @scope(outer) { var out CancelToken = outer\n @scope(tok) { out = tok }\n _ = out } }\n",
            "package main\nfunc main() { @scope(tok) { local := tok\n _ = local } }\n",
        ),
        (
            "task_join_borrowed_arena_escape",
            "package main\nfunc echo(s str) str { return s }\nfunc bad() str { @arena(1KB) { s := arena_str(\"in\")\n @scope { t := spawn echo(s)\n return t.join() } } }\n",
            "package main\nfunc echo(s str) str { return s }\nfunc good(caller str) str { @scope { t := spawn echo(caller)\n return t.join() } }\n",
        ),
        (
            "task_send_into_outer_channel_escape",
            "package main\nfunc f() i64 { return 1 }\nfunc main() { var ch Channel[Task[i64]] = chan_new(2)\n @scope { t := spawn f()\n _ = ch.send(move t) } }\n",
            "package main\nfunc f() i64 { return 1 }\nfunc main() { var ch Channel[i64] = chan_new(2)\n @scope { t := spawn f()\n v := t.join()\n _ = ch.send(move v) } }\n",
        ),
        (
            "task_send_into_same_scope_channel_forbidden",
            "package main\nfunc f() i64 { return 1 }\nfunc main() { @scope { var ch Channel[Task[i64]] = chan_new(2)\n t := spawn f()\n _ = ch.send(move t) } }\n",
            "package main\nfunc f() i64 { return 1 }\nfunc main() { @scope { var ch Channel[i64] = chan_new(2)\n t := spawn f()\n v := t.join()\n _ = ch.send(move v) } }\n",
        ),
        (
            "cancel_token_send_into_outer_channel_escape",
            "package main\nfunc main() { var ch Channel[CancelToken] = chan_new(2)\n @scope(tok) { _ = ch.send(move tok) } }\n",
            "package main\nfunc main() { @scope(tok) { var ch Channel[CancelToken] = chan_new(2)\n _ = ch.send(move tok) } }\n",
        ),
        (
            "channel_send_inner_arena_str_escape",
            "package main\nfunc main() { var ch Channel[str] = chan_new(2)\n @arena(1KB) { s := arena_str(\"in\")\n _ = ch.send(move s) } }\n",
            "package main\nfunc main() { @arena(1KB) { var ch Channel[str] = chan_new(2)\n s := arena_str(\"in\")\n _ = ch.send(move s) } }\n",
        ),
        (
            "channel_send_local_ref_escape",
            "package main\nfunc main() { var ch Channel[*mut i64] = chan_new(2)\n @scope { var x i64 = 1\n p := &x\n _ = ch.send(move p) } }\n",
            "package main\nfunc main() { var x i64 = 1\n var ch Channel[*mut i64] = chan_new(2)\n @scope { p := &x\n _ = ch.send(move p) } }\n",
        ),
        (
            "channel_send_via_spawn_helper_arena_escape",
            "package main\nfunc push_s(ch Channel[str], s str) { _ = ch.send(move s) }\nfunc main() { var ch Channel[str] = chan_new(2)\n @arena(1KB) { s := arena_str(\"in\")\n @scope { t := spawn push_s(ch, s)\n t.join() } } }\n",
            "package main\nfunc push_s(ch Channel[str], s str) { _ = ch.send(move s) }\nfunc main() { @arena(1KB) { var ch Channel[str] = chan_new(2)\n s := arena_str(\"in\")\n @scope { t := spawn push_s(ch, s)\n t.join() } } }\n",
        ),
    ];

    for (name, bad, good) in cases {
        let bad_codes = codes(bad);
        assert!(
            bad_codes.contains(&"E0209"),
            "{name}: expected E0209, got {bad_codes:?}"
        );
        let good_codes = codes(good);
        assert!(
            good_codes.is_empty(),
            "{name}: safe pair failed with {good_codes:?}"
        );
    }
}

/// `fs.read_dir` เก็บชื่อที่จองใน `@arena` ลงใน `names` จึงต้องใช้กฎเดียวกับ `names.push(arena_str(..))` (`D-059`)
#[test]
fn read_dir_stores_arena_text() {
    const LIST: &str = "match fs.read_dir(s, inout %N) {\n Ok(_) { }\n Err(_) { }\n }";
    let mut failures = Vec::new();
    let program = |body: &str, path: &str| {
        SPECIAL
            .replace("use std/text", "use std/fs\nuse std/text")
            .replace("%BODY", body)
            .replace("%X", path)
    };
    let local = "var t Vec[str] = collections.vec_new(1)\n";
    let field = "var t = V { v: collections.vec_new(1) }\n";
    let get = |names: &str, exit: &str| {
        format!("match {names}.get(0) {{\n Ok(q) {{ {exit} }}\n Err(e) {{ }}\n }}")
    };
    for (setup, names, exit, escapes) in [
        // ที่เก็บอยู่ชั้นนอก
        ("", "c", String::new(), true),
        ("", "v.v", String::new(), true),
        // ที่เก็บอยู่ชั้นเดียวกัน แต่ชื่อหลุดออกไปทีหลัง
        (local, "t", get("t", "ov = q"), true),
        (field, "t.v", get("t.v", "ov = q"), true),
        (local, "t", get("t", "o[0] = q"), true),
        (local, "t", get("t", "c.push(q)"), true),
        (local, "t", "c = t".to_string(), true),
        // คู่ที่ปลอดภัย
        (local, "t", String::new(), false),
        (field, "t.v", String::new(), false),
        (local, "t", get("t", "x := q.len\n _ = x"), false),
        (local, "t", get("t", "t.push(q)"), false),
        (local, "t", "ov = \"lit\"".to_string(), false),
    ] {
        // อายุของ path ไม่เกี่ยว เพราะไม่ได้ถูกเก็บ
        for path in ["arena_str(\"in\")", "\"lit\""] {
            let body = format!("{setup}{}\n {exit}", LIST.replace("%N", names));
            let got = codes(&program(&body, path));
            if escapes != is_escape(&got) || !escapes && !got.is_empty() {
                failures.push(format!("s := {path}: {body}: {got:?}"));
            }
        }
    }
    assert_none(&failures);
}

/// `fmt.*_str` จองข้อความใน `@arena` ชั้นในสุด จึงหนีออกนอกขอบเขตไม่ได้ (`D-062`)
#[test]
fn fmt_arena_text_cannot_escape() {
    let mut failures = Vec::new();
    for call in [
        "fmt.fixed_str(3.14, 2)",
        "fmt.int_str(7, 3)",
        "fmt.uint_str(7, 3)",
        "fmt.hex_str(255, 4)",
    ] {
        let src = SPECIAL
            .replace("use std/text", "use std/fmt\nuse std/text")
            .replace("%BODY", &format!("ov = {call}"))
            .replace("%X", "\"lit\"");
        let got = codes(&src);
        if !is_escape(&got) {
            failures.push(format!("{call}: expected E0209, got {got:?}"));
        }
        let safe = SPECIAL
            .replace("use std/text", "use std/fmt\nuse std/text")
            .replace("%BODY", &format!("tmp := {call}\n _ = tmp.len"))
            .replace("%X", "\"lit\"");
        let got_safe = codes(&safe);
        if !got_safe.is_empty() {
            failures.push(format!("{call} (safe): expected ok, got {got_safe:?}"));
        }
    }
    assert_none(&failures);
}
