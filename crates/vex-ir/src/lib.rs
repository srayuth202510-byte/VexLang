#![forbid(unsafe_code)]
//! Vex Mid-level SSA IR พร้อม type-state `IrModule<Verified>` (`P8`)
//!
//! รับเฉพาะ `Ast<Typed>` จาก `vex-sema` เท่านั้น

use std::marker::PhantomData;
use vex_diag::{Diagnostic, Severity, Span};
use vex_parser::{Ast, Typed};

/// สถานะของ IR ที่ผ่านการตรวจสอบโครงสร้างก่อนส่งให้ Backend
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verified;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrModule<State> {
    pub package: String,
    _state: PhantomData<State>,
}

impl<State> IrModule<State> {
    #[must_use]
    pub fn package(&self) -> &str {
        &self.package
    }
}

/// แปลง `Ast<Typed>` เป็น `IrModule<Verified>` (fail-closed เมื่อข้อมูลไม่สมบูรณ์)
pub fn lower(ast: Ast<Typed>) -> Result<IrModule<Verified>, Vec<Diagnostic>> {
    if ast.package().trim().is_empty() {
        return Err(vec![Diagnostic {
            code: "E0300",
            kind: "ir_empty_package",
            severity: Severity::Error,
            span: Span::point("<ir>", 1, 1, 0),
            message_en: "cannot lower IR module with an empty package name".to_string(),
            message_th: "ไม่สามารถแปลงเป็น IR ได้เนื่องจากชื่อ package ว่าง".to_string(),
            suggested_edits: Vec::new(),
        }]);
    }

    Ok(IrModule {
        package: ast.package,
        _state: PhantomData,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use vex_parser::promote_to_typed;

    #[test]
    fn lowers_typed_ast_to_verified_ir() {
        let typed = promote_to_typed(Ast::new_unchecked("billing"));
        let ir = lower(typed).unwrap();
        assert_eq!(ir.package(), "billing");
    }
}
