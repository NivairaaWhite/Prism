//! [`StateHasher`]: a fast, order-sensitive 64-bit hash of simulation state.
//!
//! This is what makes Prism's determinism *checkable*: hash the world after every fixed step and
//! compare across machines, builds and replays. Floats are hashed by bit pattern (NaN is
//! canonicalised), so two states hash equal only if they are bit-identical. The hash is not
//! cryptographic; it only has to make an accidental collision on a desync astronomically unlikely.

use crate::types::Vec2;

const P1: u64 = 0x9E37_79B1_85EB_CA87;
const P2: u64 = 0xC2B2_AE3D_27D4_EB4F;
const P3: u64 = 0x1656_67B1_9E37_79F9;
const P4: u64 = 0x85EB_CA77_C2B2_AE63;

/// Where a standard FNV-1a hash starts.
pub const FNV_START: u64 = 0xCBF2_9CE4_8422_2325;

/// FNV-1a, 64 bits: feed it bytes, starting from [`FNV_START`] (or the result of an earlier call). It is the checksum
/// of `.pak` files, and simple enough to write again in any language.
pub fn fnv1a(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01B3);
    }
    h
}

#[derive(Clone, Debug)]
pub struct StateHasher {
    h: u64,
    count: u64,
}

impl Default for StateHasher {
    fn default() -> Self {
        Self::with_seed(0x27D4_EB2F_1656_67C5)
    }
}

impl StateHasher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_seed(seed: u64) -> Self {
        Self { h: seed, count: 0 }
    }

    pub fn add_u64(&mut self, v: u64) {
        let round = v.wrapping_mul(P2).rotate_left(31).wrapping_mul(P1);
        self.h ^= round;
        self.h = self.h.rotate_left(27).wrapping_mul(P1).wrapping_add(P4);
        self.count += 1;
    }

    pub fn add_u32(&mut self, v: u32) {
        self.add_u64(u64::from(v));
    }

    pub fn add_i32(&mut self, v: i32) {
        self.add_u64(u64::from(v as u32));
    }

    pub fn add_bool(&mut self, v: bool) {
        self.add_u64(u64::from(v));
    }

    pub fn add_float(&mut self, f: f32) {
        // every NaN hashes the same
        let bits = if f.is_nan() { 0x7FC0_0000 } else { f.to_bits() };
        self.add_u64(u64::from(bits));
    }

    pub fn add_double(&mut self, d: f64) {
        let bits = if d.is_nan() { 0x7FF8_0000_0000_0000 } else { d.to_bits() };
        self.add_u64(bits);
    }

    pub fn add_vec2(&mut self, v: Vec2) {
        self.add_float(v.x);
        self.add_float(v.y);
    }

    /// Hashes a byte string as little-endian 64-bit words plus a length-tagged tail.
    pub fn add_bytes(&mut self, data: &[u8]) {
        let (words, rest) = data.as_chunks::<8>();
        for w in words {
            self.add_u64(u64::from_le_bytes(*w));
        }
        let tail = rest.iter().enumerate().fold(0u64, |t, (i, &b)| t | u64::from(b) << (8 * i));
        self.add_u64(tail ^ (rest.len() as u64) << 56);
    }

    /// Same value as [`add_bytes`](Self::add_bytes) over the slice's little-endian bytes, without
    /// building the byte buffer.
    pub fn add_u16s(&mut self, data: &[u16]) {
        let (quads, rest) = data.as_chunks::<4>();
        for w in quads {
            self.add_u64(u64::from(w[0]) | u64::from(w[1]) << 16 | u64::from(w[2]) << 32 | u64::from(w[3]) << 48);
        }
        let tail = rest.iter().enumerate().fold(0u64, |t, (i, &v)| t | u64::from(v) << (16 * i));
        self.add_u64(tail ^ ((rest.len() * 2) as u64) << 56);
    }

    pub fn add_str(&mut self, s: &str) {
        self.add_u64(s.len() as u64);
        self.add_bytes(s.as_bytes());
    }

    /// The final value; the hasher may keep being used afterwards.
    pub fn value(&self) -> u64 {
        let mut h = self.h ^ self.count.wrapping_mul(P2);
        h ^= h >> 33;
        h = h.wrapping_mul(P2);
        h ^= h >> 29;
        h = h.wrapping_mul(P3);
        h ^= h >> 32;
        h
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_and_content_matter() {
        let mut a = StateHasher::new();
        a.add_u32(1);
        a.add_u32(2);
        let mut b = StateHasher::new();
        b.add_u32(2);
        b.add_u32(1);
        assert_ne!(a.value(), b.value());
        let mut c = StateHasher::new();
        c.add_u32(1);
        c.add_u32(2);
        assert_eq!(a.value(), c.value());
    }

    #[test]
    fn floats_hash_by_bits_and_nans_agree() {
        let mut a = StateHasher::new();
        a.add_float(0.0);
        let mut b = StateHasher::new();
        b.add_float(-0.0);
        assert_ne!(a.value(), b.value(), "+0 and -0 are different states");
        let mut n1 = StateHasher::new();
        n1.add_float(f32::NAN);
        let mut n2 = StateHasher::new();
        n2.add_float(f32::from_bits(0xFFC0_0001));
        assert_eq!(n1.value(), n2.value());
    }

    #[test]
    fn u16s_match_bytes() {
        for len in 0..13usize {
            let v: Vec<u16> = (0..len as u16).map(|i| i.wrapping_mul(0x1357).wrapping_add(7)).collect();
            let bytes: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
            let mut a = StateHasher::new();
            a.add_u16s(&v);
            let mut b = StateHasher::new();
            b.add_bytes(&bytes);
            assert_eq!(a.value(), b.value(), "len {len}");
        }
    }

    #[test]
    fn fnv1a_matches_the_published_values() {
        // From the FNV reference test suite (64-bit FNV-1a); `.pak` files are checksummed with this.
        assert_eq!(fnv1a(FNV_START, b""), 0xCBF2_9CE4_8422_2325);
        assert_eq!(fnv1a(FNV_START, b"a"), 0xAF63_DC4C_8601_EC8C);
        assert_eq!(fnv1a(FNV_START, b"foobar"), 0x8594_4171_F739_67E8);
        assert_eq!(fnv1a(fnv1a(FNV_START, b"foo"), b"bar"), fnv1a(FNV_START, b"foobar"), "it can be fed in pieces");
    }

    #[test]
    fn hash_value_is_pinned() {
        // Value produced by the original C++ engine; if this changes, every golden hash changes with it.
        let mut h = StateHasher::new();
        h.add_u64(42);
        h.add_float(1.5);
        h.add_str("prism");
        assert_eq!(h.value(), 0x8FF1_C43B_78CD_5994);
    }
}
