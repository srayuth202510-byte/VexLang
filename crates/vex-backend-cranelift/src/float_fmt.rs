//! เทสต์ของรูปแบบทศนิยม (`D-031`) ซึ่งอยู่ใน runtime ภาษา Zig (`rt/vexrt.zig`, `D-039`)

#[cfg(test)]
mod tests {
    use crate::runtime::text::format_float;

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
            assert_eq!(format_float(*val, false), *want);
        }
        assert_eq!(format_float(f64::from(0.1_f32), true), "0.1");
        assert_eq!(
            format_float(f64::from(0.1_f32), false),
            "0.10000000149011612"
        );
        assert_eq!(format_float(f64::from(f32::MAX), true), "3.4028235e+38");
    }

    #[test]
    fn every_result_reads_back_to_the_same_value() {
        let mut bits: u64 = 0x9E37_79B9_7F4A_7C15;
        for _ in 0..20_000 {
            bits = bits.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            let val = f64::from_bits(bits ^ (bits >> 29));
            if val.is_finite() {
                let text = format_float(val, false);
                assert_eq!(text.parse::<f64>(), Ok(val));
                assert!(text.len() <= 24, "{text}");
            }
            let val = f32::from_bits((bits >> 32) as u32);
            if val.is_finite() {
                let text = format_float(f64::from(val), true);
                assert_eq!(text.parse::<f32>(), Ok(val));
            }
        }
    }
}
