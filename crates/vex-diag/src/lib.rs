#![forbid(unsafe_code)]
//! ระบบรายงานข้อผิดพลาดแบบมีโครงสร้างของ Vex (`--format=json`, `--lang=en|th`)
//!
//! ยึดหลัก Fail-Closed (`P1`): `DiagnosticsReport` ไม่ derive `Default`
//! และจะตั้ง `ok = true` ได้ก็ต่อเมื่อไม่มี diagnostic ระดับ `Severity::Error` เท่านั้น

use std::fmt::Write;

mod explain;
mod guide;

pub use explain::{ErrorExplanation, explain_code, known_error_codes};
pub use guide::{
    GuideTopic, known_guide_topics, lookup_guide_topic, render_guide_index_json,
    render_guide_index_text,
};

/// ตำแหน่งช่วงซอร์สโค้ดในไฟล์ (`line`/`col` เริ่มที่ 1 และช่วงไบต์เป็น `[byte_start, byte_end)`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub file: String,
    pub line: u32,
    pub col: u32,
    pub byte_start: usize,
    pub byte_end: usize,
}

impl Span {
    /// สร้าง `Span` แบบจุดเดียว (`byte_start == byte_end`) ณ offset ที่ระบุ
    #[must_use]
    pub fn point(file: impl Into<String>, line: u32, col: u32, byte_offset: usize) -> Self {
        Self {
            file: file.into(),
            line,
            col,
            byte_start: byte_offset,
            byte_end: byte_offset,
        }
    }
}

/// ระดับความรุนแรงของ `Diagnostic`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    /// คืนชื่อระดับความรุนแรงเป็นสตริงตัวพิมพ์เล็กสำหรับแสดงผลและ JSON
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
        }
    }
}

/// ภาษาของข้อความ diagnostic (`--lang=en|th`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Th,
}

/// ข้อเสนอแก้ไขโค้ดอัตโนมัติ (patch) สำหรับ editor และ AI Agent
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestedEdit {
    pub span: Span,
    pub replacement: String,
    pub description: String,
}

/// รายการข้อผิดพลาดหรือคำเตือนพร้อมรหัสคงที่ ตำแหน่ง span ข้อความสองภาษา และข้อเสนอแก้ไข
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: &'static str,
    pub kind: &'static str,
    pub severity: Severity,
    /// `None` ใช้สำหรับข้อผิดพลาดระดับ CLI ที่ไม่มีไฟล์ซอร์สจริง (ไม่ปลอม `<cli>:1:1` ตาม P4)
    pub span: Option<Span>,
    pub message_en: String,
    pub message_th: String,
    pub suggested_edits: Vec<SuggestedEdit>,
}

impl Diagnostic {
    /// คืนข้อความ diagnostic ตามภาษาที่เลือก
    #[must_use]
    pub fn message(&self, lang: Lang) -> &str {
        match lang {
            Lang::En => &self.message_en,
            Lang::Th => &self.message_th,
        }
    }

    /// จัดรูปแบบ diagnostic เป็นข้อความอ่านง่ายพร้อม `file:line:col` และช่วงไบต์
    #[must_use]
    pub fn to_text(&self, lang: Lang) -> String {
        match &self.span {
            Some(span) => format!(
                "{}[{}]: {}\n  --> {}:{}:{} (bytes {}..{})",
                self.severity.as_str(),
                self.code,
                self.message(lang),
                span.file,
                span.line,
                span.col,
                span.byte_start,
                span.byte_end
            ),
            None => format!(
                "{}[{}]: {}",
                self.severity.as_str(),
                self.code,
                self.message(lang)
            ),
        }
    }

    /// แปลง diagnostic เป็น JSON object ตาม schema คงที่ของ `--format=json`
    #[must_use]
    pub fn to_json(&self, lang: Lang) -> String {
        let mut out = String::new();
        let _ = write!(
            out,
            "{{\"code\":\"{}\",\"kind\":\"{}\",\"severity\":\"{}\",",
            escape_json_str(self.code),
            escape_json_str(self.kind),
            self.severity.as_str(),
        );
        match &self.span {
            Some(span) => {
                let _ = write!(
                    out,
                    "\"file\":\"{}\",\"span\":{{\"line\":{},\"col\":{},\"byte_start\":{},\"byte_end\":{}}},",
                    escape_json_str(&span.file),
                    span.line,
                    span.col,
                    span.byte_start,
                    span.byte_end,
                );
            }
            None => {
                out.push_str("\"file\":null,\"span\":null,");
            }
        }
        let _ = write!(
            out,
            "\"message\":\"{}\",\"suggested_edits\":[",
            escape_json_str(self.message(lang)),
        );
        for (idx, edit) in self.suggested_edits.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "{{\"file\":\"{}\",\"span\":{{\"line\":{},\"col\":{},\"byte_start\":{},\"byte_end\":{}}},\"replacement\":\"{}\",\"description\":\"{}\"}}",
                escape_json_str(&edit.span.file),
                edit.span.line,
                edit.span.col,
                edit.span.byte_start,
                edit.span.byte_end,
                escape_json_str(&edit.replacement),
                escape_json_str(&edit.description),
            );
        }
        out.push_str("]}");
        out
    }
}

/// ผลรวมของ diagnostics (ตั้งใจไม่ derive `Default` และปิดฟิลด์เป็น private เพื่อกัน default-allow ตาม P1)
///
/// สร้างได้ทางเดียวผ่าน [`DiagnosticsReport::from_diagnostics`]:
///
/// ```compile_fail
/// use vex_diag::DiagnosticsReport;
///
/// let _forged = DiagnosticsReport {
///     ok: true,
///     diagnostics: Vec::new(),
/// };
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticsReport {
    ok: bool,
    diagnostics: Vec<Diagnostic>,
}

impl DiagnosticsReport {
    /// สร้างรายงานจากรายการ diagnostic โดยคำนวณ `ok = true` เมื่อไม่มีระดับ `Severity::Error` เท่านั้น
    #[must_use]
    pub fn from_diagnostics(diagnostics: Vec<Diagnostic>) -> Self {
        let ok = !diagnostics.iter().any(|d| d.severity == Severity::Error);
        Self { ok, diagnostics }
    }

    /// คืน `true` เมื่อไม่มี diagnostic ระดับ Error ในรายงาน
    #[must_use]
    pub const fn is_ok(&self) -> bool {
        self.ok
    }

    /// คืน slice ของ diagnostic ทั้งหมดในรายงาน
    #[must_use]
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// แปลงรายงานทั้งหมดเป็น JSON object `{"ok":...,"diagnostics":[...]}`
    #[must_use]
    pub fn to_json(&self, lang: Lang) -> String {
        let mut out = String::new();
        let _ = write!(out, "{{\"ok\":{},\"diagnostics\":[", self.ok);
        for (idx, diag) in self.diagnostics.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            out.push_str(&diag.to_json(lang));
        }
        out.push_str("]}");
        out
    }
}

/// escape สตริงให้เป็น JSON string literal ที่ถูกต้องตาม RFC 8259
#[must_use]
pub fn escape_json_str(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_error() -> Diagnostic {
        Diagnostic {
            code: "E0204",
            kind: "exclusivity_violation",
            severity: Severity::Error,
            span: Some(Span {
                file: "main.vex".to_string(),
                line: 9,
                col: 19,
                byte_start: 112,
                byte_end: 119,
            }),
            message_en: "cannot pass `x` as `inout` twice".to_string(),
            message_th: "ไม่สามารถยืม `x` แบบ `inout` ซ้อนกันได้".to_string(),
            suggested_edits: vec![SuggestedEdit {
                span: Span::point("main.vex", 9, 19, 112),
                replacement: "y".to_string(),
                description: "ใช้ตัวแปรแยกกัน".to_string(),
            }],
        }
    }

    #[test]
    fn message_respects_language() {
        let diag = sample_error();
        assert_eq!(diag.message(Lang::En), "cannot pass `x` as `inout` twice");
        assert_eq!(diag.message(Lang::Th), "ไม่สามารถยืม `x` แบบ `inout` ซ้อนกันได้");
    }

    #[test]
    fn text_output_includes_byte_span() {
        let text = sample_error().to_text(Lang::En);
        assert!(text.contains("main.vex:9:19 (bytes 112..119)"));
    }

    #[test]
    fn none_span_renders_honestly_without_fake_location() {
        let diag = Diagnostic {
            span: None,
            ..sample_error()
        };
        let text = diag.to_text(Lang::En);
        assert!(!text.contains("-->"));
        let json = diag.to_json(Lang::En);
        assert!(json.contains("\"file\":null,\"span\":null"));
    }

    #[test]
    fn report_is_fail_closed_on_error() {
        let report = DiagnosticsReport::from_diagnostics(vec![sample_error()]);
        assert!(!report.is_ok());
        assert_eq!(report.diagnostics().len(), 1);
        let json = report.to_json(Lang::Th);
        assert!(json.starts_with("{\"ok\":false,\"diagnostics\":["));
        assert!(json.contains("\"code\":\"E0204\""));
        assert!(json.contains("ไม่สามารถยืม `x` แบบ `inout` ซ้อนกันได้"));
        assert!(json.contains("\"suggested_edits\":[{"));
    }

    #[test]
    fn report_warning_only_is_ok() {
        let warn = Diagnostic {
            severity: Severity::Warning,
            ..sample_error()
        };
        let report = DiagnosticsReport::from_diagnostics(vec![warn]);
        assert!(report.is_ok());
        assert_eq!(report.diagnostics().len(), 1);
    }

    #[test]
    fn escape_json_handles_special_and_control_chars() {
        let escaped = escape_json_str("a\"b\\c\nd\te\u{0001}กี้");
        assert_eq!(escaped, "a\\\"b\\\\c\\nd\\te\\u0001กี้");
    }

    #[test]
    fn explain_covers_all_known_codes_in_en_and_th() {
        for code in known_error_codes() {
            let exp = explain_code(code).unwrap();
            assert_eq!(exp.code, *code);
            let lower = code.to_ascii_lowercase();
            assert_eq!(explain_code(&lower), Some(exp));
            let text_en = exp.to_text(Lang::En);
            let text_th = exp.to_text(Lang::Th);
            let json_en = exp.to_json(Lang::En);
            let json_th = exp.to_json(Lang::Th);
            assert!(text_en.contains(code));
            assert!(text_th.contains("ตัวอย่างที่ผิด:"));
            assert!(json_en.starts_with("{\"ok\":true,\"command\":\"explain\",\"code\":\""));
            assert!(json_th.contains("\"good_example\":\""));
        }
        assert_eq!(explain_code("E9999"), None);
    }

    #[test]
    fn guide_covers_all_known_topics_in_en_and_th() {
        let topics = known_guide_topics();
        assert!(topics.len() >= 7);
        for topic in topics {
            let entry = lookup_guide_topic(topic).unwrap();
            assert_eq!(entry.topic, *topic);
            let upper = topic.to_ascii_uppercase();
            assert_eq!(lookup_guide_topic(&upper), Some(entry));
            assert!(
                entry
                    .to_text(Lang::En)
                    .contains(&format!("[guide:{topic}]"))
            );
            assert!(entry.to_text(Lang::Th).contains("กติกาสำคัญ:"));
            assert!(
                entry
                    .to_json(Lang::En)
                    .starts_with("{\"ok\":true,\"command\":\"guide\",\"topic\":\"")
            );
            assert!(entry.to_json(Lang::Th).contains("\"example\":\""));
        }
        assert!(render_guide_index_text(Lang::En).contains("ownership"));
        assert!(render_guide_index_json(Lang::Th).contains("\"topics\":["));
        assert_eq!(lookup_guide_topic("nonexistent"), None);
    }
}
