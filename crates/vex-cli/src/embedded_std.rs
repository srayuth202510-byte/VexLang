#![forbid(unsafe_code)]
//! โมดูล `std` ที่เขียนด้วย Vex และฝังซอร์สไว้ในไบนารี (`D-052`)

/// ซอร์สของโมดูลที่ฝังไว้ เช่น `"std/slices"`; `None` เมื่อไม่ใช่โมดูลที่เขียนด้วย Vex
///
/// โมดูลเหล่านี้ `use` ได้เฉพาะ `std/*` เพราะไม่มีโฟลเดอร์ให้หาไฟล์ข้างเคียง
pub(crate) fn source(import_path: &str) -> Option<&'static str> {
    match import_path {
        "std/math" => Some(include_str!("../../../std/math.vex")),
        "std/slices" => Some(include_str!("../../../std/slices.vex")),
        "std/strings" => Some(include_str!("../../../std/strings.vex")),
        _ => None,
    }
}
