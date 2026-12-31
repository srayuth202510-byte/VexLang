//! สุ่มโปรแกรมที่แบ่ง slice ให้หลาย task แล้วเดินโปรแกรมที่ผ่านการตรวจเพื่อหาช่วงที่ชนกันจริง (`D-047`)

use std::collections::HashMap;

use vex_lexer::tokenize;
use vex_parser::{
    Ast, BinaryOp, Block, ElseBranch, Expr, ExprKind, ForStmt, Stmt, TopDecl, Unchecked, parse,
};
use vex_sema::{CheckOptions, check_with_options};

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % n
    }

    fn pick(&mut self, items: &[&'static str]) -> &'static str {
        let at = self.below(items.len() as u64);
        items.get(at as usize).copied().unwrap_or_default()
    }
}

/// แต่ละโปรแกรมมีงานไม่กี่อย่างบนขอบที่ใกล้กัน เพื่อให้ผลขึ้นกับกฎข้อใดข้อหนึ่ง
struct Gen {
    rng: Rng,
}

impl Gen {
    fn one_in(&mut self, n: u64) -> bool {
        self.rng.below(n) == 0
    }

    /// task ที่ได้สำเนาของค่าไป (`D-048`)
    fn copy(&mut self) -> String {
        let value = match self.rng.below(5) {
            0 => "i64(a.len)".to_string(),
            1 => "i64(m)".to_string(),
            _ => format!("a[{}]", self.edge()),
        };
        format!("spawn num({value})\n")
    }

    fn task(&mut self, range: &str) -> String {
        match self.rng.below(6) {
            0 => format!("part := {range}\nspawn fill(part, 4)\n"),
            1 => format!("spawn bump(inout {range})\n"),
            2 => format!("spawn get({range})\n"),
            _ => format!("spawn fill({range}, 2)\n"),
        }
    }

    /// ห่อด้วยบล็อกที่อาจไม่ถูกทำหรือทำหลายรอบ
    fn wrap(&mut self, code: String) -> String {
        match self.rng.below(12) {
            0 => format!("if n > 2 {{\n{code}}}\n"),
            1 => format!("if n > 90 {{\n{code}}}\n"),
            2 => format!("for var r = 0; r < 2; r += 1 {{\n{code}}}\n"),
            _ => code,
        }
    }

    /// คำสั่งที่อาจทำให้รู้ลำดับของขอบ หรือเปลี่ยนสิ่งที่รู้ไปแล้ว
    fn hint(&mut self) -> String {
        let (x, y) = (self.edge(), self.edge());
        let code = match self.rng.below(9) {
            7 | 8 => self.copy(),
            0 => "m += 2\n".to_string(),
            1 => "a = b[1:]\n".to_string(),
            2 => format!("_ = n > 90 && a[{x}:{y}].len > 0\n"),
            _ => format!("_ = a[{x}:{y}]\n"),
        };
        self.wrap(code)
    }

    fn edge(&mut self) -> &'static str {
        self.rng.pick(&[
            "n", "n", "n+1", "n+2", "n-1", "x", "p", "p", "q", "2*q", "m", "4", "a.len",
        ])
    }

    fn halves(&mut self) -> String {
        let mut out = String::new();
        if self.one_in(2) {
            out += &self.hint();
        }
        let p = self.edge();
        let q = if self.one_in(2) { p } else { self.edge() };
        let base = if self.one_in(12) { "b" } else { "a" };
        let mut parts = [format!("a[:{p}]"), format!("{base}[{q}:]")];
        if self.one_in(2) {
            parts.reverse();
        }
        let [first, second] = parts;
        if self.one_in(8) {
            return out + &format!("par2({first}, {second})\n");
        }
        let first = self.task(&first);
        out += &self.wrap(first);
        if self.one_in(4) {
            out += &self.hint();
        }
        let second = match self.rng.below(4) {
            0 => format!("a[{q}] = 3\n"),
            // ชื่อเดิมที่เป็นคนละตัวแปร
            1 if self.one_in(3) => {
                let task = self.task(&second);
                format!("if n < 90 {{\nn := usize(1)\n{task}}}\n")
            }
            _ => self.task(&second).replace("part", "rest"),
        };
        out + &self.wrap(second)
    }

    fn strides(&mut self) -> String {
        let step = self.rng.pick(&["k", "k", "s", "1", "2"]);
        let width = if self.one_in(3) {
            self.rng.pick(&["k", "s", "1", "2"])
        } else {
            step
        };
        let end = self.rng.pick(&["full", "full", "n", "p", "a.len"]);
        let cond = match self.rng.below(5) {
            0 => format!("i < {end}"),
            1 => format!("i + 1 < {end}"),
            _ => format!("i + {step} <= {end}"),
        };
        let before = match self.rng.below(12) {
            0 => format!("if i == {} {{\ncontinue\n}}\n", self.rng.below(3)),
            1 => "if i == 2 {\ni -= 1\n}\n".to_string(),
            2 => "m += 1\n".to_string(),
            3 => format!("_ = a[i:i+{step}]\n"),
            4 => format!("j := i + {width}\n_ = a[i:j]\n"),
            5 => "spawn num(a[i])\n".to_string(),
            6 => "spawn num(i64(i))\n".to_string(),
            7 => self.copy(),
            _ => String::new(),
        };
        let range = match self.rng.below(12) {
            0 => format!("a[i+1:i+{width}]"),
            1 => format!("a[i:i+{width}+1]"),
            2 => "a[:n]".to_string(),
            _ => format!("a[i:i+{width}]"),
        };
        let mut body = match self.rng.below(5) {
            0 => "spawn incr(inout a[i])\n".to_string(),
            _ => self.task(&range),
        };
        if self.one_in(6) {
            body = format!("if i > 0 {{\n{body}}}\n");
        }
        let after = match self.rng.below(8) {
            0 => format!("a[i+{width}] = 5\n"),
            1 => "a[i] = 5\n".to_string(),
            2 => format!("spawn fill(a[i+{width}:i+2*{step}], 1)\n"),
            3 => "spawn num(a[i])\n".to_string(),
            4 => self.copy(),
            _ => String::new(),
        };
        let from = self.rng.pick(&["0", "0", "0", "1", "n"]);
        let code =
            format!("for var i usize = {from}; {cond}; i += {step} {{\n{before}{body}{after}}}\n");
        let mut out = self.wrap(code);
        if self.one_in(2) {
            let rest = if self.one_in(4) { self.edge() } else { end };
            out += &self.task(&format!("a[{rest}:]")).replace("part", "rest");
        }
        out
    }

    fn program(&mut self) -> String {
        let work = if self.one_in(2) {
            self.halves()
        } else {
            self.strides()
        };
        let mut r = |n| self.rng.below(n);
        let head = format!(
            "var a []i64 = arena_alloc({})\nvar b = a\nn := usize({})\nk := usize({})\ns := usize({})\n\
             q := a.len / {}\nx := n + {}\np := usize(i64({}))\nvar m usize = {}\nfull := a.len / k * k\n",
            6 + r(7),
            r(6),
            1 + r(3),
            1 + r(3),
            2 + r(3),
            r(3),
            r(7),
            r(7)
        );
        format!(
            "package main\nfunc fill(xs []i64, v i64) i64 {{\nfor var i usize = 0; i < xs.len; i += 1 {{\nxs[i] = v\n}}\nreturn 0\n}}\n\
             func bump(inout xs []i64) i64 {{\nfor var i usize = 0; i < xs.len; i += 1 {{\nxs[i] += 1\n}}\nreturn 0\n}}\n\
             func get(xs []i64) i64 {{\nvar t = 0\nfor var i usize = 0; i < xs.len; i += 1 {{\nt += xs[i]\n}}\nreturn t\n}}\n\
             func num(v i64) i64 {{\nreturn v\n}}\n\
             func incr(inout x i64) {{\nx += 1\n}}\n\
             func par2(xs []i64, ys []i64) {{\n@scope {{\nspawn fill(xs, 1)\nspawn fill(ys, 2)\n}}\n}}\n\
             func main() {{\n@arena(4KB) {{\n{head}@scope {{\n{work}}}\n}}\n}}\n"
        )
    }
}

#[derive(Clone, Copy)]
enum Value {
    Int(u64),
    Slice(u64, u64),
}

/// เหตุที่หยุดเดิน
enum Flow {
    Continue,
    /// ช่วงผิดหรือวนนานเกินไป
    Stop,
}

type Step<T> = Result<T, Flow>;

struct Access {
    from: u64,
    to: u64,
    write: bool,
    task: bool,
}

/// เดินโปรแกรมทีละคำสั่งด้วยเลข mod 2^64 แบบ `--release`
#[derive(Default)]
struct Machine {
    scopes: Vec<HashMap<String, Value>>,
    accesses: Vec<Access>,
    race: Option<String>,
    fuel: u32,
}

impl Machine {
    fn access(&mut self, (from, to): (u64, u64), write: bool, task: bool) {
        for old in self
            .accesses
            .iter()
            .filter(|o| o.task && (o.write || write))
        {
            if from.max(old.from) < to.min(old.to) {
                self.race = Some(format!("{}..{} and {from}..{to}", old.from, old.to));
            }
        }
        self.accesses.push(Access {
            from,
            to,
            write,
            task,
        });
    }

    fn var(&mut self, name: &str) -> &mut Value {
        match self.scopes.iter_mut().rev().find_map(|s| s.get_mut(name)) {
            Some(v) => v,
            None => panic!("unknown name {name}"),
        }
    }

    fn declare(&mut self, name: &str, value: Value) {
        if let Some(scope) = self.scopes.last_mut() {
            let _ = scope.insert(name.to_string(), value);
        }
    }

    fn int(&mut self, e: &Expr) -> Step<u64> {
        match self.eval(e)? {
            Value::Int(n) => Ok(n),
            Value::Slice(..) => panic!("expected a number"),
        }
    }

    fn slice(&mut self, e: &Expr) -> Step<(u64, u64)> {
        match self.eval(e)? {
            Value::Slice(from, to) => Ok((from, to)),
            Value::Int(_) => panic!("expected a slice"),
        }
    }

    fn cell(&mut self, base: &Expr, index: &Expr) -> Step<(u64, u64)> {
        let (from, to) = self.slice(base)?;
        let at = self.int(index)?;
        if at >= to - from {
            return Err(Flow::Stop);
        }
        Ok((from + at, from + at + 1))
    }

    fn eval(&mut self, e: &Expr) -> Step<Value> {
        Ok(match &e.kind {
            ExprKind::IntLit(n) => Value::Int(*n),
            ExprKind::Ident(name) => *self.var(name),
            ExprKind::Field { base, .. } => {
                let (from, to) = self.slice(base)?;
                Value::Int(to - from)
            }
            ExprKind::Index { base, index } => {
                let cell = self.cell(base, index)?;
                self.access(cell, false, false);
                Value::Int(0)
            }
            ExprKind::Slice { base, start, end } => {
                let (from, to) = self.slice(base)?;
                let x = start.as_ref().map_or(Ok(0), |s| self.int(s))?;
                let y = end.as_ref().map_or(Ok(to - from), |s| self.int(s))?;
                if x > y || y > to - from {
                    return Err(Flow::Stop);
                }
                Value::Slice(from + x, from + y)
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let a = self.int(lhs)?;
                if *op == BinaryOp::And && a == 0 {
                    return Ok(Value::Int(0));
                }
                let b = self.int(rhs)?;
                Value::Int(match op {
                    BinaryOp::Add => a.wrapping_add(b),
                    BinaryOp::Sub => a.wrapping_sub(b),
                    BinaryOp::Mul => a.wrapping_mul(b),
                    BinaryOp::Div => a / b,
                    BinaryOp::Lt => u64::from(a < b),
                    BinaryOp::Le => u64::from(a <= b),
                    BinaryOp::Gt => u64::from(a > b),
                    BinaryOp::Eq => u64::from(a == b),
                    BinaryOp::And => b,
                    other => panic!("operator {other:?}"),
                })
            }
            ExprKind::Spawn { expr } => self.eval(expr)?,
            ExprKind::Call { callee, args } => {
                let ExprKind::Ident(name) = &callee.kind else {
                    panic!("callee");
                };
                let values = args
                    .iter()
                    .map(|a| match &a.expr.kind {
                        ExprKind::Index { base, index } => {
                            let (from, to) = self.cell(base, index)?;
                            Ok(Value::Slice(from, to))
                        }
                        _ => self.eval(&a.expr),
                    })
                    .collect::<Step<Vec<_>>>()?;
                match (name.as_str(), values.as_slice()) {
                    ("usize" | "i64" | "num", [v]) => *v,
                    ("arena_alloc", [Value::Int(n)]) => Value::Slice(0, *n),
                    ("par2", [Value::Slice(a, b), Value::Slice(c, d)]) => {
                        if a.max(c) < b.min(d) {
                            self.race = Some("par2".to_string());
                        }
                        self.access((*a, *b), true, false);
                        self.access((*c, *d), true, false);
                        Value::Int(0)
                    }
                    (task, [Value::Slice(from, to), ..]) => {
                        self.access((*from, *to), task != "get", true);
                        Value::Int(0)
                    }
                    _ => panic!("call {name}"),
                }
            }
            other => panic!("expression {other:?}"),
        })
    }

    fn block(&mut self, block: &Block) -> Step<()> {
        self.scopes.push(HashMap::new());
        let done = block.stmts.iter().try_for_each(|s| self.stmt(s));
        let _ = self.scopes.pop();
        done
    }

    fn stmt(&mut self, stmt: &Stmt) -> Step<()> {
        match stmt {
            Stmt::ShortVarDecl { name, value, .. } => {
                let v = self.eval(value)?;
                self.declare(name, v);
            }
            Stmt::VarDecl {
                name,
                value: Some(value),
                ..
            } => {
                let v = self.eval(value)?;
                self.declare(name, v);
            }
            Stmt::Assign { target, value, .. } => {
                let v = self.eval(value)?;
                match &target.kind {
                    ExprKind::Ident(name) if name == "_" => {}
                    ExprKind::Ident(name) => *self.var(name) = v,
                    ExprKind::Index { base, index } => {
                        let cell = self.cell(base, index)?;
                        self.access(cell, true, false);
                    }
                    other => panic!("target {other:?}"),
                }
            }
            Stmt::If(s) => {
                if self.int(&s.cond)? != 0 {
                    self.block(&s.then_block)?;
                } else if let Some(ElseBranch::Block(b)) = &s.else_branch {
                    self.block(b)?;
                }
            }
            Stmt::For(ForStmt::Classic {
                init: Some(init),
                cond: Some(cond),
                post: Some(post),
                body,
                ..
            }) => {
                self.scopes.push(HashMap::new());
                self.stmt(init)?;
                while self.int(cond)? != 0 {
                    self.fuel += 1;
                    if self.fuel > 300 {
                        return Err(Flow::Stop);
                    }
                    match self.block(body) {
                        Ok(()) | Err(Flow::Continue) => self.stmt(post)?,
                        Err(Flow::Stop) => return Err(Flow::Stop),
                    }
                }
                let _ = self.scopes.pop();
            }
            Stmt::Continue { .. } => return Err(Flow::Continue),
            Stmt::Arena { body, .. } | Stmt::Scope { body, .. } => self.block(body)?,
            Stmt::Expr { expr, .. } => {
                let _ = self.eval(expr)?;
            }
            other => panic!("statement {other:?}"),
        }
        Ok(())
    }
}

fn parsed(src: &str) -> Ast<Unchecked> {
    let tokens = tokenize("fuzz.vex", src).unwrap_or_else(|e| panic!("{src}\n{e:?}"));
    parse("fuzz.vex", &tokens).unwrap_or_else(|e| panic!("{src}\n{e:?}"))
}

/// ช่วงคู่แรกที่ชนกันจริงเมื่อเดินโปรแกรม
fn actual_race(ast: &Ast<Unchecked>) -> Option<String> {
    let main = ast.decls().iter().find_map(|d| match d {
        TopDecl::Func(f) if f.name == "main" => Some(f),
        _ => None,
    })?;
    let mut machine = Machine::default();
    let _ = machine.block(&main.body);
    machine.race
}

/// `(ผ่าน, ชนจริง, โปรแกรมที่ผ่านทั้งที่ชนจริง)`
fn fuzz(seed: u64, count: u32) -> (u32, u32, Vec<String>) {
    let mut programs = Gen { rng: Rng(seed) };
    let (mut accepted, mut racy) = (0, 0);
    let mut missed = Vec::new();
    for _ in 0..count {
        let src = programs.program();
        let ast = parsed(&src);
        let race = actual_race(&ast);
        racy += u32::from(race.is_some());
        match (check_with_options(ast, CheckOptions::dev()), race) {
            (Ok(_), Some(race)) => missed.push(format!("{src}\n=> {race}")),
            (Ok(_), None) => accepted += 1,
            (Err(errors), _) => {
                let other = errors.iter().find(|d| d.code != "E0204");
                assert!(other.is_none(), "{src}\n{other:?}");
            }
        }
    }
    (accepted, racy, missed)
}

#[test]
fn accepted_programs_never_overlap() {
    let workers: Vec<_> = (0..4)
        .map(|seed| std::thread::spawn(move || fuzz(seed, 2_500)))
        .collect();
    let (mut accepted, mut racy) = (0, 0);
    let mut missed = Vec::new();
    for worker in workers {
        let Ok((a, r, m)) = worker.join() else {
            panic!("a fuzz worker failed");
        };
        accepted += a;
        racy += r;
        missed.extend(m);
    }
    println!("accepted {accepted}, racy {racy}, missed {}", missed.len());
    assert!(
        missed.is_empty(),
        "{} missed, first:\n{}",
        missed.len(),
        missed.first().map_or("", |m| m)
    );
    // น้อยกว่านี้แปลว่าชุดสุ่มแทบไม่ได้ทดสอบกฎ
    assert!(
        accepted > 400 && racy > 1_500,
        "accepted {accepted}, racy {racy}"
    );
}
