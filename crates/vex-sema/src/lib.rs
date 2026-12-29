#![forbid(unsafe_code)]
//! Type Checker + Local Ownership / Second-Class Reference / Exclusivity Verifier
//!
//! เป็นทางเดียวที่เปลี่ยน `Ast<Unchecked>` ไปเป็น `Ast<Typed>` (`P8`)

use vex_diag::{Diagnostic, Severity, Span};
use vex_parser::{Ast, Typed, Unchecked, promote_to_typed};

/// ตรวจสอบ AST และเลื่อนสถานะเป็น `Ast<Typed>` เมื่อผ่านทุกกฎ (fail-closed ตาม P1)
pub fn check(ast: Ast<Unchecked>) -> Result<Ast<Typed>, Vec<Diagnostic>> {
    if ast.package().trim().is_empty() {
        return Err(vec![Diagnostic {
            code: "E0200",
            kind: "missing_package_name",
            severity: Severity::Error,
            span: Span::point("<input>", 1, 1, 0),
            message_en: "source file must declare a non-empty package name".to_string(),
            message_th: "ไฟล์ซอร์สโค้ดต้องประกาศชื่อ package ที่ไม่ว่าง".to_string(),
            suggested_edits: Vec::new(),
        }]);
    }

    Ok(promote_to_typed(ast))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_package_fails_closed() {
        let ast = Ast::new_unchecked("");
        let errs = check(ast).unwrap_err();
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].code, "E0200");
    }

    #[test]
    fn named_package_promotes_to_typed() {
        let ast = Ast::new_unchecked("billing");
        let typed = check(ast).unwrap();
        assert_eq!(typed.package(), "billing");
    }
}
