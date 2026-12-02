//! Deterministic math (`prism::fm`).
//!
//! libm's `sin`, `cos`, `exp` and `atan2` are *not* specified to the last bit: glibc, musl, the MSVC
//! UCRT and Apple's libm can disagree in the final digit, and the same libm can change between
//! releases. A last-digit difference inside the simulation is a desync, so simulation code uses
//! these functions instead.
//!
//! Every function here is built from IEEE-754 `+ - * /` and exact operations (`floor`, bit casts)
//! only, evaluated in double precision. Rust never contracts `a * b + c` into a fused multiply-add
//! and has no fast-math, so the result is the same on every compiler and CPU without any build
//! flags. Accuracy is about 1e-9 relative for `f32` results, far better than a game can show.
//!
//! `sqrt`, `floor`, `ceil`, `round`, `%` and `abs` are exact by the IEEE standard and stay on
//! `core`.

// The constants below carry the full digits of the original C++ source (and of fdlibm) on purpose:
// they round to the same `f64` as the standard library's, and keeping them verbatim makes the
// provenance of every number checkable.
#![allow(clippy::excessive_precision, clippy::approx_constant)]

pub const PI: f64 = 3.141_592_653_589_793_238_462_643_383_279_502_884;
pub const HALF_PI: f64 = 1.570_796_326_794_896_619_231_321_691_639_751_442;
const INV_HALF_PI: f64 = 0.636_619_772_367_581_343_075_535_053_490_057_448;
// pi/2 split so that k * part is exact for |k| < 2^20 (Cody-Waite reduction).
const PIO2_1: f64 = 1.570_796_326_734_125_614_17;
const PIO2_1T: f64 = 6.077_100_506_506_192_249_32e-11;
const LN2_HI: f64 = 6.931_471_803_691_238_164_90e-01;
const LN2_LO: f64 = 1.908_214_929_270_587_700_02e-10;
const INV_LN2: f64 = 1.442_695_040_888_963_387_00;

/// `1/n!`, evaluated at compile time (`n!` is exact in a double up to 22!, the division is IEEE-exact).
const fn inv_fact(n: usize) -> f64 {
    let mut f = 1.0;
    let mut i = 2;
    while i <= n {
        f *= i as f64;
        i += 1;
    }
    1.0 / f
}

const INV_FACT: [f64; 18] = {
    let mut t = [0.0; 18];
    let mut n = 0;
    while n < 18 {
        t[n] = inv_fact(n);
        n += 1;
    }
    t
};

/// sin(r) for |r| <= pi/4 + epsilon: `r * (1 - r^2/3! + r^4/5! - ... + r^16/17!)`, Horner form.
fn sin_poly(r: f64) -> f64 {
    let r2 = r * r;
    let mut p = INV_FACT[17];
    for n in (1..=7).rev() {
        let c = INV_FACT[2 * n + 1];
        p = p * r2 + if n & 1 == 1 { -c } else { c };
    }
    r + r * r2 * p
}

/// cos(r): `1 - r^2/2! + r^4/4! - ... + r^16/16!`
fn cos_poly(r: f64) -> f64 {
    let r2 = r * r;
    let mut p = INV_FACT[16];
    for n in (1..=7).rev() {
        let c = INV_FACT[2 * n];
        p = p * r2 + if n & 1 == 1 { -c } else { c };
    }
    1.0 + r2 * p
}

/// Reduce `x` to `r` in [-pi/4, pi/4] and the quadrant `n` (mod 4). `None` for huge/non-finite `x`.
fn reduce(x: f64) -> Option<(f64, i32)> {
    if x.is_nan() || !(-1.0e6..=1.0e6).contains(&x) {
        return None;
    }
    let k = (x * INV_HALF_PI + 0.5).floor();
    let r = (x - k * PIO2_1) - k * PIO2_1T;
    Some((r, ((k as i64) & 3) as i32))
}

fn sin_d(x: f64) -> f64 {
    let Some((r, n)) = reduce(x) else { return 0.0 }; // non-finite / absurd angle: a stable, finite answer
    match n {
        0 => sin_poly(r),
        1 => cos_poly(r),
        2 => -sin_poly(r),
        _ => -cos_poly(r),
    }
}

fn cos_d(x: f64) -> f64 {
    let Some((r, n)) = reduce(x) else { return 1.0 };
    match n {
        0 => cos_poly(r),
        1 => -sin_poly(r),
        2 => -cos_poly(r),
        _ => sin_poly(r),
    }
}

/// atan(t) for t in [0, 1]: one argument halving (tan(pi/8) split), then `t * (1 - t^2/3 + t^4/5 ...)`.
fn atan_unit(mut t: f64) -> f64 {
    const TAN_PI_8: f64 = 0.414_213_562_373_095_048_80;
    let mut base = 0.0;
    if t > TAN_PI_8 {
        t = (t - 1.0) / (t + 1.0);
        base = PI * 0.25;
    }
    let t2 = t * t;
    let mut p = 0.0;
    for n in (0..=12).rev() {
        p = p * t2 + (if n & 1 == 1 { -1.0 } else { 1.0 }) / ((2 * n + 1) as f64);
    }
    base + t * p
}

pub fn sin(x: f32) -> f32 {
    sin_d(f64::from(x)) as f32
}

pub fn cos(x: f32) -> f32 {
    cos_d(f64::from(x)) as f32
}

pub fn tan(x: f32) -> f32 {
    let c = cos_d(f64::from(x));
    if c > -1e-12 && c < 1e-12 {
        return if c < 0.0 { -1.0e12 } else { 1.0e12 };
    }
    (sin_d(f64::from(x)) / c) as f32
}

pub fn atan2(y: f32, x: f32) -> f32 {
    if x.is_nan() || y.is_nan() {
        return 0.0;
    }
    let ax = f64::from(x).abs();
    let ay = f64::from(y).abs();
    if ax == 0.0 && ay == 0.0 {
        return 0.0;
    }
    // angle in [0, pi/2] of the first-quadrant vector
    let mut a = if ay <= ax { atan_unit(ay / ax) } else { HALF_PI - atan_unit(ax / ay) };
    if x < 0.0 {
        a = PI - a;
    }
    if y < 0.0 {
        a = -a;
    }
    a as f32
}

pub fn atan(x: f32) -> f32 {
    atan2(x, 1.0)
}

/// e^x. Underflows to 0 below about -87 and saturates at `f32::MAX` above about 88; NaN stays NaN.
pub fn exp(xf: f32) -> f32 {
    if xf.is_nan() {
        return xf;
    }
    let x = f64::from(xf);
    if x < -87.0 {
        return 0.0;
    }
    if x > 88.0 {
        return f32::MAX;
    }
    let k = (x * INV_LN2 + 0.5).floor();
    let r = (x - k * LN2_HI) - k * LN2_LO; // |r| <= ln2/2
    let mut p = INV_FACT[13];
    for n in (0..=12).rev() {
        p = p * r + INV_FACT[n];
    }
    // 2^k from its bit pattern (k in [-126, 127] here)
    let scale = f64::from_bits(((k as i64 + 1023) << 52) as u64);
    (p * scale) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trig_is_accurate() {
        let mut worst = 0.0_f64;
        let mut x = -50.0_f32;
        while x < 50.0 {
            worst = worst.max((f64::from(sin(x)) - f64::from(x).sin()).abs());
            worst = worst.max((f64::from(cos(x)) - f64::from(x).cos()).abs());
            x += 0.0137;
        }
        assert!(worst < 2e-7, "worst error {worst}");
    }

    #[test]
    fn exp_and_atan_are_accurate() {
        let mut x = -20.0_f32;
        while x < 20.0 {
            let want = f64::from(x).exp();
            let got = f64::from(exp(x));
            assert!((got - want).abs() <= want * 2e-7, "exp({x}) = {got}, want {want}");
            x += 0.031;
        }
        for (y, x) in [(1.0, 1.0), (-2.0, 0.5), (0.3, -4.0), (-1.0, -1.0), (0.0, 1.0), (1.0, 0.0)] {
            let want = f64::from(y).atan2(f64::from(x));
            assert!((f64::from(atan2(y, x)) - want).abs() < 2e-7);
        }
    }

    #[test]
    fn degenerate_inputs_give_finite_answers() {
        assert_eq!(sin(f32::NAN), 0.0);
        assert_eq!(cos(f32::INFINITY), 1.0);
        assert_eq!(atan2(0.0, 0.0), 0.0);
        assert!(exp(f32::NAN).is_nan());
        assert_eq!(exp(-1000.0), 0.0);
        assert_eq!(exp(1000.0), f32::MAX);
    }

    #[test]
    fn exact_values_are_stable() {
        // Pinned bit patterns: if these change, every recorded golden hash changes with them.
        assert_eq!(sin(1.0).to_bits(), 0x3F57_6AA4);
        assert_eq!(cos(1.0).to_bits(), 0x3F0A_5140);
        assert_eq!(exp(1.0).to_bits(), 0x402D_F854);
        assert_eq!(atan2(1.0, 2.0).to_bits(), 0x3EED_6338);
    }
}
