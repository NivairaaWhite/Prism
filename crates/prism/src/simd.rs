//! SIMD-accelerated pixel kernel loops for the software rasteriser.
//!
//! All `unsafe` in this file is confined to platform intrinsic calls; every public
//! function is a safe wrapper that produces the same bits as the scalar fallback.
//!
//! Each public function matches the scalar version in `software_renderer.rs` exactly:
//! same inputs, same outputs, same pixel-perfect rounding. The scalar path is the
//! canonical reference; the SIMD paths must produce identical bits for every input.
//!
//! # Architecture support
//!
//! | Target feature | Used for |
//! |---|---|
//! | `x86_64` + `sse2` (baseline for x86-64) | SSE2 path |
//! | `aarch64` + `neon` (baseline for AArch64) | NEON path |
//! | everything else | scalar fallback (zero overhead) |
//!
//! The SSE2 path is detected at compile time via `#[cfg(target_feature = "sse2")]`.
//! The NEON path likewise via `#[cfg(target_feature = "neon")]`.
//! Both are present in every released build on their target architectures.
//!
//! # Determinism
//!
//! All operations are integer (no floats). The SIMD paths execute the **same integer
//! expression** as the scalar ones. Output is therefore bit-identical regardless of
//! architecture, thread count, or whether the SIMD path was taken at all.

// ─── scalar helpers (shared with SIMD fallback) ───────────────────────────

/// Exact round(x/255) using the standard integer approximation.
/// Used in tests and as the canonical reference for SIMD implementations.
#[cfg(test)]
#[inline(always)]
pub(super) const fn div255(x: u32) -> u32 {
    let x = x + 128;
    (x + (x >> 8)) >> 8
}

const LANE_MASK: u32 = 0x00FF_00FF;
const ALPHA_MASK: u32 = 0xFF00_0000;
const SHIFT_A: u32 = 24;

#[inline(always)]
pub(super) const fn alpha_of(p: u32) -> u32 {
    (p >> SHIFT_A) & 0xFF
}

/// Exact `x / 255` per byte lane of a `u32` pixel (R, G, B, A).
/// Each byte lane `x` satisfies `0 <= x * f <= 65025` when `f <= 255`.
#[inline(always)]
pub(super) const fn mul_lanes(v: u32, f: u32) -> u32 {
    let mut rb = (v & LANE_MASK) * f + 0x0080_0080;
    rb = ((rb + ((rb >> 8) & LANE_MASK)) >> 8) & LANE_MASK;
    let mut ga = ((v >> 8) & LANE_MASK) * f + 0x0080_0080;
    ga = ((ga + ((ga >> 8) & LANE_MASK)) >> 8) & LANE_MASK;
    rb | (ga << 8)
}

#[inline(always)]
pub(super) const fn over_scalar(s: u32, d: u32) -> u32 {
    mul_lanes(d, 255 - alpha_of(s)).wrapping_add(s)
}

#[inline(always)]
pub(super) const fn add_sat_scalar(a: u32, b: u32) -> u32 {
    let mut rb = (a & LANE_MASK) + (b & LANE_MASK);
    let mut ga = ((a >> 8) & LANE_MASK) + ((b >> 8) & LANE_MASK);
    rb = (rb | (((rb >> 8) & 0x0001_0001) * 255)) & LANE_MASK;
    ga = (ga | (((ga >> 8) & 0x0001_0001) * 255)) & LANE_MASK;
    rb | (ga << 8)
}

// ─── SSE2 path (x86-64) ───────────────────────────────────────────────────

#[cfg(target_arch = "x86_64")]
mod sse2 {
    use std::arch::x86_64::*;

    /// SSE2 additive blend for 4 pixels: `(dst + src) | ALPHA_MASK`, saturating per byte.
    ///
    /// # Safety
    /// Caller must ensure slices have >= 4 elements. SSE2 is baseline on x86-64.
    #[target_feature(enable = "sse2")]
    pub(super) unsafe fn add_row_4(dst: &mut [u32], src: &[u32]) {
        debug_assert!(dst.len() >= 4 && src.len() >= 4);
        let alpha_mask = _mm_set1_epi32(super::ALPHA_MASK as i32);
        // SAFETY: Caller guarantees slices have >= 4 elements.
        let (sv, dv) = unsafe {
            (_mm_loadu_si128(src.as_ptr() as *const __m128i), _mm_loadu_si128(dst.as_ptr() as *const __m128i))
        };
        // Per-byte saturating add, then force alpha to 255.
        let result = _mm_or_si128(_mm_adds_epu8(dv, sv), alpha_mask);
        // SAFETY: Caller guarantees `dst` has >= 4 elements.
        unsafe { _mm_storeu_si128(dst.as_mut_ptr() as *mut __m128i, result) };
    }

    /// SSE2 fill span: write `pc` over `d` using premultiplied alpha blend, 4 px/iter.
    ///
    /// # Safety
    /// Caller ensures the slice is valid. SSE2 is baseline on x86-64.
    #[target_feature(enable = "sse2")]
    pub(super) unsafe fn fill_span_alpha_sse2(d: &mut [u32], pc: u32) {
        let ia = 255 - super::alpha_of(pc);
        // Broadcast pc to all 4 lanes; these are safe inside an unsafe fn with #[target_feature].
        let src4 = _mm_set1_epi32(pc as i32);
        let zero = _mm_setzero_si128();
        let c128 = _mm_set1_epi16(128);
        let ia_v = _mm_set1_epi16(ia as i16);

        let mut i = 0;
        let n = d.len();

        // 4-pixel bulk.
        while i + 4 <= n {
            // SAFETY: i + 4 <= n guarantees 4 valid u32 elements at d[i..i+4].
            let dv = unsafe { _mm_loadu_si128(d.as_ptr().add(i) as *const __m128i) };
            let dl = _mm_unpacklo_epi8(dv, zero);
            let dh = _mm_unpackhi_epi8(dv, zero);
            let sl = _mm_unpacklo_epi8(src4, zero);
            let sh = _mm_unpackhi_epi8(src4, zero);

            // Round(d * ia / 255): same approximation as scalar div255.
            let mul_div255 = |x: __m128i| -> __m128i {
                let m = _mm_mullo_epi16(x, ia_v);
                let m = _mm_add_epi16(m, c128);
                let m2 = _mm_srli_epi16::<8>(m);
                let m = _mm_add_epi16(m, m2);
                _mm_srli_epi16::<8>(m)
            };

            let bl = _mm_add_epi16(mul_div255(dl), sl);
            let bh = _mm_add_epi16(mul_div255(dh), sh);
            let result = _mm_packus_epi16(bl, bh);
            // SAFETY: i + 4 <= n guarantees 4 valid u32 elements at d[i..i+4].
            unsafe { _mm_storeu_si128(d.as_mut_ptr().add(i) as *mut __m128i, result) };
            i += 4;
        }
        // Tail.
        while i < n {
            d[i] = super::over_scalar(pc, d[i]);
            i += 1;
        }
    }

    /// SSE2 `over_row`: 4 px at a time with scalar tail.
    ///
    /// # Safety
    /// Caller ensures slices are valid. SSE2 is baseline on x86-64.
    #[target_feature(enable = "sse2")]
    pub(super) unsafe fn over_row_sse2(d: &mut [u32], s: &[u32]) {
        let n = d.len().min(s.len());
        let zero = _mm_setzero_si128();
        let c128 = _mm_set1_epi16(128i16);
        let c255 = _mm_set1_epi16(255i16);
        let mut i = 0;
        while i + 4 <= n {
            // SAFETY: i + 4 <= n <= d.len().min(s.len()) guarantees 4 valid u32 elements.
            let (sv, dv) = unsafe {
                (
                    _mm_loadu_si128(s.as_ptr().add(i) as *const __m128i),
                    _mm_loadu_si128(d.as_ptr().add(i) as *const __m128i),
                )
            };
            let sl = _mm_unpacklo_epi8(sv, zero);
            let sh = _mm_unpackhi_epi8(sv, zero);
            let dl = _mm_unpacklo_epi8(dv, zero);
            let dh = _mm_unpackhi_epi8(dv, zero);

            // Replicate alpha of src into all 4 channels of each pixel.
            let al = _mm_shufflelo_epi16::<0xFF>(_mm_shufflehi_epi16::<0xFF>(sl));
            let ah = _mm_shufflelo_epi16::<0xFF>(_mm_shufflehi_epi16::<0xFF>(sh));
            let ial = _mm_sub_epi16(c255, al);
            let iah = _mm_sub_epi16(c255, ah);

            let mul_div255 = |x: __m128i, f: __m128i| -> __m128i {
                let m = _mm_mullo_epi16(x, f);
                let m = _mm_add_epi16(m, c128);
                let m2 = _mm_srli_epi16::<8>(m);
                _mm_srli_epi16::<8>(_mm_add_epi16(m, m2))
            };

            let rl = _mm_add_epi16(mul_div255(dl, ial), sl);
            let rh = _mm_add_epi16(mul_div255(dh, iah), sh);
            let result = _mm_packus_epi16(rl, rh);
            // SAFETY: i + 4 <= n guarantees 4 valid u32 elements at d[i..i+4].
            unsafe { _mm_storeu_si128(d.as_mut_ptr().add(i) as *mut __m128i, result) };
            i += 4;
        }
        // Scalar tail.
        while i < n {
            let p = s[i];
            match super::alpha_of(p) {
                0 => {}
                255 => d[i] = p,
                _ => d[i] = super::over_scalar(p, d[i]),
            }
            i += 1;
        }
    }
}

// ─── NEON path (AArch64) ──────────────────────────────────────────────────

#[cfg(target_arch = "aarch64")]
mod neon {
    use std::arch::aarch64::*;

    /// NEON `over` for a full row, 4 pixels at a time.
    ///
    /// # Safety
    /// Caller ensures slices are valid. NEON is baseline on AArch64.
    #[target_feature(enable = "neon")]
    pub(super) unsafe fn over_row_neon(d: &mut [u32], s: &[u32]) {
        let n = d.len().min(s.len());
        let mut i = 0;

        while i + 4 <= n {
            // Load 4 pixels as u8×16.
            // SAFETY: i + 4 <= n <= d.len().min(s.len()) guarantees 16 valid bytes.
            let (sv, dv, mask_a) = unsafe {
                let idx: [u8; 16] = [3, 3, 3, 3, 7, 7, 7, 7, 11, 11, 11, 11, 15, 15, 15, 15];
                (
                    vld1q_u8(s.as_ptr().add(i) as *const u8),
                    vld1q_u8(d.as_ptr().add(i) as *const u8),
                    vld1q_u8(idx.as_ptr()),
                )
            };
            let alpha = vqtbl1q_u8(sv, mask_a);

            // inv_alpha = 255 - alpha (per byte, so all 4 channels get it)
            let inv_alpha = vsubq_u8(vdupq_n_u8(255), alpha);

            // dst × inv_alpha / 255 using 16-bit widening multiply + rounding shift.
            let d_lo = vget_low_u8(dv);
            let d_hi = vget_high_u8(dv);
            let ia_lo = vget_low_u8(inv_alpha);
            let ia_hi = vget_high_u8(inv_alpha);

            let m_lo = vmull_u8(d_lo, ia_lo);
            let m_hi = vmull_u8(d_hi, ia_hi);

            // Round: (m + 128 + ((m + 128) >> 8)) >> 8
            let c128_16 = vdupq_n_u16(128);
            let round_div255 = |m: uint16x8_t| -> uint8x8_t {
                let m = vaddq_u16(m, c128_16);
                let m = vaddq_u16(m, vshrq_n_u16::<8>(m));
                vshrn_n_u16::<8>(m)
            };

            let bd_lo = round_div255(m_lo);
            let bd_hi = round_div255(m_hi);

            // Result = dst*inv_alpha + src (premultiplied over).
            let sv_lo = vget_low_u8(sv);
            let sv_hi = vget_high_u8(sv);
            let rl = vqadd_u8(bd_lo, sv_lo);
            let rh = vqadd_u8(bd_hi, sv_hi);
            let result = vcombine_u8(rl, rh);
            // SAFETY: i + 4 <= n guarantees 16 valid bytes at d[i..i+4].
            unsafe { vst1q_u8(d.as_mut_ptr().add(i) as *mut u8, result) };
            i += 4;
        }
        // Scalar tail.
        while i < n {
            let p = s[i];
            match super::alpha_of(p) {
                0 => {}
                255 => d[i] = p,
                _ => d[i] = super::over_scalar(p, d[i]),
            }
            i += 1;
        }
    }

    /// NEON fill span with premultiplied `over`, 4 px/iter.
    ///
    /// # Safety
    /// Caller ensures NEON is available (baseline AArch64).
    #[target_feature(enable = "neon")]
    pub(super) unsafe fn fill_span_alpha_neon(d: &mut [u32], pc: u32) {
        let ia = 255 - super::alpha_of(pc);
        let n = d.len();
        let mut i = 0;

        // Broadcast pc and ia.
        let src4 = vdupq_n_u32(pc);
        let sv = vreinterpretq_u8_u32(src4);
        let ia_8 = vdupq_n_u8(ia as u8);
        let c128_16 = vdupq_n_u16(128);

        while i + 4 <= n {
            // SAFETY: i + 4 <= n guarantees 4 valid u32 elements at d[i..i+4].
            let dv = vreinterpretq_u8_u32(unsafe { vld1q_u32(d.as_ptr().add(i)) });
            let d_lo = vget_low_u8(dv);
            let d_hi = vget_high_u8(dv);
            let ia_lo = vget_low_u8(ia_8);
            let ia_hi = vget_high_u8(ia_8);

            let m_lo = vmull_u8(d_lo, ia_lo);
            let m_hi = vmull_u8(d_hi, ia_hi);

            let round_div255 = |m: uint16x8_t| -> uint8x8_t {
                let m = vaddq_u16(m, c128_16);
                let m = vaddq_u16(m, vshrq_n_u16::<8>(m));
                vshrn_n_u16::<8>(m)
            };

            let bd_lo = round_div255(m_lo);
            let bd_hi = round_div255(m_hi);
            let sv_lo = vget_low_u8(sv);
            let sv_hi = vget_high_u8(sv);
            let rl = vqadd_u8(bd_lo, sv_lo);
            let rh = vqadd_u8(bd_hi, sv_hi);
            let result = vcombine_u8(rl, rh);
            // SAFETY: i + 4 <= n guarantees 16 valid bytes at d[i..i+4].
            unsafe { vst1q_u8(d.as_mut_ptr().add(i) as *mut u8, result) };
            i += 4;
        }
        while i < n {
            d[i] = super::over_scalar(pc, d[i]);
            i += 1;
        }
    }

    /// NEON additive blend (saturating add per byte, force alpha = 255).
    ///
    /// # Safety
    /// Caller ensures NEON is available.
    #[target_feature(enable = "neon")]
    pub(super) unsafe fn add_row_neon(dst: &mut [u32], src: &[u32]) {
        let n = dst.len().min(src.len());
        let mut i = 0;
        // Mask to set alpha = 255 in each pixel (byte 3).
        let alpha_on: [u8; 16] = [0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255];
        // SAFETY: `alpha_on` is a 16-byte stack array.
        let am = unsafe { vld1q_u8(alpha_on.as_ptr()) };

        while i + 4 <= n {
            // SAFETY: i + 4 <= n <= dst.len().min(src.len()) guarantees 16 valid bytes.
            let (sv, dv) =
                unsafe { (vld1q_u8(src.as_ptr().add(i) as *const u8), vld1q_u8(dst.as_ptr().add(i) as *const u8)) };
            let r = vorrq_u8(vqaddq_u8(dv, sv), am);
            // SAFETY: i + 4 <= n guarantees 16 valid bytes at dst[i..i+4].
            unsafe { vst1q_u8(dst.as_mut_ptr().add(i) as *mut u8, r) };
            i += 4;
        }
        while i < n {
            dst[i] = super::add_sat_scalar(dst[i], src[i]) | super::ALPHA_MASK;
            i += 1;
        }
    }
}

// ─── public dispatch functions ────────────────────────────────────────────

/// Premultiplied `over` for a full row of src pixels.
/// Transparent (alpha==0) pixels are skipped; opaque (alpha==255) copied.
/// Exactly matches the scalar loop in `software_renderer::over_row`.
#[inline]
pub(super) fn over_row(d: &mut [u32], s: &[u32]) {
    #[cfg(target_arch = "x86_64")]
    {
        // SSE2 is guaranteed on every x86-64 CPU.
        // SAFETY: SSE2 is baseline for x86-64; slices are valid.
        unsafe { sse2::over_row_sse2(d, s) };
        return;
    }
    #[cfg(target_arch = "aarch64")]
    {
        // NEON is baseline for AArch64.
        // SAFETY: NEON is baseline for aarch64; slices are valid.
        unsafe { neon::over_row_neon(d, s) };
        return;
    }
    #[allow(unreachable_code)]
    for (d, &p) in d.iter_mut().zip(s) {
        match alpha_of(p) {
            0 => {}
            255 => *d = p,
            _ => *d = over_scalar(p, *d),
        }
    }
}

/// Solid fill of one row span with premultiplied `pc` using alpha blend.
/// Fully opaque fills use `slice::fill`; semi-transparent use `over`.
/// Exactly matches `software_renderer::fill_span` for the Alpha branch.
#[inline]
pub(super) fn fill_span_alpha(d: &mut [u32], pc: u32) {
    match alpha_of(pc) {
        255 => {
            d.fill(pc);
        }
        0 => {}
        _ => {
            #[cfg(target_arch = "x86_64")]
            {
                // SAFETY: SSE2 is baseline for x86-64; slice is valid.
                unsafe { sse2::fill_span_alpha_sse2(d, pc) };
                return;
            }
            #[cfg(target_arch = "aarch64")]
            {
                // SAFETY: NEON is baseline for aarch64; slice is valid.
                unsafe { neon::fill_span_alpha_neon(d, pc) };
                return;
            }
            #[allow(unreachable_code)]
            {
                let ia = 255 - alpha_of(pc);
                for p in d {
                    *p = mul_lanes(*p, ia).wrapping_add(pc);
                }
            }
        }
    }
}

/// Additive blend for a row of pixels: `(d + s) | ALPHA_MASK`, saturating per byte.
#[inline]
pub(super) fn add_row(d: &mut [u32], s: &[u32]) {
    #[cfg(target_arch = "x86_64")]
    {
        let n = d.len().min(s.len());
        let mut i = 0;
        while i + 4 <= n {
            // SAFETY: SSE2 is baseline for x86-64; slice bounds checked above.
            unsafe { sse2::add_row_4(&mut d[i..i + 4], &s[i..i + 4]) };
            i += 4;
        }
        while i < n {
            d[i] = add_sat_scalar(d[i], s[i]) | ALPHA_MASK;
            i += 1;
        }
        return;
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: NEON is baseline for aarch64; slices are valid.
        unsafe { neon::add_row_neon(d, s) };
        return;
    }
    #[allow(unreachable_code)]
    {
        for (d, &s) in d.iter_mut().zip(s) {
            *d = add_sat_scalar(*d, s) | ALPHA_MASK;
        }
    }
}

// ─── determinism tests ───────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn scalar_over_row(d: &mut [u32], s: &[u32]) {
        for (d, &p) in d.iter_mut().zip(s) {
            match alpha_of(p) {
                0 => {}
                255 => *d = p,
                _ => *d = over_scalar(p, *d),
            }
        }
    }

    fn scalar_fill_span_alpha(d: &mut [u32], pc: u32) {
        let ia = 255 - alpha_of(pc);
        for p in d {
            *p = mul_lanes(*p, ia).wrapping_add(pc);
        }
    }

    fn scalar_add_row(d: &mut [u32], s: &[u32]) {
        for (d, &s) in d.iter_mut().zip(s) {
            *d = add_sat_scalar(*d, s) | ALPHA_MASK;
        }
    }

    /// Exhaustive pixel pair test: every alpha value paired with a fixed dst.
    #[test]
    fn over_row_matches_scalar_at_every_alpha() {
        // Test all 256 alpha values and a selection of RGB values.
        let dst_patterns: &[u32] = &[
            0xFF_00_00_FF, // opaque red
            0x80_80_80_80, // 50% grey
            0x00_FF_FF_FF, // opaque cyan
            0x00_00_00_FF, // opaque black
            0x40_30_20_60, // mixed
        ];
        for &dp in dst_patterns {
            for a in 0u32..=255 {
                // A source pixel with the given alpha.
                let r = (a * 2) % 255;
                let g = (a * 3 + 7) % 255;
                let b = (a * 5 + 13) % 255;
                // Build premultiplied source (approximated: scale rgb by a/255).
                let pr = div255(r * a);
                let pg = div255(g * a);
                let pb = div255(b * a);
                let src_px = pr | (pg << 8) | (pb << 16) | (a << 24);

                // Test lengths: 1 (tail only), 4 (one SSE2/NEON group), 7 (group + tail).
                for &len in &[1usize, 4, 7] {
                    let src: Vec<u32> = vec![src_px; len];
                    let mut dst_simd = vec![dp; len];
                    let mut dst_ref = vec![dp; len];
                    over_row(&mut dst_simd, &src);
                    scalar_over_row(&mut dst_ref, &src);
                    assert_eq!(
                        dst_simd, dst_ref,
                        "over_row mismatch: alpha={a}, dst={dp:#010x}, src={src_px:#010x}, len={len}"
                    );
                }
            }
        }
    }

    #[test]
    fn fill_span_alpha_matches_scalar() {
        let dst_px: u32 = 0x40_80_C0_FF;
        for a in 0u32..=255 {
            let pc = div255(0xC0 * a) | (div255(0x80 * a) << 8) | (div255(0x40 * a) << 16) | (a << 24);
            for &len in &[1usize, 4, 7, 16] {
                let mut d_simd = vec![dst_px; len];
                let mut d_ref = vec![dst_px; len];
                if a == 0 || a == 255 {
                    fill_span_alpha(&mut d_simd, pc);
                    // skip semi-transparent path for 0/255 (handled by fill/no-op)
                    if a == 255 {
                        d_ref.fill(pc);
                    }
                } else {
                    fill_span_alpha(&mut d_simd, pc);
                    scalar_fill_span_alpha(&mut d_ref, pc);
                }
                assert_eq!(d_simd, d_ref, "fill_span_alpha mismatch: alpha={a}, pc={pc:#010x}, len={len}");
            }
        }
    }

    #[test]
    fn add_row_matches_scalar() {
        let pairs: &[(u32, u32)] = &[
            (0x00_00_00_00, 0xFF_FF_FF_FF),
            (0x80_80_80_FF, 0x80_80_80_FF),
            (0x01_02_03_7F, 0xFE_FD_FC_80),
            (0xFF_FF_FF_FF, 0xFF_FF_FF_FF),
        ];
        for &(a, b) in pairs {
            for &len in &[1usize, 4, 7] {
                let src: Vec<u32> = vec![b; len];
                let mut d_simd = vec![a; len];
                let mut d_ref = vec![a; len];
                add_row(&mut d_simd, &src);
                scalar_add_row(&mut d_ref, &src);
                assert_eq!(d_simd, d_ref, "add_row mismatch: a={a:#010x} b={b:#010x} len={len}");
            }
        }
    }

    #[test]
    fn div255_matches_scalar() {
        for x in 0u32..=65534 {
            let want = ((x as f64 / 255.0).round()) as u32;
            assert_eq!(div255(x), want, "x={x}");
        }
    }

    #[test]
    fn mul_lanes_per_channel() {
        for f in [0u32, 1, 127, 128, 254, 255] {
            let v = 0xFF_32_64_C8u32; // A=0xFF R=0xC8 G=0x64 B=0x32
            let got = mul_lanes(v, f);
            for shift in [0u32, 8, 16, 24] {
                let ch = (v >> shift) & 0xFF;
                assert_eq!((got >> shift) & 0xFF, div255(ch * f), "shift={shift} f={f}");
            }
        }
    }
}
