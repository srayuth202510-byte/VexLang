#![forbid(unsafe_code)]
//! Fast Dev Backend (`cranelift-jit` สำหรับ `run`/`test` และ `cranelift-object` สำหรับ `build`)
//!
//! รับเฉพาะ `&IrModule<Verified>` เพื่อป้องกันโค้ดที่ไม่ผ่านการตรวจหลุดเข้า codegen (`P8`)

use vex_diag::{Diagnostic, Severity};
use vex_ir::{IrModule, Verified};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendMode {
    Jit,
    Object,
}

impl BackendMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Jit => "jit",
            Self::Object => "object",
        }
    }
}

/// คอมไพล์ `IrModule<Verified>` ด้วย Cranelift (โครงเริ่มต้นคืน Err แบบ fail-closed)
pub fn compile_module(
    ir: &IrModule<Verified>,
    mode: BackendMode,
) -> Result<Vec<u8>, Box<Diagnostic>> {
    Err(Box::new(Diagnostic {
        code: "E0400",
        kind: "backend_unimplemented",
        severity: Severity::Error,
        span: Some(ir.span().clone()),
        message_en: format!(
            "Cranelift {} backend codegen is not implemented yet (Phase 1 skeleton)",
            mode.as_str()
        ),
        message_th: format!(
            "ส่วนสร้างโค้ด Cranelift โหมด {} ยังไม่ได้พัฒนาในโครงเริ่มต้น Phase 1",
            mode.as_str()
        ),
        suggested_edits: Vec::new(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vex_diag::Span;
    use vex_ir::lower;
    use vex_parser::Ast;
    use vex_sema::check;

    #[test]
    fn compile_module_fails_closed_until_implemented() {
        let span = Span::point("billing.vex", 1, 1, 0);
        let typed = check(Ast::new_unchecked("billing", span.clone())).unwrap();
        let ir = lower(typed).unwrap();
        let err = compile_module(&ir, BackendMode::Jit).unwrap_err();
        assert_eq!(err.code, "E0400");
        assert_eq!(err.span, Some(span));
        assert!(err.message_en.contains("jit"));
    }
}
