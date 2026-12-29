#![forbid(unsafe_code)]
//! Vex Mid-level SSA IR พร้อม type-state `IrModule<Verified>` (`P8`)
//!
//! รับเฉพาะ [`TypedAst`] จาก `vex-sema` เท่านั้น ไม่สามารถส่ง `Ast<Unchecked>` ข้ามมาได้

use std::marker::PhantomData;
use vex_diag::{Diagnostic, Severity, Span};
use vex_sema::TypedAst;

/// สถานะของ IR ที่ผ่านการตรวจสอบโครงสร้างก่อนส่งให้ Backend
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verified;

/// โมดูล IR ที่ฟิลด์ภายในเป็น private เพื่อกันการแก้ไขหลังผ่านการตรวจ (`P8`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrModule<State> {
    package: String,
    span: Span,
    _state: PhantomData<State>,
}

impl<State> IrModule<State> {
    #[must_use]
    pub fn package(&self) -> &str {
        &self.package
    }

    #[must_use]
    pub fn span(&self) -> &Span {
        &self.span
    }
}

/// แปลง [`TypedAst`] เป็น `IrModule<Verified>` (fail-closed เมื่อข้อมูลไม่สมบูรณ์)
///
/// ไม่สามารถข้าม `vex-sema` ด้วยการส่ง `Ast<Unchecked>` เข้าฟังก์ชันนี้ได้:
///
/// ```compile_fail
/// use vex_diag::Span;
/// use vex_parser::Ast;
///
/// let unchecked = Ast::new_unchecked("billing", Span::point("billing.vex", 1, 1, 0));
/// let _ = vex_ir::lower(unchecked);
/// ```
pub fn lower(ast: TypedAst) -> Result<IrModule<Verified>, Vec<Diagnostic>> {
    if ast.package().trim().is_empty() {
        return Err(vec![Diagnostic {
            code: "E0300",
            kind: "ir_empty_package",
            severity: Severity::Error,
            span: Some(ast.span().clone()),
            message_en: "cannot lower IR module with an empty package name".to_string(),
            message_th: "ไม่สามารถแปลงเป็น IR ได้เนื่องจากชื่อ package ว่าง".to_string(),
            suggested_edits: Vec::new(),
        }]);
    }

    Ok(IrModule {
        package: ast.package().to_string(),
        span: ast.span().clone(),
        _state: PhantomData,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use vex_parser::Ast;
    use vex_sema::check;

    #[test]
    fn lowers_checked_typed_ast_to_verified_ir() {
        let span = Span::point("billing.vex", 1, 1, 0);
        let typed = check(Ast::new_unchecked("billing", span.clone())).unwrap();
        let ir = lower(typed).unwrap();
        assert_eq!(ir.package(), "billing");
        assert_eq!(ir.span(), &span);
    }
}
