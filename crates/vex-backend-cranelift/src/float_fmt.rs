//! ข้อความของตัวเลขและ `bool` สำหรับ `std/io`, `arena_str` และ `dbg` (`D-029`, `D-031`, `D-032`)
//!
//! `vex_format_float` ใน C shim (`object.rs`) ใช้ขั้นตอนเดียวกันทุกข้อ แก้ที่ใดต้องแก้ทั้งสองที่

use std::fmt::Write;

/// ข้อความขนาดคงที่บน stack; ยาวสุดที่เกิดได้คือ 24 ไบต์ เช่น `-0.00012345678901234567`
pub(crate) struct ScalarText {
    buf: [u8; 40],
    len: usize,
}

impl ScalarText {
    /// สร้างบัฟเฟอร์ข้อความว่างบน stack
    const fn new() -> Self {
        Self {
            buf: [0; 40],
            len: 0,
        }
    }

    /// คืนเนื้อหาที่เขียนแล้วเป็น `&str`
    pub(crate) fn as_str(&self) -> &str {
        self.buf
            .get(..self.len)
            .and_then(|b| std::str::from_utf8(b).ok())
            .unwrap_or("")
    }
}

impl Write for ScalarText {
    /// เขียนสตริงต่อท้ายบัฟเฟอร์คงที่ (คืน `Err` หากเกินขนาด 40 ไบต์)
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let end = self.len + s.len();
        let dst = self.buf.get_mut(self.len..end).ok_or(std::fmt::Error)?;
        dst.copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// แปลงค่าที่ไม่ใช่ `str`; `kind`: 0 = unsigned, 1 = signed, 2 = bool, 3 = `f64`, 4 = `f32`
/// (ทศนิยมส่งมาเป็นบิตของ `f64` เสมอ)
pub(crate) fn format_scalar(bits: u64, kind: u64) -> ScalarText {
    let mut out = ScalarText::new();
    let _ = match kind {
        3 | 4 => return format_float(f64::from_bits(bits), kind == 4),
        2 => write!(out, "{}", bits != 0),
        1 => write!(out, "{}", bits as i64),
        _ => write!(out, "{bits}"),
    };
    out
}

/// จัดรูปแบบ `val`; `single` บอกว่าค่าเดิมเป็น `f32`
pub(crate) fn format_float(val: f64, single: bool) -> ScalarText {
    let mut out = ScalarText::new();
    // `ScalarText` ใหญ่กว่าผลที่ยาวที่สุด การเขียนจึงไม่ล้มเหลว
    let _ = write_float(&mut out, val, single);
    out
}

/// เขียนทศนิยมตามรูปแบบ `D-031`: สั้นที่สุดที่อ่านกลับได้ค่าเดิม มีจุดเสมอ และใช้ `e±XX` นอกช่วง `[1e-4, 1e16)`
fn write_float(out: &mut ScalarText, val: f64, single: bool) -> std::fmt::Result {
    if val.is_nan() {
        return out.write_str("NaN");
    }
    if val.is_sign_negative() {
        out.write_char('-')?;
    }
    let mag = val.abs();
    if mag.is_infinite() {
        return out.write_str("inf");
    }

    // เพิ่มจำนวนหลักทีละหนึ่งจนอ่านกลับได้ค่าเดิมในชนิดของตัวเอง
    let mut sci = ScalarText::new();
    for precision in 0..17 {
        sci = ScalarText::new();
        write!(sci, "{mag:.precision$e}")?;
        let same = if single {
            sci.as_str().parse::<f32>().map(f64::from) == Ok(mag)
        } else {
            sci.as_str().parse::<f64>() == Ok(mag)
        };
        if same {
            break;
        }
    }
    let (mantissa, exp) = sci.as_str().split_once('e').ok_or(std::fmt::Error)?;
    let exp: i32 = exp.parse().map_err(|_| std::fmt::Error)?;
    let (first, rest) = mantissa.split_once('.').unwrap_or((mantissa, ""));

    if !(-4..16).contains(&exp) {
        out.write_str(first)?;
        if !rest.is_empty() {
            write!(out, ".{rest}")?;
        }
        let sign = if exp < 0 { '-' } else { '+' };
        return write!(out, "e{sign}{:02}", exp.unsigned_abs());
    }
    if exp < 0 {
        out.write_str("0.")?;
        for _ in 1..-exp {
            out.write_char('0')?;
        }
        out.write_str(first)?;
        return out.write_str(rest);
    }
    let whole = usize::try_from(exp).map_err(|_| std::fmt::Error)?;
    out.write_str(first)?;
    if let Some((int_part, frac)) = rest.split_at_checked(whole).filter(|(_, f)| !f.is_empty()) {
        return write!(out, "{int_part}.{frac}");
    }
    out.write_str(rest)?;
    for _ in rest.len()..whole {
        out.write_char('0')?;
    }
    out.write_str(".0")
}

#[cfg(test)]
mod tests {
    use super::format_float;

    #[test]
    fn formats_the_documented_shapes() {
        let cases: &[(f64, &str)] = &[
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (1.0, "1.0"),
            (-3.5, "-3.5"),
            (0.1 + 0.2, "0.30000000000000004"),
            (120.0, "120.0"),
            (1_234_567.5, "1234567.5"),
            (0.0001, "0.0001"),
            (0.00012, "0.00012"),
            (0.00001, "1e-05"),
            (9_999_999_999_999_998.0, "9999999999999998.0"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (1.25e17, "1.25e+17"),
            (f64::MAX, "1.7976931348623157e+308"),
            (f64::MIN_POSITIVE, "2.2250738585072014e-308"),
            (5e-324, "5e-324"),
            (f64::INFINITY, "inf"),
            (f64::NEG_INFINITY, "-inf"),
            (f64::NAN, "NaN"),
            (-f64::NAN, "NaN"),
        ];
        for (val, want) in cases {
            assert_eq!(format_float(*val, false).as_str(), *want);
        }
        assert_eq!(format_float(f64::from(0.1_f32), true).as_str(), "0.1");
        assert_eq!(
            format_float(f64::from(0.1_f32), false).as_str(),
            "0.10000000149011612"
        );
        assert_eq!(
            format_float(f64::from(f32::MAX), true).as_str(),
            "3.4028235e+38"
        );
    }

    #[test]
    fn every_result_reads_back_to_the_same_value() {
        let mut bits: u64 = 0x9E37_79B9_7F4A_7C15;
        for _ in 0..20_000 {
            bits = bits.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            let val = f64::from_bits(bits ^ (bits >> 29));
            if val.is_finite() {
                let text = format_float(val, false);
                assert_eq!(text.as_str().parse::<f64>(), Ok(val));
                assert!(text.len <= 24, "{}", text.as_str());
            }
            let val = f32::from_bits((bits >> 32) as u32);
            if val.is_finite() {
                let text = format_float(f64::from(val), true);
                assert_eq!(text.as_str().parse::<f32>(), Ok(val));
            }
        }
    }
}
