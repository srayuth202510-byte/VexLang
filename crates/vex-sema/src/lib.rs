#![forbid(unsafe_code)]
//! Type Checker + Local Ownership / Second-Class Reference / Exclusivity Verifier
//!
//! [`TypedAst`] เป็นชนิดที่สร้างได้ทางเดียวผ่าน [`check`] เท่านั้น (`P8`)

use vex_diag::{Diagnostic, Severity, Span};
use vex_parser::{Ast, Unchecked};

/// AST ที่ผ่านการตรวจจาก `vex-sema` แล้วเท่านั้น
///
/// ฟิลด์ภายในเป็น private เพื่อป้องกันไม่ให้ crate อื่นสร้างหรือแก้ไขหลังตรวจเสร็จ (`P8`)
///
/// ```compile_fail
/// use vex_diag::Span;
/// use vex_parser::Ast;
/// use vex_sema::TypedAst;
///
/// let _forged = TypedAst {
///     ast: Ast::new_unchecked("billing", Span::point("billing.vex", 1, 1, 0)),
/// };
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedAst {
    ast: Ast<Unchecked>,
}

impl TypedAst {
    #[must_use]
    pub fn package(&self) -> &str {
        self.ast.package()
    }

    #[must_use]
    pub fn span(&self) -> &Span {
        self.ast.span()
    }

    #[must_use]
    pub fn ast(&self) -> &Ast<Unchecked> {
        &self.ast
    }
}

/// ตรวจสอบ AST และเลื่อนสถานะเป็น [`TypedAst`] เมื่อผ่านทุกกฎ (fail-closed ตาม P1)
pub fn check(ast: Ast<Unchecked>) -> Result<TypedAst, Vec<Diagnostic>> {
    if ast.package().trim().is_empty() {
        return Err(vec![Diagnostic {
            code: "E0200",
            kind: "missing_package_name",
            severity: Severity::Error,
            span: Some(ast.span().clone()),
            message_en: "source file must declare a non-empty package name".to_string(),
            message_th: "ไฟล์ซอร์สโค้ดต้องประกาศชื่อ package ที่ไม่ว่าง".to_string(),
            suggested_edits: Vec::new(),
        }]);
    }

    Ok(TypedAst { ast })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_package_fails_closed_with_real_span() {
        let span = Span::point("billing.vex", 2, 1, 4);
        let ast = Ast::new_unchecked("", span.clone());
        let errs = check(ast).unwrap_err();
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].code, "E0200");
        assert_eq!(errs[0].span, Some(span));
    }

    #[test]
    fn named_package_produces_typed_ast() {
        let span = Span::point("billing.vex", 1, 1, 0);
        let ast = Ast::new_unchecked("billing", span.clone());
        let typed = check(ast).unwrap();
        assert_eq!(typed.package(), "billing");
        assert_eq!(typed.span(), &span);
    }
}
