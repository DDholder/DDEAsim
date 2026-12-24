//! Snapshot and record wire format: compact, sorted JSON using Grisu2 for f64.
//! Other shortest-roundtrip algorithms can choose a different last digit, which
//! would change existing digests even if the numbers round-trip identically.
use serde::Serialize;
use serde_json::{Serializer, ser::Formatter};
use std::io::{self, Write};

#[path = "powers.rs"]
mod powers;

/// Serialize JSON values or borrowed envelopes whose fields are in sorted order.
/// Panics if `value` cannot be represented in JSON (e.g. non-string object keys).
pub fn canonical_json<T: Serialize + ?Sized>(value: &T) -> String {
    let mut bytes = Vec::new();
    value
        .serialize(&mut Serializer::with_formatter(&mut bytes, Canonical))
        .expect("JSON value serializes to memory");
    String::from_utf8(bytes).expect("JSON serializer writes UTF-8")
}

struct Canonical;

impl Formatter for Canonical {
    fn write_f64<W: Write + ?Sized>(&mut self, out: &mut W, value: f64) -> io::Result<()> {
        if value.is_sign_negative() {
            out.write_all(b"-")?;
        }
        if value == 0.0 {
            return out.write_all(b"0.0");
        }
        let (significand, exponent) = grisu2(value.abs());
        let mut buffer = [b'0'; 20];
        let mut start = buffer.len();
        let mut remaining = significand;
        while remaining != 0 {
            start -= 1;
            buffer[start] += (remaining % 10) as u8;
            remaining /= 10;
        }
        let digits = &buffer[start..];
        let point = digits.len() as i32 + exponent;
        match point {
            1..=15 if exponent >= 0 => {
                out.write_all(digits)?;
                out.write_all(&b"000000000000000"[..exponent as usize])?;
                out.write_all(b".0")
            }
            1..=15 => {
                out.write_all(&digits[..point as usize])?;
                out.write_all(b".")?;
                out.write_all(&digits[point as usize..])
            }
            -3..=0 => {
                out.write_all(&b"0.000"[..(2 - point) as usize])?;
                out.write_all(digits)
            }
            _ => {
                out.write_all(&digits[..1])?;
                if digits.len() > 1 {
                    out.write_all(b".")?;
                    out.write_all(&digits[1..])?;
                }
                write!(out, "e{:+03}", point - 1)
            }
        }
    }
}

/// Florian Loitsch, PLDI 2010, Grisu2. Use the same scale selection and
/// conservative interval as nlohmann/json 3.11 so old checksums stay valid.
fn grisu2(value: f64) -> (u64, i32) {
    let bits = value.to_bits();
    let biased = (bits >> 52) as i32;
    let hidden = 1_u64 << 52;
    let mantissa = (bits & (hidden - 1)) | if biased == 0 { 0 } else { hidden };
    let shift = mantissa.leading_zeros();
    let binary = biased.max(1) - 1075 - shift as i32;
    let center = mantissa << shift;
    let half_ulp = 1_u64 << (shift - 1);
    let lower_gap = if mantissa == hidden && biased > 1 {
        half_ulp / 2
    } else {
        half_ulp
    };

    // Pick 10^k so the scaled binary exponent lies between -60 and -32.
    let f = -61 - binary;
    let minimum = (f * 78913) / (1 << 18) + i32::from(f > 0);
    let index = (minimum + 307) / 8;
    let (factor, scale) = powers::POWERS[index as usize];
    let k = index * 8 - 300;
    let multiply = |x: u64| ((u128::from(x) * u128::from(factor) + (1 << 63)) >> 64) as u64;
    let lower = multiply(center - lower_gap) + 1;
    let upper = multiply(center + half_ulp) - 1;
    let mut distance = upper - multiply(center);
    let mut width = upper - lower;
    let fractional_bits = -(binary + scale + 64);
    let one = 1_u64 << fractional_bits;

    // Truncate the upper boundary at successively finer decimal places until
    // the result lies inside the interval; then round toward the exact center.
    let mut place = (upper >> fractional_bits).ilog10() as i32;
    let mut unit = 10_u64.pow(place as u32) * one;
    let mut rest = upper;
    let mut digits = 0;
    loop {
        digits = digits * 10 + rest / unit;
        rest %= unit;
        if rest <= width {
            break;
        }
        place -= 1;
        if place >= 0 {
            unit /= 10;
        } else {
            rest *= 10;
            distance *= 10;
            width *= 10;
        }
    }
    while rest < distance && width - rest >= unit && distance - rest > unit / 2 {
        digits -= 1;
        rest += unit;
    }
    (digits, place - k)
}
