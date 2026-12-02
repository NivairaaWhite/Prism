//! Bit-for-bit comparison of `prism::fmath` with the original C++ implementation: 2000 random
//! inputs per function, recorded from the C++ engine (`fm::sin/cos/exp/atan2/tan`).
use prism::fmath;

fn bits(s: &str) -> u32 {
    u32::from_str_radix(s, 16).expect("hex")
}

#[test]
fn matches_the_cpp_engine_bit_for_bit() {
    let data = include_str!("data/fm_reference.txt");
    let mut rows = 0;
    for line in data.lines() {
        let f: Vec<u32> = line.split_whitespace().map(bits).collect();
        let [x, sin, cos, e, exp, y, atan2, tan] = f[..] else { panic!("bad row: {line}") };
        let (x, e, y) = (f32::from_bits(x), f32::from_bits(e), f32::from_bits(y));
        assert_eq!(fmath::sin(x).to_bits(), sin, "sin({x})");
        assert_eq!(fmath::cos(x).to_bits(), cos, "cos({x})");
        assert_eq!(fmath::exp(e).to_bits(), exp, "exp({e})");
        assert_eq!(fmath::atan2(y, x).to_bits(), atan2, "atan2({y}, {x})");
        assert_eq!(fmath::tan(x).to_bits(), tan, "tan({x})");
        rows += 1;
    }
    assert_eq!(rows, 2000);
}
