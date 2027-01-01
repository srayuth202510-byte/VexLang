//! ย้าย error ที่เกิดในตัวฟังก์ชัน generic ของ `std` ไปยังบรรทัดของผู้ใช้ที่เรียก
//!
//! ผู้ใช้แก้ไฟล์ `std` ที่ฝังมากับ compiler ไม่ได้ สิ่งที่แก้ได้คือชนิดที่ส่งเข้าไป

use crate::modules::module_prefix;
use std::collections::{BTreeMap, BTreeSet};
use vex_diag::{Diagnostic, Span};
use vex_parser::FuncDecl;

/// จุดที่เรียก specialization หนึ่งตัว
enum Caller {
    User(Span),
    /// ชื่อ specialization ของ `std` ที่เรียกต่อกันมา
    Std(String),
}

#[derive(Default)]
pub(crate) struct StdErrors {
    /// specialization ของ `std` ที่กำลังตรวจ body อยู่
    current: Option<String>,
    callers: BTreeMap<String, Vec<Caller>>,
    /// error แรกของแต่ละ specialization ที่ไม่ผ่าน
    failures: Vec<(String, Diagnostic)>,
}

/// ชื่อโมดูลของฟังก์ชันใน `std` ที่ฝังไว้ เช่น `math`; ไฟล์ของผู้ใช้ที่ถูก import มี path เต็ม
fn std_module(func: &FuncDecl) -> Option<&str> {
    module_prefix(&func.name)?;
    func.span.file.strip_prefix("std/")?.strip_suffix(".vex")
}

impl StdErrors {
    pub(crate) fn record_call(&mut self, template: &FuncDecl, mangled: &str, span: &Span) {
        if std_module(template).is_none() {
            return;
        }
        let caller = match &self.current {
            Some(name) => Caller::Std(name.clone()),
            None => Caller::User(span.clone()),
        };
        self.callers
            .entry(mangled.to_string())
            .or_default()
            .push(caller);
    }

    pub(crate) fn enter(&mut self, func: &FuncDecl) {
        self.current = std_module(func).map(|_| func.name.clone());
    }

    /// เก็บ error ที่เพิ่มหลังตำแหน่ง `reported` ไว้รายงานทีหลัง เมื่อรู้จุดเรียกครบแล้ว
    pub(crate) fn leave(&mut self, diagnostics: &mut Vec<Diagnostic>, reported: usize) {
        if let Some(name) = self.current.take()
            && let Some(first) = diagnostics.drain(reported..).next()
        {
            self.failures.push((name, first));
        }
    }

    /// รายงาน error ที่เก็บไว้ จุดเรียกของผู้ใช้ละหนึ่งรายการ
    pub(crate) fn report(&mut self, diagnostics: &mut Vec<Diagnostic>) {
        let mut seen: Vec<Span> = Vec::new();
        for (failed, cause) in std::mem::take(&mut self.failures) {
            let before = diagnostics.len();
            let mut visited = BTreeSet::from([failed.as_str()]);
            let mut stack = vec![failed.as_str()];
            while let Some(name) = stack.pop() {
                for caller in self.callers.get(name).into_iter().flatten() {
                    match caller {
                        Caller::Std(outer) => {
                            if visited.insert(outer) {
                                stack.push(outer);
                            }
                        }
                        Caller::User(span) => {
                            if !seen.contains(span) {
                                seen.push(span.clone());
                                diagnostics.push(at_call(&cause, name, span));
                            }
                        }
                    }
                }
            }
            // ไม่พบจุดเรียกของผู้ใช้เลย ต้องรายงานตำแหน่งเดิม ไม่ปล่อยผ่าน
            if diagnostics.len() == before && seen.is_empty() {
                diagnostics.push(cause);
            }
        }
    }
}

/// สร้าง error ที่จุดเรียกจากสาเหตุในตัว `std`; `mangled` เช่น `mod1$abs$u8`
fn at_call(cause: &Diagnostic, mangled: &str, span: &Span) -> Diagnostic {
    let local = mangled.split_once('$').map_or(mangled, |(_, rest)| rest);
    let (name, types) = local.split_once('$').unwrap_or((local, ""));
    let module = cause
        .span
        .as_ref()
        .and_then(|s| s.file.strip_prefix("std/")?.strip_suffix(".vex"))
        .unwrap_or("std");
    Diagnostic {
        span: Some(span.clone()),
        message_en: format!(
            "`{module}.{name}` cannot be used with `{types}`: {}",
            cause.message_en
        ),
        message_th: format!(
            "`{module}.{name}` ใช้กับ `{types}` ไม่ได้: {}",
            cause.message_th
        ),
        suggested_edits: Vec::new(),
        ..cause.clone()
    }
}
