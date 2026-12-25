//! v1.1 frame mode 7: fast exact integer sign-sign LMS cascade. History is saturated to i16, weights are i16 (wrapping),
//! the dot product is a wrapping i32 sum of i16 x i16 products (pmaddwd / i32x4.dot_i16x8_s semantics), so SSE2, AVX2,
//! WASM SIMD128 and scalar builds are bit-identical. One contiguous history slice per stage, no per-sample copies.
/// (taps, shift, mu) per stage, applied in order on the LPC residual.
pub const PRESETS7: [&[(usize, u32, i16)]; 15] = [&[(16, 14, 16)], &[(32, 14, 6)], &[(32, 14, 6), (16, 14, 24)], &[(256, 14, 1), (16, 14, 16)], &[(8, 14, 48)], &[(256, 14, 1), (32, 14, 6), (4, 14, 64)], &[(512, 14, 1), (32, 14, 6), (4, 14, 64)], &[(1024, 15, 1), (256, 14, 1), (16, 14, 16)],
    // v2.3.1 round 3 (profile 0x04 only; 0x01-0x03 files use 1-8): deeper / finer cascades
    &[(256, 14, 1), (32, 14, 6), (16, 14, 16), (4, 14, 64)],
    &[(1024, 15, 1), (256, 14, 1), (32, 14, 6), (16, 14, 16), (2, 14, 96)],
    &[(2048, 16, 1), (256, 14, 1), (16, 14, 16)],
    &[(512, 14, -8), (32, 10, -8), (16, 10, -8)],                       // 12 (R5: magnitude-adaptive steps, mu < 0)
    &[(256, 13, -8), (32, 10, -8), (16, 11, -8)],                       // 13 (R6: medium magnitude-adaptive, used by 16-bit fast/default)
    &[(1024, 15, -8), (256, 13, -8), (32, 10, -8), (16, 11, -8)],       // 14 (R5)
    &[(2048, 16, -8), (512, 14, -8), (32, 10, -8), (16, 11, -8)]];      // 15 (R5)
#[inline(always)] fn sat(v: i64) -> i16 { v.clamp(-32768, 32767) as i16 }
#[inline(always)] fn sgn(v: i64) -> i16 { (v > 0) as i16 - (v < 0) as i16 }
/// v2.3.1 round 5 (profile 0x04, mu < 0): magnitude-adaptive step (Monkey's-Audio-style NN filter adaptation). The adapt
/// value of a new history sample is sgn(x)·m·{4 if |x| > 3·avg, 2 if |x| > (4·avg)/3, 1 if x != 0, else 0} with m = -mu,
/// avg += (|x| - avg) / 16 (integer, truncating). After each update the adapt values 1, 2 and 8 samples back are halved
/// (arithmetic shift).
#[inline(always)] fn mac_delta(x: i64, avg: &mut i64, m: i16) -> i16 {
    let ax = (x.unsigned_abs().min(1 << 40)) as i64; let v = *avg;
    let d = if ax > v.saturating_mul(3) { m.wrapping_mul(4) } else if ax > v.saturating_mul(4) / 3 { m.wrapping_mul(2) } else if ax > 0 { m } else { 0 };
    *avg = v + (ax - v) / 16; d.wrapping_mul(sgn(x))
}
#[inline(always)] fn dot_s(w: &[i16], h: &[i16]) -> i32 { let mut s = 0i32; for k in 0..w.len() { s = s.wrapping_add(w[k] as i32 * h[k] as i32); } s }
#[inline(always)] fn upd_s(w: &mut [i16], a: &[i16], neg: bool) { if neg { for k in 0..w.len() { w[k] = w[k].wrapping_sub(a[k]); } } else { for k in 0..w.len() { w[k] = w[k].wrapping_add(a[k]); } } }

/// Fused sign-LMS step (v1.2.1 decode speed): w += s * a (s in {-1, 0, 1}, wrapping i16), then return the wrapping i32
/// dot product of the *updated* weights with the next history window. One pass over the taps instead of two; identical
/// arithmetic to a separate upd_s followed by dot_s, so the bitstream and every decoded sample are unchanged.
#[inline(always)] fn fus_s(w: &mut [i16], a: &[i16], h: &[i16], s: i16) -> i32 {
    let n = w.len(); let (a, h) = (&a[..n], &h[..n]); let mut acc = 0i32;
    for k in 0..n { let v = w[k].wrapping_add(a[k].wrapping_mul(s)); w[k] = v; acc = acc.wrapping_add(v as i32 * h[k] as i32); } acc
}

macro_rules! stage_loop { ($name:ident, $dot:path, $upd:path, $fus:path $(, #[$attr:meta])?) => {
    $(#[$attr])? #[allow(unused_unsafe)]
    unsafe fn $name(inp: &[i64], out: &mut [i64], taps: usize, sh: u32, mu: i16, undo: bool, w: &mut [i16], h: &mut [i16], a: &mut [i16], avg: &mut i64) {
        let n = inp.len(); if n == 0 { return; }
        let (out, h, a) = (&mut out[..n], &mut h[..taps + n], &mut a[..taps + n]); let w = &mut w[..taps];
        // acc = dot(weights after sample i-1's update, h[i..i + taps]); the update for sample i is fused with the dot for i + 1
        let mut acc = unsafe { $dot(w, &h[0..taps]) };
        for i in 0..n {
            let p = (acc >> sh) as i64;
            let (x, e) = if undo { let e = inp[i]; (e.wrapping_add(p), e) } else { let x = inp[i]; (x, x.wrapping_sub(p)) };
            out[i] = if undo { x } else { e };
            h[i + taps] = sat(x); a[i + taps] = if mu >= 0 { sgn(x) * mu } else { mac_delta(x, avg, mu.wrapping_neg()) };
            if i + 1 < n { acc = unsafe { $fus(w, &a[i..i + taps], &h[i + 1..i + 1 + taps], sgn(e)) }; }
            else if e != 0 { unsafe { $upd(w, &a[i..i + taps], e < 0) } }
            if mu < 0 { let j = i + taps; a[j - 1] >>= 1; a[j - 2] >>= 1; if j >= 8 { a[j - 8] >>= 1; } }
        }
    } } }
#[inline(always)] unsafe fn dot_sc(w: &[i16], h: &[i16]) -> i32 { dot_s(w, h) }
#[inline(always)] unsafe fn upd_sc(w: &mut [i16], a: &[i16], neg: bool) { upd_s(w, a, neg) }
#[inline(always)] unsafe fn fus_sc(w: &mut [i16], a: &[i16], h: &[i16], s: i16) -> i32 { fus_s(w, a, h, s) }
stage_loop!(run_scalar, dot_sc, upd_sc, fus_sc);

#[cfg(target_arch = "x86_64")]
mod x86 {
    use std::arch::x86_64::*;
    #[inline(always)] pub unsafe fn dot_sse2(w: &[i16], h: &[i16]) -> i32 {
        let n = w.len(); if n % 8 != 0 { return super::dot_s(w, h); }
        let mut acc = _mm_setzero_si128(); let mut k = 0;
        while k < n { acc = _mm_add_epi32(acc, _mm_madd_epi16(_mm_loadu_si128(w.as_ptr().add(k) as *const __m128i), _mm_loadu_si128(h.as_ptr().add(k) as *const __m128i))); k += 8; }
        let t = _mm_add_epi32(acc, _mm_shuffle_epi32(acc, 0x4e)); let t = _mm_add_epi32(t, _mm_shuffle_epi32(t, 0xb1)); _mm_cvtsi128_si32(t)
    }
    #[inline(always)] pub unsafe fn upd_sse2(w: &mut [i16], a: &[i16], neg: bool) {
        let n = w.len(); if n % 8 != 0 { return super::upd_s(w, a, neg); } let mut k = 0;
        while k < n { let pw = w.as_mut_ptr().add(k) as *mut __m128i; let va = _mm_loadu_si128(a.as_ptr().add(k) as *const __m128i); let vw = _mm_loadu_si128(pw);
            _mm_storeu_si128(pw, if neg { _mm_sub_epi16(vw, va) } else { _mm_add_epi16(vw, va) }); k += 8; }
    }
    #[inline(always)] pub unsafe fn fus_sse2(w: &mut [i16], a: &[i16], h: &[i16], s: i16) -> i32 {
        let n = w.len(); if n % 8 != 0 || a.len() < n || h.len() < n { return super::fus_s(w, a, h, s); }
        let vs = _mm_set1_epi16(s); let mut acc = _mm_setzero_si128(); let mut k = 0;
        while k < n { let pw = w.as_mut_ptr().add(k) as *mut __m128i;
            let vw = _mm_add_epi16(_mm_loadu_si128(pw), _mm_mullo_epi16(_mm_loadu_si128(a.as_ptr().add(k) as *const __m128i), vs)); _mm_storeu_si128(pw, vw);
            acc = _mm_add_epi32(acc, _mm_madd_epi16(vw, _mm_loadu_si128(h.as_ptr().add(k) as *const __m128i))); k += 8; }
        let t = _mm_add_epi32(acc, _mm_shuffle_epi32(acc, 0x4e)); let t = _mm_add_epi32(t, _mm_shuffle_epi32(t, 0xb1)); _mm_cvtsi128_si32(t)
    }
    /// AVX2 fused update + dot, two independent accumulators; _mm256_sign_epi16 gives -a / 0 / a exactly (wrapping on -32768).
    #[inline(always)] pub unsafe fn fus_avx2(w: &mut [i16], a: &[i16], h: &[i16], s: i16) -> i32 {
        let n = w.len(); if n % 16 != 0 || a.len() < n || h.len() < n { return fus_sse2(w, a, h, s); }
        let vs = _mm256_set1_epi16(s); let (mut c0, mut c1) = (_mm256_setzero_si256(), _mm256_setzero_si256()); let mut k = 0;
        let (pw, pa, ph) = (w.as_mut_ptr(), a.as_ptr(), h.as_ptr());
        while k + 32 <= n {
            let w0 = _mm256_add_epi16(_mm256_loadu_si256(pw.add(k) as *const __m256i), _mm256_sign_epi16(_mm256_loadu_si256(pa.add(k) as *const __m256i), vs));
            let w1 = _mm256_add_epi16(_mm256_loadu_si256(pw.add(k + 16) as *const __m256i), _mm256_sign_epi16(_mm256_loadu_si256(pa.add(k + 16) as *const __m256i), vs));
            _mm256_storeu_si256(pw.add(k) as *mut __m256i, w0); _mm256_storeu_si256(pw.add(k + 16) as *mut __m256i, w1);
            c0 = _mm256_add_epi32(c0, _mm256_madd_epi16(w0, _mm256_loadu_si256(ph.add(k) as *const __m256i)));
            c1 = _mm256_add_epi32(c1, _mm256_madd_epi16(w1, _mm256_loadu_si256(ph.add(k + 16) as *const __m256i))); k += 32; }
        if k < n { let w0 = _mm256_add_epi16(_mm256_loadu_si256(pw.add(k) as *const __m256i), _mm256_sign_epi16(_mm256_loadu_si256(pa.add(k) as *const __m256i), vs));
            _mm256_storeu_si256(pw.add(k) as *mut __m256i, w0); c0 = _mm256_add_epi32(c0, _mm256_madd_epi16(w0, _mm256_loadu_si256(ph.add(k) as *const __m256i))); }
        let acc = _mm256_add_epi32(c0, c1);
        let t = _mm_add_epi32(_mm256_castsi256_si128(acc), _mm256_extracti128_si256(acc, 1));
        let t = _mm_add_epi32(t, _mm_shuffle_epi32(t, 0x4e)); let t = _mm_add_epi32(t, _mm_shuffle_epi32(t, 0xb1)); _mm_cvtsi128_si32(t)
    }
    #[inline(always)] pub unsafe fn dot_avx2(w: &[i16], h: &[i16]) -> i32 {
        let n = w.len(); if n % 16 != 0 { return dot_sse2(w, h); }
        let mut acc = _mm256_setzero_si256(); let mut k = 0;
        while k < n { acc = _mm256_add_epi32(acc, _mm256_madd_epi16(_mm256_loadu_si256(w.as_ptr().add(k) as *const __m256i), _mm256_loadu_si256(h.as_ptr().add(k) as *const __m256i))); k += 16; }
        let t = _mm_add_epi32(_mm256_castsi256_si128(acc), _mm256_extracti128_si256(acc, 1));
        let t = _mm_add_epi32(t, _mm_shuffle_epi32(t, 0x4e)); let t = _mm_add_epi32(t, _mm_shuffle_epi32(t, 0xb1)); _mm_cvtsi128_si32(t)
    }
    #[inline(always)] pub unsafe fn upd_avx2(w: &mut [i16], a: &[i16], neg: bool) {
        let n = w.len(); if n % 16 != 0 { return upd_sse2(w, a, neg); } let mut k = 0;
        while k < n { let pw = w.as_mut_ptr().add(k) as *mut __m256i; let va = _mm256_loadu_si256(a.as_ptr().add(k) as *const __m256i); let vw = _mm256_loadu_si256(pw);
            _mm256_storeu_si256(pw, if neg { _mm256_sub_epi16(vw, va) } else { _mm256_add_epi16(vw, va) }); k += 16; }
    }
}
#[cfg(target_arch = "x86_64")] stage_loop!(run_sse2, x86::dot_sse2, x86::upd_sse2, x86::fus_sse2);
#[cfg(target_arch = "x86_64")] stage_loop!(run_avx2, x86::dot_avx2, x86::upd_avx2, x86::fus_avx2, #[target_feature(enable = "avx2")]);

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
mod wsimd {
    use std::arch::wasm32::*;
    #[inline(always)] pub unsafe fn dot(w: &[i16], h: &[i16]) -> i32 {
        let n = w.len(); if n % 8 != 0 { return super::dot_s(w, h); }
        let mut acc = i32x4_splat(0); let mut k = 0;
        while k < n { acc = i32x4_add(acc, i32x4_dot_i16x8(v128_load(w.as_ptr().add(k) as *const v128), v128_load(h.as_ptr().add(k) as *const v128))); k += 8; }
        i32x4_extract_lane::<0>(acc).wrapping_add(i32x4_extract_lane::<1>(acc)).wrapping_add(i32x4_extract_lane::<2>(acc)).wrapping_add(i32x4_extract_lane::<3>(acc))
    }
    #[inline(always)] pub unsafe fn fus(w: &mut [i16], a: &[i16], h: &[i16], s: i16) -> i32 {
        let n = w.len(); if n % 8 != 0 || a.len() < n || h.len() < n { return super::fus_s(w, a, h, s); }
        let vs = i16x8_splat(s); let mut acc = i32x4_splat(0); let mut k = 0;
        while k < n { let pw = w.as_mut_ptr().add(k) as *mut v128;
            let vw = i16x8_add(v128_load(pw), i16x8_mul(v128_load(a.as_ptr().add(k) as *const v128), vs)); v128_store(pw, vw);
            acc = i32x4_add(acc, i32x4_dot_i16x8(vw, v128_load(h.as_ptr().add(k) as *const v128))); k += 8; }
        i32x4_extract_lane::<0>(acc).wrapping_add(i32x4_extract_lane::<1>(acc)).wrapping_add(i32x4_extract_lane::<2>(acc)).wrapping_add(i32x4_extract_lane::<3>(acc))
    }
    #[inline(always)] pub unsafe fn upd(w: &mut [i16], a: &[i16], neg: bool) {
        let n = w.len(); if n % 8 != 0 { return super::upd_s(w, a, neg); } let mut k = 0;
        while k < n { let pw = w.as_mut_ptr().add(k) as *mut v128; let va = v128_load(a.as_ptr().add(k) as *const v128); let vw = v128_load(pw);
            v128_store(pw, if neg { i16x8_sub(vw, va) } else { i16x8_add(vw, va) }); k += 8; }
    }
}
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))] stage_loop!(run_wasm, wsimd::dot, wsimd::upd, wsimd::fus);

/// v2.3.1 ARM NEON kernels (aarch64 always has NEON). Same wrapping i16 x i16 -> i32 lane sums as SSE2/AVX2/WASM
/// (vmlal_s16 is modular per lane and wrapping addition is associative), so every build stays bit-identical.
#[cfg(target_arch = "aarch64")]
mod neon {
    use std::arch::aarch64::*;
    #[inline(always)] pub unsafe fn dot(w: &[i16], h: &[i16]) -> i32 {
        let n = w.len(); let h = &h[..n]; let mut acc = vdupq_n_s32(0); let mut k = 0;
        while k + 8 <= n { let a = vld1q_s16(w.as_ptr().add(k)); let b = vld1q_s16(h.as_ptr().add(k));
            acc = vmlal_s16(acc, vget_low_s16(a), vget_low_s16(b)); acc = vmlal_high_s16(acc, a, b); k += 8; }
        let mut s = vaddvq_s32(acc); while k < n { s = s.wrapping_add(w[k] as i32 * h[k] as i32); k += 1; } s
    }
    #[inline(always)] pub unsafe fn upd(w: &mut [i16], a: &[i16], neg: bool) {
        let n = w.len(); let a = &a[..n]; let mut k = 0;
        while k + 8 <= n { let x = vld1q_s16(w.as_ptr().add(k)); let y = vld1q_s16(a.as_ptr().add(k));
            vst1q_s16(w.as_mut_ptr().add(k), if neg { vsubq_s16(x, y) } else { vaddq_s16(x, y) }); k += 8; }
        while k < n { w[k] = if neg { w[k].wrapping_sub(a[k]) } else { w[k].wrapping_add(a[k]) }; k += 1; }
    }
    #[inline(always)] pub unsafe fn fus(w: &mut [i16], a: &[i16], h: &[i16], s: i16) -> i32 {
        let n = w.len(); let (a, h) = (&a[..n], &h[..n]); let sv = vdupq_n_s16(s); let mut acc = vdupq_n_s32(0); let mut k = 0;
        while k + 8 <= n { let x = vmlaq_s16(vld1q_s16(w.as_ptr().add(k)), vld1q_s16(a.as_ptr().add(k)), sv); vst1q_s16(w.as_mut_ptr().add(k), x);
            let b = vld1q_s16(h.as_ptr().add(k)); acc = vmlal_s16(acc, vget_low_s16(x), vget_low_s16(b)); acc = vmlal_high_s16(acc, x, b); k += 8; }
        let mut r = vaddvq_s32(acc);
        while k < n { let v = w[k].wrapping_add(a[k].wrapping_mul(s)); w[k] = v; r = r.wrapping_add(v as i32 * h[k] as i32); k += 1; } r
    }
}
#[cfg(target_arch = "aarch64")] stage_loop!(run_neon, neon::dot, neon::upd, neon::fus);

/// v2.4 decode-speed pass: ARM NEON parity of the x86 undo2 (16 / 32 taps) and undo3 (>= 48 taps, multiple of 16) decode kernels.
/// 8-lane (128-bit) register windows of the a- and h-history slide by one lane per sample; the newest tap is handled in scalar
/// (last weight wl updated with adapt value pa; newest history sample enters the dot as wl*hx), so register lanes only carry
/// samples at least one iteration old. Same wrapping i16 / i32 arithmetic as stage_loop: identical output.
#[cfg(target_arch = "aarch64")]
mod neon_dec {
    use std::arch::aarch64::*;
    use super::{sat, sgn, mac_delta};
    #[inline(always)] unsafe fn madd8(w: int16x8_t, h: int16x8_t) -> int32x4_t { vmlal_high_s16(vmlal_s16(vdupq_n_s32(0), vget_low_s16(w), vget_low_s16(h)), w, h) }
    /// slide an NV-vector window down by one lane and put `val` at lane 8*NV - 2 (lane 8*NV - 1 stays 0)
    #[inline(always)] unsafe fn slide_ins<const NV: usize>(v: &mut [int16x8_t; NV], val: i16) {
        for j in 0..NV - 1 { v[j] = vextq_s16(v[j], v[j + 1], 1); }
        let t = vextq_s16(v[NV - 1], vdupq_n_s16(0), 1);
        v[NV - 1] = vsetq_lane_s16(val, t, 6);
    }
    /// magnitude-adaptive halving of lanes 8 and 14 of the last 16-lane chunk (= lanes 0 and 6 of its second vector)
    #[inline(always)] unsafe fn halve_0_6(v: int16x8_t) -> int16x8_t {
        let m = vld1q_s16([-1i16, 0, 0, 0, 0, 0, -1, 0].as_ptr());
        vorrq_s16(vbicq_s16(v, m), vandq_s16(m, vshrq_n_s16(v, 1)))
    }
    /// NV = taps / 8 (2 or 4) for 16 / 32 taps.
    pub unsafe fn undo2_neon<const NV: usize, const MAC: bool>(inp: &[i64], out: &mut [i64], sh: u32, mu: i16, w: &mut [i16], h: &mut [i16], a: &mut [i16], avg: &mut i64) {
        let taps = NV * 8; let n = inp.len(); if n == 0 { return; }
        let (out, h, a) = (&mut out[..n], &mut h[..taps + n], &mut a[..taps + n]); let w = &mut w[..taps];
        let (hp, ap) = (h.as_mut_ptr(), a.as_mut_ptr());
        let mut wv = [vdupq_n_s16(0); NV]; let mut av = [vdupq_n_s16(0); NV]; let mut hv = [vdupq_n_s16(0); NV];
        for j in 0..NV { wv[j] = vld1q_s16(w.as_ptr().add(8 * j)); av[j] = vld1q_s16(ap.add(8 * j)); hv[j] = vld1q_s16(hp.add(1 + 8 * j)); }
        let mut acc = { let mut d = vdupq_n_s32(0); for j in 0..NV { d = vaddq_s32(d, madd8(wv[j], vld1q_s16(hp.add(8 * j)))); } vaddvq_s32(d) };
        let mut wl = w[taps - 1]; let mut pa = *ap.add(taps - 1);
        for i in 0..n {
            let e = *inp.get_unchecked(i); let s = sgn(e); let vs = vdupq_n_s16(s);
            for j in 0..NV { wv[j] = vaddq_s16(wv[j], vmulq_s16(av[j], vs)); }
            wl = wl.wrapping_add(pa.wrapping_mul(s));
            let mut d = madd8(wv[0], hv[0]); for j in 1..NV { d = vaddq_s32(d, madd8(wv[j], hv[j])); }
            let vpart = vaddvq_s32(d);
            let x = e.wrapping_add((acc >> sh) as i64);
            *out.get_unchecked_mut(i) = x;
            let hx = sat(x); let anew = if !MAC { sgn(x) * mu } else { mac_delta(x, avg, mu.wrapping_neg()) }; *hp.add(i + taps) = hx; *ap.add(i + taps) = anew;
            acc = vpart.wrapping_add(wl as i32 * hx as i32);
            if MAC { let j = i + taps; pa >>= 1; *ap.add(j - 1) >>= 1; *ap.add(j - 2) >>= 1; *ap.add(j - 8) >>= 1; av[NV - 1] = halve_0_6(av[NV - 1]); }
            slide_ins(&mut av, pa); slide_ins(&mut hv, hx); pa = anew;
        }
        for j in 0..NV { vst1q_s16(w.as_mut_ptr().add(8 * j), wv[j]); } w[taps - 1] = wl;
    }
    /// long-stage decode (taps % 16 == 0, taps >= 48): chunks before the last 16 taps stay in memory; the last chunk uses the
    /// sliding-register scheme.
    pub unsafe fn undo3_neon(inp: &[i64], out: &mut [i64], taps: usize, sh: u32, mu: i16, w: &mut [i16], h: &mut [i16], a: &mut [i16], avg: &mut i64) {
        let n = inp.len(); if n == 0 { return; }
        let (out, h, a) = (&mut out[..n], &mut h[..taps + n], &mut a[..taps + n]); let w = &mut w[..taps];
        let (hp, ap, wp) = (h.as_mut_ptr(), a.as_mut_ptr(), w.as_mut_ptr());
        let l = taps - 16; let nb8 = l / 8;
        let mut wv = [vld1q_s16(wp.add(l)), vld1q_s16(wp.add(l + 8))]; let mut av = [vld1q_s16(ap.add(l)), vld1q_s16(ap.add(l + 8))];
        let mut hv = [vld1q_s16(hp.add(1 + l)), vld1q_s16(hp.add(1 + l + 8))];
        let mut acc = { let mut d = vdupq_n_s32(0); for j in 0..taps / 8 { d = vaddq_s32(d, madd8(vld1q_s16(wp.add(8 * j)), vld1q_s16(hp.add(8 * j)))); } vaddvq_s32(d) };
        let mut wl = *wp.add(taps - 1); let mut pa = *ap.add(taps - 1);
        for i in 0..n {
            let e = *inp.get_unchecked(i); let s = sgn(e);
            let (mut d0, mut d1) = (vdupq_n_s32(0), vdupq_n_s32(0));
            if s != 0 { let vs = vdupq_n_s16(s); let mut j = 0;
                while j < nb8 { let p = wp.add(8 * j); let nw = vaddq_s16(vld1q_s16(p), vmulq_s16(vld1q_s16(ap.add(i + 8 * j)), vs)); vst1q_s16(p, nw);
                    let m = madd8(nw, vld1q_s16(hp.add(i + 1 + 8 * j))); if j & 1 == 0 { d0 = vaddq_s32(d0, m); } else { d1 = vaddq_s32(d1, m); } j += 1; }
                wv[0] = vaddq_s16(wv[0], vmulq_s16(av[0], vs)); wv[1] = vaddq_s16(wv[1], vmulq_s16(av[1], vs)); wl = wl.wrapping_add(pa.wrapping_mul(s));
            } else { let mut j = 0;
                while j < nb8 { let m = madd8(vld1q_s16(wp.add(8 * j)), vld1q_s16(hp.add(i + 1 + 8 * j))); if j & 1 == 0 { d0 = vaddq_s32(d0, m); } else { d1 = vaddq_s32(d1, m); } j += 1; } }
            let dl = vaddq_s32(madd8(wv[0], hv[0]), madd8(wv[1], hv[1]));
            let vpart = vaddvq_s32(vaddq_s32(vaddq_s32(d0, d1), dl));
            let x = e.wrapping_add((acc >> sh) as i64);
            *out.get_unchecked_mut(i) = x;
            let hx = sat(x); let anew = if mu >= 0 { sgn(x) * mu } else { mac_delta(x, avg, mu.wrapping_neg()) }; *hp.add(i + taps) = hx; *ap.add(i + taps) = anew;
            acc = vpart.wrapping_add(wl as i32 * hx as i32);
            if mu < 0 { let j = i + taps; pa >>= 1; *ap.add(j - 1) >>= 1; *ap.add(j - 2) >>= 1; *ap.add(j - 8) >>= 1; av[1] = halve_0_6(av[1]); }
            slide_ins(&mut av, pa); slide_ins(&mut hv, hx); pa = anew;
        }
        vst1q_s16(wp.add(l), wv[0]); vst1q_s16(wp.add(l + 8), wv[1]); *wp.add(taps - 1) = wl;
    }
}


/// v2.4 P3: register-resident kernels for the short stages (8 / 16 / 32 taps) that dominate default decode. The weights stay in
/// SIMD registers for the whole run instead of being loaded and stored every sample. Same wrapping i16 / i32 arithmetic as
/// stage_loop (wrapping i32 sums are order-independent), so every output sample is identical.
#[cfg(target_arch = "x86_64")]
mod small {
    use std::arch::x86_64::*;
    use super::{sat, sgn, mac_delta};
    #[inline(always)] unsafe fn hsum256(v: __m256i) -> i32 {
        let t = _mm_add_epi32(_mm256_castsi256_si128(v), _mm256_extracti128_si256(v, 1));
        let t = _mm_add_epi32(t, _mm_shuffle_epi32(t, 0x4e)); let t = _mm_add_epi32(t, _mm_shuffle_epi32(t, 0xb1)); _mm_cvtsi128_si32(t) }
    #[inline(always)] unsafe fn hsum128(t: __m128i) -> i32 {
        let t = _mm_add_epi32(t, _mm_shuffle_epi32(t, 0x4e)); let t = _mm_add_epi32(t, _mm_shuffle_epi32(t, 0xb1)); _mm_cvtsi128_si32(t) }
    /// NV = taps / 16 (1 or 2).
    #[target_feature(enable = "avx2")]
    pub unsafe fn run_avx2_reg<const NV: usize>(inp: &[i64], out: &mut [i64], sh: u32, mu: i16, undo: bool, w: &mut [i16], h: &mut [i16], a: &mut [i16], avg: &mut i64) {
        let taps = NV * 16; let n = inp.len(); if n == 0 { return; }
        let (out, h, a) = (&mut out[..n], &mut h[..taps + n], &mut a[..taps + n]); let w = &mut w[..taps];
        let (hp, ap) = (h.as_mut_ptr(), a.as_mut_ptr());
        let mut wv = [_mm256_setzero_si256(); NV];
        for j in 0..NV { wv[j] = _mm256_loadu_si256(w.as_ptr().add(16 * j) as *const __m256i); }
        let dot = |wv: &[__m256i; NV], hq: *const i16| -> i32 { let mut s = _mm256_madd_epi16(wv[0], _mm256_loadu_si256(hq as *const __m256i));
            for j in 1..NV { s = _mm256_add_epi32(s, _mm256_madd_epi16(wv[j], _mm256_loadu_si256(hq.add(16 * j) as *const __m256i))); } hsum256(s) };
        let mut acc = dot(&wv, hp);
        for i in 0..n {
            let p = (acc >> sh) as i64;
            let (x, e) = if undo { let e = *inp.get_unchecked(i); (e.wrapping_add(p), e) } else { let x = *inp.get_unchecked(i); (x, x.wrapping_sub(p)) };
            *out.get_unchecked_mut(i) = if undo { x } else { e };
            *hp.add(i + taps) = sat(x); *ap.add(i + taps) = if mu >= 0 { sgn(x) * mu } else { mac_delta(x, avg, mu.wrapping_neg()) };
            let s = sgn(e);
            if s != 0 { let vs = _mm256_set1_epi16(s); for j in 0..NV { wv[j] = _mm256_add_epi16(wv[j], _mm256_sign_epi16(_mm256_loadu_si256(ap.add(i + 16 * j) as *const __m256i), vs)); } }
            if i + 1 < n { acc = dot(&wv, hp.add(i + 1)); }
            if mu < 0 { let j = i + taps; *ap.add(j - 1) >>= 1; *ap.add(j - 2) >>= 1; if j >= 8 { *ap.add(j - 8) >>= 1; } }
        }
        for j in 0..NV { _mm256_storeu_si256(w.as_mut_ptr().add(16 * j) as *mut __m256i, wv[j]); }
    }
    /// 8 taps (SSE2 + SSSE3 sign).
    #[target_feature(enable = "avx2")]
    pub unsafe fn run_reg8(inp: &[i64], out: &mut [i64], sh: u32, mu: i16, undo: bool, w: &mut [i16], h: &mut [i16], a: &mut [i16], avg: &mut i64) {
        let taps = 8; let n = inp.len(); if n == 0 { return; }
        let (out, h, a) = (&mut out[..n], &mut h[..taps + n], &mut a[..taps + n]); let w = &mut w[..taps];
        let (hp, ap) = (h.as_mut_ptr(), a.as_mut_ptr());
        let mut wv = _mm_loadu_si128(w.as_ptr() as *const __m128i);
        let mut acc = hsum128(_mm_madd_epi16(wv, _mm_loadu_si128(hp as *const __m128i)));
        for i in 0..n {
            let p = (acc >> sh) as i64;
            let (x, e) = if undo { let e = *inp.get_unchecked(i); (e.wrapping_add(p), e) } else { let x = *inp.get_unchecked(i); (x, x.wrapping_sub(p)) };
            *out.get_unchecked_mut(i) = if undo { x } else { e };
            *hp.add(i + taps) = sat(x); *ap.add(i + taps) = if mu >= 0 { sgn(x) * mu } else { mac_delta(x, avg, mu.wrapping_neg()) };
            let s = sgn(e);
            if s != 0 { wv = _mm_add_epi16(wv, _mm_sign_epi16(_mm_loadu_si128(ap.add(i) as *const __m128i), _mm_set1_epi16(s))); }
            if i + 1 < n { acc = hsum128(_mm_madd_epi16(wv, _mm_loadu_si128(hp.add(i + 1) as *const __m128i))); }
            if mu < 0 { let j = i + taps; *ap.add(j - 1) >>= 1; *ap.add(j - 2) >>= 1; if j >= 8 { *ap.add(j - 8) >>= 1; } }
        }
        _mm_storeu_si128(w.as_mut_ptr() as *mut __m128i, wv);
    }

    /// v2.4 P3 decode (undo) kernels: in decode e_i is known up front, so the weight update w += sgn(e_i)·a[i..i+T] and the dot over
    /// the next window minus its newest lane are off the critical path; only x_i = e_i + (acc >> sh) and the newest product
    /// w[T-1]·sat(x_i) remain on it. h[i+T] is still 0 when the window is read (h past the carried history is zero-filled and written
    /// once), so the vector dot covers exactly the older T-1 lanes. Wrapping i32 sums are order-independent: identical output.
    #[target_feature(enable = "avx2")]
    pub unsafe fn undo_avx2_reg<const NV: usize>(inp: &[i64], out: &mut [i64], sh: u32, mu: i16, w: &mut [i16], h: &mut [i16], a: &mut [i16], avg: &mut i64) {
        let taps = NV * 16; let n = inp.len(); if n == 0 { return; }
        let (out, h, a) = (&mut out[..n], &mut h[..taps + n], &mut a[..taps + n]); let w = &mut w[..taps];
        let (hp, ap) = (h.as_mut_ptr(), a.as_mut_ptr());
        let mut wv = [_mm256_setzero_si256(); NV];
        for j in 0..NV { wv[j] = _mm256_loadu_si256(w.as_ptr().add(16 * j) as *const __m256i); }
        let dot = |wv: &[__m256i; NV], hq: *const i16| -> i32 { let mut s = _mm256_madd_epi16(wv[0], _mm256_loadu_si256(hq as *const __m256i));
            for j in 1..NV { s = _mm256_add_epi32(s, _mm256_madd_epi16(wv[j], _mm256_loadu_si256(hq.add(16 * j) as *const __m256i))); } hsum256(s) };
        let mut acc = dot(&wv, hp);
        for i in 0..n {
            let e = *inp.get_unchecked(i); let s = sgn(e);
            if s != 0 { let vs = _mm256_set1_epi16(s); for j in 0..NV { wv[j] = _mm256_add_epi16(wv[j], _mm256_sign_epi16(_mm256_loadu_si256(ap.add(i + 16 * j) as *const __m256i), vs)); } }
            let more = i + 1 < n;
            let (vpart, wl) = if more { (dot(&wv, hp.add(i + 1)), _mm256_extract_epi16::<15>(wv[NV - 1]) as i16) } else { (0, 0) };
            let x = e.wrapping_add((acc >> sh) as i64);
            *out.get_unchecked_mut(i) = x;
            let hx = sat(x); *hp.add(i + taps) = hx; *ap.add(i + taps) = if mu >= 0 { sgn(x) * mu } else { mac_delta(x, avg, mu.wrapping_neg()) };
            if more { acc = vpart.wrapping_add(wl as i32 * hx as i32); }
            if mu < 0 { let j = i + taps; *ap.add(j - 1) >>= 1; *ap.add(j - 2) >>= 1; if j >= 8 { *ap.add(j - 8) >>= 1; } }
        }
        for j in 0..NV { _mm256_storeu_si256(w.as_mut_ptr().add(16 * j) as *mut __m256i, wv[j]); }
    }

    /// v2.4 P3 decode kernel v2 (mu >= 0, 16 / 32 taps): the a- and h-windows live in registers and slide by one lane per sample, so
    /// no load ever overlaps a just-written store (store-forwarding stalls dominated v1). The newest lane is handled in scalar: the
    /// last weight wl is updated with the newest adapt value pa, and the newest history sample enters the dot as wl·hx. Register
    /// lanes 0..T-2 carry samples that are at least one iteration old, so the slides are off the critical path. Same wrapping
    /// arithmetic as stage_loop: identical output.
    /// magnitude-adaptive stages: arithmetic halving of lanes 8 and 14 (a[i+T-8], a[i+T-2] of the last register chunk)
    #[inline(always)] unsafe fn halve_8_14(v: __m256i) -> __m256i {
        let m = _mm256_setr_epi16(0, 0, 0, 0, 0, 0, 0, 0, -1, 0, 0, 0, 0, 0, -1, 0);
        _mm256_or_si256(_mm256_andnot_si256(m, v), _mm256_and_si256(m, _mm256_srai_epi16(v, 1))) }
    #[inline(always)] unsafe fn slide(lo: __m256i, hi: __m256i) -> __m256i { _mm256_alignr_epi8(_mm256_permute2x128_si256(lo, hi, 0x21), lo, 2) }
    #[inline(always)] unsafe fn slide_top(v: __m256i, val: i16) -> __m256i { _mm256_insert_epi16::<14>(_mm256_alignr_epi8(_mm256_permute2x128_si256(v, v, 0x81), v, 2), val) }
    #[target_feature(enable = "avx2")]
    pub unsafe fn undo2_avx2<const NV: usize, const MAC: bool>(inp: &[i64], out: &mut [i64], sh: u32, mu: i16, w: &mut [i16], h: &mut [i16], a: &mut [i16], avg: &mut i64) {
        let taps = NV * 16; let n = inp.len(); if n == 0 { return; }
        let (out, h, a) = (&mut out[..n], &mut h[..taps + n], &mut a[..taps + n]); let w = &mut w[..taps];
        let (hp, ap) = (h.as_mut_ptr(), a.as_mut_ptr());
        let mut wv = [_mm256_setzero_si256(); NV]; let mut av = [_mm256_setzero_si256(); NV]; let mut hv = [_mm256_setzero_si256(); NV];
        for j in 0..NV { wv[j] = _mm256_loadu_si256(w.as_ptr().add(16 * j) as *const __m256i); av[j] = _mm256_loadu_si256(ap.add(16 * j) as *const __m256i);
            hv[j] = _mm256_loadu_si256(hp.add(1 + 16 * j) as *const __m256i); }
        let mut acc = { let mut s = _mm256_madd_epi16(wv[0], _mm256_loadu_si256(hp as *const __m256i));
            for j in 1..NV { s = _mm256_add_epi32(s, _mm256_madd_epi16(wv[j], _mm256_loadu_si256(hp.add(16 * j) as *const __m256i))); } hsum256(s) };
        let mut wl = w[taps - 1]; let mut pa = *ap.add(taps - 1);
        for i in 0..n {
            let e = *inp.get_unchecked(i); let s = sgn(e);
            let vs = _mm256_set1_epi16(s);
            for j in 0..NV { wv[j] = _mm256_add_epi16(wv[j], _mm256_sign_epi16(av[j], vs)); }
            wl = wl.wrapping_add(pa.wrapping_mul(s));
            let mut d = _mm256_madd_epi16(wv[0], hv[0]); for j in 1..NV { d = _mm256_add_epi32(d, _mm256_madd_epi16(wv[j], hv[j])); }
            let vpart = hsum256(d);
            let x = e.wrapping_add((acc >> sh) as i64);
            *out.get_unchecked_mut(i) = x;
            let hx = sat(x); let anew = if !MAC { sgn(x) * mu } else { mac_delta(x, avg, mu.wrapping_neg()) }; *hp.add(i + taps) = hx; *ap.add(i + taps) = anew;
            acc = vpart.wrapping_add(wl as i32 * hx as i32);
            if MAC { let j = i + taps; pa >>= 1; *ap.add(j - 1) >>= 1; *ap.add(j - 2) >>= 1; *ap.add(j - 8) >>= 1; av[NV - 1] = halve_8_14(av[NV - 1]); }
            if NV == 1 { av[0] = slide_top(av[0], pa); hv[0] = slide_top(hv[0], hx); }
            else { av[0] = slide(av[0], av[1]); av[1] = slide_top(av[1], pa); hv[0] = slide(hv[0], hv[1]); hv[1] = slide_top(hv[1], hx); }
            pa = anew;
        }
        for j in 0..NV { _mm256_storeu_si256(w.as_mut_ptr().add(16 * j) as *mut __m256i, wv[j]); } w[taps - 1] = wl;
    }

    /// v2.4 P3: long-stage decode (mu >= 0, taps % 16 == 0, taps >= 48). Chunks 0..T/16-2 stay in memory (their newest element is at
    /// least 16 samples old, so loads never wait on a pending store); the last chunk uses the sliding-register scheme of undo2_avx2.
    #[target_feature(enable = "avx2")]
    pub unsafe fn undo3_avx2(inp: &[i64], out: &mut [i64], taps: usize, sh: u32, mu: i16, w: &mut [i16], h: &mut [i16], a: &mut [i16], avg: &mut i64) {
        let n = inp.len(); if n == 0 { return; }
        let (out, h, a) = (&mut out[..n], &mut h[..taps + n], &mut a[..taps + n]); let w = &mut w[..taps];
        let (hp, ap, wp) = (h.as_mut_ptr(), a.as_mut_ptr(), w.as_mut_ptr());
        let nb = taps / 16 - 1; let l = nb * 16;
        let mut wv = _mm256_loadu_si256(wp.add(l) as *const __m256i); let mut av = _mm256_loadu_si256(ap.add(l) as *const __m256i);
        let mut hv = _mm256_loadu_si256(hp.add(1 + l) as *const __m256i);
        let mut acc = { let mut s = _mm256_setzero_si256(); for j in 0..=nb { s = _mm256_add_epi32(s, _mm256_madd_epi16(_mm256_loadu_si256(wp.add(16 * j) as *const __m256i), _mm256_loadu_si256(hp.add(16 * j) as *const __m256i))); } hsum256(s) };
        let mut wl = *wp.add(taps - 1); let mut pa = *ap.add(taps - 1);
        for i in 0..n {
            let e = *inp.get_unchecked(i); let s = sgn(e);
            let (mut d0, mut d1) = (_mm256_setzero_si256(), _mm256_setzero_si256());
            if s != 0 { let vs = _mm256_set1_epi16(s);
                let mut j = 0; while j < nb { let p = wp.add(16 * j) as *mut __m256i; let nw = _mm256_add_epi16(_mm256_loadu_si256(p), _mm256_sign_epi16(_mm256_loadu_si256(ap.add(i + 16 * j) as *const __m256i), vs));
                    _mm256_storeu_si256(p, nw); let m = _mm256_madd_epi16(nw, _mm256_loadu_si256(hp.add(i + 1 + 16 * j) as *const __m256i)); if j & 1 == 0 { d0 = _mm256_add_epi32(d0, m); } else { d1 = _mm256_add_epi32(d1, m); } j += 1; }
                wv = _mm256_add_epi16(wv, _mm256_sign_epi16(av, vs)); wl = wl.wrapping_add(pa.wrapping_mul(s));
            } else { let mut j = 0; while j < nb { let m = _mm256_madd_epi16(_mm256_loadu_si256(wp.add(16 * j) as *const __m256i), _mm256_loadu_si256(hp.add(i + 1 + 16 * j) as *const __m256i)); if j & 1 == 0 { d0 = _mm256_add_epi32(d0, m); } else { d1 = _mm256_add_epi32(d1, m); } j += 1; } }
            let vpart = hsum256(_mm256_add_epi32(_mm256_add_epi32(d0, d1), _mm256_madd_epi16(wv, hv)));
            let x = e.wrapping_add((acc >> sh) as i64);
            *out.get_unchecked_mut(i) = x;
            let hx = sat(x); let anew = if mu >= 0 { sgn(x) * mu } else { mac_delta(x, avg, mu.wrapping_neg()) }; *hp.add(i + taps) = hx; *ap.add(i + taps) = anew;
            acc = vpart.wrapping_add(wl as i32 * hx as i32);
            if mu < 0 { let j = i + taps; pa >>= 1; *ap.add(j - 1) >>= 1; *ap.add(j - 2) >>= 1; *ap.add(j - 8) >>= 1; av = halve_8_14(av); }
            av = slide_top(av, pa); hv = slide_top(hv, hx); pa = anew;
        }
        _mm256_storeu_si256(wp.add(l) as *mut __m256i, wv); *wp.add(taps - 1) = wl;
    }
    #[target_feature(enable = "avx2")]
    pub unsafe fn undo_reg8(inp: &[i64], out: &mut [i64], sh: u32, mu: i16, w: &mut [i16], h: &mut [i16], a: &mut [i16], avg: &mut i64) {
        let taps = 8; let n = inp.len(); if n == 0 { return; }
        let (out, h, a) = (&mut out[..n], &mut h[..taps + n], &mut a[..taps + n]); let w = &mut w[..taps];
        let (hp, ap) = (h.as_mut_ptr(), a.as_mut_ptr());
        let mut wv = _mm_loadu_si128(w.as_ptr() as *const __m128i);
        let mut acc = hsum128(_mm_madd_epi16(wv, _mm_loadu_si128(hp as *const __m128i)));
        for i in 0..n {
            let e = *inp.get_unchecked(i); let s = sgn(e);
            if s != 0 { wv = _mm_add_epi16(wv, _mm_sign_epi16(_mm_loadu_si128(ap.add(i) as *const __m128i), _mm_set1_epi16(s))); }
            let more = i + 1 < n;
            let (vpart, wl) = if more { (hsum128(_mm_madd_epi16(wv, _mm_loadu_si128(hp.add(i + 1) as *const __m128i))), _mm_extract_epi16::<7>(wv) as i16) } else { (0, 0) };
            let x = e.wrapping_add((acc >> sh) as i64);
            *out.get_unchecked_mut(i) = x;
            let hx = sat(x); *hp.add(i + taps) = hx; *ap.add(i + taps) = if mu >= 0 { sgn(x) * mu } else { mac_delta(x, avg, mu.wrapping_neg()) };
            if more { acc = vpart.wrapping_add(wl as i32 * hx as i32); }
            if mu < 0 { let j = i + taps; *ap.add(j - 1) >>= 1; *ap.add(j - 2) >>= 1; if j >= 8 { *ap.add(j - 8) >>= 1; } }
        }
        _mm_storeu_si128(w.as_mut_ptr() as *mut __m128i, wv);
    }
    /// v2.4 P3: AVX-512BW register-resident decode kernel for 256-tap (NB=7) and 512-tap (NB=15) stages: all weights stay in ZMM/YMM registers.
    #[target_feature(enable = "avx512f", enable = "avx512bw", enable = "avx512vl")]
    pub unsafe fn undo3_avx512_reg<const NB: usize>(inp: &[i64], out: &mut [i64], sh: u32, mu: i16, w: &mut [i16], h: &mut [i16], a: &mut [i16], avg: &mut i64) {
        let taps = (NB + 1) * 32; let n = inp.len(); if n == 0 { return; }
        let (out, h, a) = (&mut out[..n], &mut h[..taps + n], &mut a[..taps + n]); let w = &mut w[..taps];
        let (hp, ap, wp) = (h.as_mut_ptr(), a.as_mut_ptr(), w.as_mut_ptr());
        let l = NB * 32;
        let mut wvz = [_mm512_setzero_si512(); NB];
        for j in 0..NB { wvz[j] = _mm512_loadu_si512(wp.add(32 * j) as *const _); }
        let mut wv_lo = _mm256_loadu_si256(wp.add(l) as *const __m256i);
        let mut wv_hi = _mm256_loadu_si256(wp.add(l + 16) as *const __m256i);
        let mut av_lo = _mm256_loadu_si256(ap.add(l) as *const __m256i);
        let mut av_hi = _mm256_loadu_si256(ap.add(l + 16) as *const __m256i);
        let mut hv_lo = _mm256_loadu_si256(hp.add(1 + l) as *const __m256i);
        let mut hv_hi = _mm256_loadu_si256(hp.add(1 + l + 16) as *const __m256i);
        let mut acc = {
            let mut sz = _mm512_setzero_si512();
            for j in 0..NB { sz = _mm512_add_epi32(sz, _mm512_madd_epi16(wvz[j], _mm512_loadu_si512(hp.add(32 * j) as *const _))); }
            let sl = _mm256_add_epi32(_mm256_madd_epi16(wv_lo, _mm256_loadu_si256(hp.add(l) as *const __m256i)),
                                      _mm256_madd_epi16(wv_hi, _mm256_loadu_si256(hp.add(l + 16) as *const __m256i)));
            hsum256(_mm256_add_epi32(_mm256_add_epi32(_mm512_castsi512_si256(sz), _mm512_extracti64x4_epi64::<1>(sz)), sl))
        };
        let mut wl = *wp.add(taps - 1); let mut pa = *ap.add(taps - 1);
        for i in 0..n {
            let e = *inp.get_unchecked(i); let s = sgn(e);
            let (mut d0, mut d1) = (_mm512_setzero_si512(), _mm512_setzero_si512());
            if s > 0 {
                for j in 0..NB {
                    wvz[j] = _mm512_add_epi16(wvz[j], _mm512_loadu_si512(ap.add(i + 32 * j) as *const _));
                    let m = _mm512_madd_epi16(wvz[j], _mm512_loadu_si512(hp.add(i + 1 + 32 * j) as *const _));
                    if j & 1 == 0 { d0 = _mm512_add_epi32(d0, m); } else { d1 = _mm512_add_epi32(d1, m); }
                }
                wv_lo = _mm256_add_epi16(wv_lo, av_lo); wv_hi = _mm256_add_epi16(wv_hi, av_hi); wl = wl.wrapping_add(pa);
            } else if s < 0 {
                for j in 0..NB {
                    wvz[j] = _mm512_sub_epi16(wvz[j], _mm512_loadu_si512(ap.add(i + 32 * j) as *const _));
                    let m = _mm512_madd_epi16(wvz[j], _mm512_loadu_si512(hp.add(i + 1 + 32 * j) as *const _));
                    if j & 1 == 0 { d0 = _mm512_add_epi32(d0, m); } else { d1 = _mm512_add_epi32(d1, m); }
                }
                wv_lo = _mm256_sub_epi16(wv_lo, av_lo); wv_hi = _mm256_sub_epi16(wv_hi, av_hi); wl = wl.wrapping_sub(pa);
            } else {
                for j in 0..NB {
                    let m = _mm512_madd_epi16(wvz[j], _mm512_loadu_si512(hp.add(i + 1 + 32 * j) as *const _));
                    if j & 1 == 0 { d0 = _mm512_add_epi32(d0, m); } else { d1 = _mm512_add_epi32(d1, m); }
                }
            }
            let dz = _mm512_add_epi32(d0, d1);
            let dl = _mm256_add_epi32(_mm256_madd_epi16(wv_lo, hv_lo), _mm256_madd_epi16(wv_hi, hv_hi));
            let vpart = hsum256(_mm256_add_epi32(_mm256_add_epi32(_mm512_castsi512_si256(dz), _mm512_extracti64x4_epi64::<1>(dz)), dl));
            let x = e.wrapping_add((acc >> sh) as i64);
            *out.get_unchecked_mut(i) = x;
            let hx = sat(x); let anew = if mu >= 0 { sgn(x) * mu } else { mac_delta(x, avg, mu.wrapping_neg()) };
            *hp.add(i + taps) = hx; *ap.add(i + taps) = anew;
            acc = vpart.wrapping_add(wl as i32 * hx as i32);
            if mu < 0 { let j = i + taps; pa >>= 1; *ap.add(j - 1) >>= 1; *ap.add(j - 2) >>= 1; *ap.add(j - 8) >>= 1; av_hi = halve_8_14(av_hi); }
            av_lo = slide(av_lo, av_hi); av_hi = slide_top(av_hi, pa);
            hv_lo = slide(hv_lo, hv_hi); hv_hi = slide_top(hv_hi, hx);
            pa = anew;
        }
        for j in 0..NB { _mm512_storeu_si512(wp.add(32 * j) as *mut _, wvz[j]); }
        _mm256_storeu_si256(wp.add(l) as *mut __m256i, wv_lo);
        _mm256_storeu_si256(wp.add(l + 16) as *mut __m256i, wv_hi);
        *wp.add(taps - 1) = wl;
    }
    /// v2.4: AVX-512BW + VNNI branchless register-resident decode kernel for 256-tap (NB=7) and 512-tap (NB=15).
    #[target_feature(enable = "avx512f", enable = "avx512bw", enable = "avx512vl", enable = "avx512vnni")]
    pub unsafe fn undo3_avx512_reg_vnni<const NB: usize, const MAC: bool>(inp: &[i64], out: &mut [i64], sh: u32, mu: i16, w: &mut [i16], h: &mut [i16], a: &mut [i16], avg: &mut i64) {
        let taps = (NB + 1) * 32; let n = inp.len(); if n == 0 { return; }
        let (out, h, a) = (&mut out[..n], &mut h[..taps + n], &mut a[..taps + n]); let w = &mut w[..taps];
        let (hp, ap, wp) = (h.as_mut_ptr(), a.as_mut_ptr(), w.as_mut_ptr());
        let l = NB * 32;
        let mut wvz = [_mm512_setzero_si512(); NB];
        for j in 0..NB { wvz[j] = _mm512_loadu_si512(wp.add(32 * j) as *const _); }
        let mut wv_lo = _mm256_loadu_si256(wp.add(l) as *const __m256i);
        let mut wv_hi = _mm256_loadu_si256(wp.add(l + 16) as *const __m256i);
        let mut av_lo = _mm256_loadu_si256(ap.add(l) as *const __m256i);
        let mut av_hi = _mm256_loadu_si256(ap.add(l + 16) as *const __m256i);
        let mut hv_lo = _mm256_loadu_si256(hp.add(1 + l) as *const __m256i);
        let mut hv_hi = _mm256_loadu_si256(hp.add(1 + l + 16) as *const __m256i);
        let mut acc = {
            let mut sz = _mm512_setzero_si512();
            for j in 0..NB { sz = _mm512_dpwssd_epi32(sz, wvz[j], _mm512_loadu_si512(hp.add(32 * j) as *const _)); }
            let sl = _mm256_add_epi32(_mm256_madd_epi16(wv_lo, _mm256_loadu_si256(hp.add(l) as *const __m256i)),
                                      _mm256_madd_epi16(wv_hi, _mm256_loadu_si256(hp.add(l + 16) as *const __m256i)));
            hsum256(_mm256_add_epi32(_mm256_add_epi32(_mm512_castsi512_si256(sz), _mm512_extracti64x4_epi64::<1>(sz)), sl))
        };
        let mut wl = *wp.add(taps - 1); let mut pa = *ap.add(taps - 1);
        for i in 0..n {
            let e = *inp.get_unchecked(i); let s = sgn(e);
            let (mut d0, mut d1, mut d2, mut d3) = (_mm512_setzero_si512(), _mm512_setzero_si512(), _mm512_setzero_si512(), _mm512_setzero_si512());
            if s > 0 {
                for j in 0..NB {
                    wvz[j] = _mm512_add_epi16(wvz[j], _mm512_loadu_si512(ap.add(i + 32 * j) as *const _));
                    let hv = _mm512_loadu_si512(hp.add(i + 1 + 32 * j) as *const _);
                    match j & 3 { 0 => d0 = _mm512_dpwssd_epi32(d0, wvz[j], hv), 1 => d1 = _mm512_dpwssd_epi32(d1, wvz[j], hv), 2 => d2 = _mm512_dpwssd_epi32(d2, wvz[j], hv), _ => d3 = _mm512_dpwssd_epi32(d3, wvz[j], hv) }
                }
                wv_lo = _mm256_add_epi16(wv_lo, av_lo); wv_hi = _mm256_add_epi16(wv_hi, av_hi); wl = wl.wrapping_add(pa);
            } else if s < 0 {
                for j in 0..NB {
                    wvz[j] = _mm512_sub_epi16(wvz[j], _mm512_loadu_si512(ap.add(i + 32 * j) as *const _));
                    let hv = _mm512_loadu_si512(hp.add(i + 1 + 32 * j) as *const _);
                    match j & 3 { 0 => d0 = _mm512_dpwssd_epi32(d0, wvz[j], hv), 1 => d1 = _mm512_dpwssd_epi32(d1, wvz[j], hv), 2 => d2 = _mm512_dpwssd_epi32(d2, wvz[j], hv), _ => d3 = _mm512_dpwssd_epi32(d3, wvz[j], hv) }
                }
                wv_lo = _mm256_sub_epi16(wv_lo, av_lo); wv_hi = _mm256_sub_epi16(wv_hi, av_hi); wl = wl.wrapping_sub(pa);
            } else {
                for j in 0..NB {
                    let hv = _mm512_loadu_si512(hp.add(i + 1 + 32 * j) as *const _);
                    match j & 3 { 0 => d0 = _mm512_dpwssd_epi32(d0, wvz[j], hv), 1 => d1 = _mm512_dpwssd_epi32(d1, wvz[j], hv), 2 => d2 = _mm512_dpwssd_epi32(d2, wvz[j], hv), _ => d3 = _mm512_dpwssd_epi32(d3, wvz[j], hv) }
                }
            }
            let dz = _mm512_add_epi32(_mm512_add_epi32(d0, d1), _mm512_add_epi32(d2, d3));
            let dl = _mm256_add_epi32(_mm256_madd_epi16(wv_lo, hv_lo), _mm256_madd_epi16(wv_hi, hv_hi));
            let vpart = hsum256(_mm256_add_epi32(_mm256_add_epi32(_mm512_castsi512_si256(dz), _mm512_extracti64x4_epi64::<1>(dz)), dl));
            let x = e.wrapping_add((acc >> sh) as i64);
            *out.get_unchecked_mut(i) = x;
            let hx = sat(x); let anew = if !MAC { sgn(x) * mu } else { mac_delta(x, avg, mu.wrapping_neg()) };
            *hp.add(i + taps) = hx; *ap.add(i + taps) = anew;
            acc = vpart.wrapping_add(wl as i32 * hx as i32);
            if MAC { let j = i + taps; pa >>= 1; *ap.add(j - 1) >>= 1; *ap.add(j - 2) >>= 1; *ap.add(j - 8) >>= 1; av_hi = halve_8_14(av_hi); }
            av_lo = slide(av_lo, av_hi); av_hi = slide_top(av_hi, pa);
            hv_lo = slide(hv_lo, hv_hi); hv_hi = slide_top(hv_hi, hx);
            pa = anew;
        }
        for j in 0..NB { _mm512_storeu_si512(wp.add(32 * j) as *mut _, wvz[j]); }
        _mm256_storeu_si256(wp.add(l) as *mut __m256i, wv_lo);
        _mm256_storeu_si256(wp.add(l + 16) as *mut __m256i, wv_hi);
        *wp.add(taps - 1) = wl;
    }
    /// v2.4: AVX-512BW + VNNI long-stage decode (1024/2048 taps, memory chunks + register last 32 taps, 4-way accumulators).
    #[target_feature(enable = "avx512f", enable = "avx512bw", enable = "avx512vl", enable = "avx512vnni")]
    pub unsafe fn undo3_avx512_vnni<const MAC: bool>(inp: &[i64], out: &mut [i64], taps: usize, sh: u32, mu: i16, w: &mut [i16], h: &mut [i16], a: &mut [i16], avg: &mut i64) {
        let n = inp.len(); if n == 0 { return; }
        let (out, h, a) = (&mut out[..n], &mut h[..taps + n], &mut a[..taps + n]); let w = &mut w[..taps];
        let (hp, ap, wp) = (h.as_mut_ptr(), a.as_mut_ptr(), w.as_mut_ptr());
        let nb = taps / 32 - 1; let l = nb * 32;
        let mut wv_lo = _mm256_loadu_si256(wp.add(l) as *const __m256i);
        let mut wv_hi = _mm256_loadu_si256(wp.add(l + 16) as *const __m256i);
        let mut av_lo = _mm256_loadu_si256(ap.add(l) as *const __m256i);
        let mut av_hi = _mm256_loadu_si256(ap.add(l + 16) as *const __m256i);
        let mut hv_lo = _mm256_loadu_si256(hp.add(1 + l) as *const __m256i);
        let mut hv_hi = _mm256_loadu_si256(hp.add(1 + l + 16) as *const __m256i);
        let mut acc = {
            let mut sz = _mm512_setzero_si512();
            for j in 0..nb { sz = _mm512_dpwssd_epi32(sz, _mm512_loadu_si512(wp.add(32 * j) as *const _), _mm512_loadu_si512(hp.add(32 * j) as *const _)); }
            let sl = _mm256_add_epi32(_mm256_madd_epi16(wv_lo, _mm256_loadu_si256(hp.add(l) as *const __m256i)),
                                      _mm256_madd_epi16(wv_hi, _mm256_loadu_si256(hp.add(l + 16) as *const __m256i)));
            hsum256(_mm256_add_epi32(_mm256_add_epi32(_mm512_castsi512_si256(sz), _mm512_extracti64x4_epi64::<1>(sz)), sl))
        };
        let mut wl = *wp.add(taps - 1); let mut pa = *ap.add(taps - 1);
        for i in 0..n {
            let e = *inp.get_unchecked(i); let s = sgn(e);
            let (mut d0, mut d1, mut d2, mut d3) = (_mm512_setzero_si512(), _mm512_setzero_si512(), _mm512_setzero_si512(), _mm512_setzero_si512());
            if s > 0 {
                let mut j = 0;
                while j + 4 <= nb {
                    let (p0, p1, p2, p3) = (wp.add(32 * j) as *mut _, wp.add(32 * (j + 1)) as *mut _, wp.add(32 * (j + 2)) as *mut _, wp.add(32 * (j + 3)) as *mut _);
                    let nw0 = _mm512_add_epi16(_mm512_loadu_si512(p0), _mm512_loadu_si512(ap.add(i + 32 * j) as *const _));
                    let nw1 = _mm512_add_epi16(_mm512_loadu_si512(p1), _mm512_loadu_si512(ap.add(i + 32 * (j + 1)) as *const _));
                    let nw2 = _mm512_add_epi16(_mm512_loadu_si512(p2), _mm512_loadu_si512(ap.add(i + 32 * (j + 2)) as *const _));
                    let nw3 = _mm512_add_epi16(_mm512_loadu_si512(p3), _mm512_loadu_si512(ap.add(i + 32 * (j + 3)) as *const _));
                    _mm512_storeu_si512(p0, nw0); _mm512_storeu_si512(p1, nw1); _mm512_storeu_si512(p2, nw2); _mm512_storeu_si512(p3, nw3);
                    d0 = _mm512_dpwssd_epi32(d0, nw0, _mm512_loadu_si512(hp.add(i + 1 + 32 * j) as *const _));
                    d1 = _mm512_dpwssd_epi32(d1, nw1, _mm512_loadu_si512(hp.add(i + 1 + 32 * (j + 1)) as *const _));
                    d2 = _mm512_dpwssd_epi32(d2, nw2, _mm512_loadu_si512(hp.add(i + 1 + 32 * (j + 2)) as *const _));
                    d3 = _mm512_dpwssd_epi32(d3, nw3, _mm512_loadu_si512(hp.add(i + 1 + 32 * (j + 3)) as *const _));
                    j += 4;
                }
                while j < nb {
                    let p = wp.add(32 * j) as *mut _;
                    let nw = _mm512_add_epi16(_mm512_loadu_si512(p), _mm512_loadu_si512(ap.add(i + 32 * j) as *const _));
                    _mm512_storeu_si512(p, nw);
                    d0 = _mm512_dpwssd_epi32(d0, nw, _mm512_loadu_si512(hp.add(i + 1 + 32 * j) as *const _));
                    j += 1;
                }
                wv_lo = _mm256_add_epi16(wv_lo, av_lo); wv_hi = _mm256_add_epi16(wv_hi, av_hi); wl = wl.wrapping_add(pa);
            } else if s < 0 {
                let mut j = 0;
                while j + 4 <= nb {
                    let (p0, p1, p2, p3) = (wp.add(32 * j) as *mut _, wp.add(32 * (j + 1)) as *mut _, wp.add(32 * (j + 2)) as *mut _, wp.add(32 * (j + 3)) as *mut _);
                    let nw0 = _mm512_sub_epi16(_mm512_loadu_si512(p0), _mm512_loadu_si512(ap.add(i + 32 * j) as *const _));
                    let nw1 = _mm512_sub_epi16(_mm512_loadu_si512(p1), _mm512_loadu_si512(ap.add(i + 32 * (j + 1)) as *const _));
                    let nw2 = _mm512_sub_epi16(_mm512_loadu_si512(p2), _mm512_loadu_si512(ap.add(i + 32 * (j + 2)) as *const _));
                    let nw3 = _mm512_sub_epi16(_mm512_loadu_si512(p3), _mm512_loadu_si512(ap.add(i + 32 * (j + 3)) as *const _));
                    _mm512_storeu_si512(p0, nw0); _mm512_storeu_si512(p1, nw1); _mm512_storeu_si512(p2, nw2); _mm512_storeu_si512(p3, nw3);
                    d0 = _mm512_dpwssd_epi32(d0, nw0, _mm512_loadu_si512(hp.add(i + 1 + 32 * j) as *const _));
                    d1 = _mm512_dpwssd_epi32(d1, nw1, _mm512_loadu_si512(hp.add(i + 1 + 32 * (j + 1)) as *const _));
                    d2 = _mm512_dpwssd_epi32(d2, nw2, _mm512_loadu_si512(hp.add(i + 1 + 32 * (j + 2)) as *const _));
                    d3 = _mm512_dpwssd_epi32(d3, nw3, _mm512_loadu_si512(hp.add(i + 1 + 32 * (j + 3)) as *const _));
                    j += 4;
                }
                while j < nb {
                    let p = wp.add(32 * j) as *mut _;
                    let nw = _mm512_sub_epi16(_mm512_loadu_si512(p), _mm512_loadu_si512(ap.add(i + 32 * j) as *const _));
                    _mm512_storeu_si512(p, nw);
                    d0 = _mm512_dpwssd_epi32(d0, nw, _mm512_loadu_si512(hp.add(i + 1 + 32 * j) as *const _));
                    j += 1;
                }
                wv_lo = _mm256_sub_epi16(wv_lo, av_lo); wv_hi = _mm256_sub_epi16(wv_hi, av_hi); wl = wl.wrapping_sub(pa);
            } else {
                let mut j = 0;
                while j + 4 <= nb {
                    d0 = _mm512_dpwssd_epi32(d0, _mm512_loadu_si512(wp.add(32 * j) as *const _), _mm512_loadu_si512(hp.add(i + 1 + 32 * j) as *const _));
                    d1 = _mm512_dpwssd_epi32(d1, _mm512_loadu_si512(wp.add(32 * (j + 1)) as *const _), _mm512_loadu_si512(hp.add(i + 1 + 32 * (j + 1)) as *const _));
                    d2 = _mm512_dpwssd_epi32(d2, _mm512_loadu_si512(wp.add(32 * (j + 2)) as *const _), _mm512_loadu_si512(hp.add(i + 1 + 32 * (j + 2)) as *const _));
                    d3 = _mm512_dpwssd_epi32(d3, _mm512_loadu_si512(wp.add(32 * (j + 3)) as *const _), _mm512_loadu_si512(hp.add(i + 1 + 32 * (j + 3)) as *const _));
                    j += 4;
                }
                while j < nb {
                    d0 = _mm512_dpwssd_epi32(d0, _mm512_loadu_si512(wp.add(32 * j) as *const _), _mm512_loadu_si512(hp.add(i + 1 + 32 * j) as *const _));
                    j += 1;
                }
            }
            let dz = _mm512_add_epi32(_mm512_add_epi32(d0, d1), _mm512_add_epi32(d2, d3));
            let dl = _mm256_add_epi32(_mm256_madd_epi16(wv_lo, hv_lo), _mm256_madd_epi16(wv_hi, hv_hi));
            let vpart = hsum256(_mm256_add_epi32(_mm256_add_epi32(_mm512_castsi512_si256(dz), _mm512_extracti64x4_epi64::<1>(dz)), dl));
            let x = e.wrapping_add((acc >> sh) as i64);
            *out.get_unchecked_mut(i) = x;
            let hx = sat(x); let anew = if !MAC { sgn(x) * mu } else { mac_delta(x, avg, mu.wrapping_neg()) };
            *hp.add(i + taps) = hx; *ap.add(i + taps) = anew;
            acc = vpart.wrapping_add(wl as i32 * hx as i32);
            if MAC { let j = i + taps; pa >>= 1; *ap.add(j - 1) >>= 1; *ap.add(j - 2) >>= 1; *ap.add(j - 8) >>= 1; av_hi = halve_8_14(av_hi); }
            av_lo = slide(av_lo, av_hi); av_hi = slide_top(av_hi, pa);
            hv_lo = slide(hv_lo, hv_hi); hv_hi = slide_top(hv_hi, hx);
            pa = anew;
        }
        _mm256_storeu_si256(wp.add(l) as *mut __m256i, wv_lo);
        _mm256_storeu_si256(wp.add(l + 16) as *mut __m256i, wv_hi);
        *wp.add(taps - 1) = wl;
    }
    /// v2.4 P3: AVX-512BW long-stage decode (1024/2048 taps, memory chunks + register last 32 taps).
    #[target_feature(enable = "avx512f", enable = "avx512bw", enable = "avx512vl")]
    pub unsafe fn undo3_avx512(inp: &[i64], out: &mut [i64], taps: usize, sh: u32, mu: i16, w: &mut [i16], h: &mut [i16], a: &mut [i16], avg: &mut i64) {
        let n = inp.len(); if n == 0 { return; }
        let (out, h, a) = (&mut out[..n], &mut h[..taps + n], &mut a[..taps + n]); let w = &mut w[..taps];
        let (hp, ap, wp) = (h.as_mut_ptr(), a.as_mut_ptr(), w.as_mut_ptr());
        let nb = taps / 32 - 1; let l = nb * 32;
        let mut wv_lo = _mm256_loadu_si256(wp.add(l) as *const __m256i);
        let mut wv_hi = _mm256_loadu_si256(wp.add(l + 16) as *const __m256i);
        let mut av_lo = _mm256_loadu_si256(ap.add(l) as *const __m256i);
        let mut av_hi = _mm256_loadu_si256(ap.add(l + 16) as *const __m256i);
        let mut hv_lo = _mm256_loadu_si256(hp.add(1 + l) as *const __m256i);
        let mut hv_hi = _mm256_loadu_si256(hp.add(1 + l + 16) as *const __m256i);
        let mut acc = {
            let mut sz = _mm512_setzero_si512();
            for j in 0..nb { sz = _mm512_add_epi32(sz, _mm512_madd_epi16(_mm512_loadu_si512(wp.add(32 * j) as *const _), _mm512_loadu_si512(hp.add(32 * j) as *const _))); }
            let sl = _mm256_add_epi32(_mm256_madd_epi16(wv_lo, _mm256_loadu_si256(hp.add(l) as *const __m256i)),
                                      _mm256_madd_epi16(wv_hi, _mm256_loadu_si256(hp.add(l + 16) as *const __m256i)));
            hsum256(_mm256_add_epi32(_mm256_add_epi32(_mm512_castsi512_si256(sz), _mm512_extracti64x4_epi64::<1>(sz)), sl))
        };
        let mut wl = *wp.add(taps - 1); let mut pa = *ap.add(taps - 1);
        for i in 0..n {
            let e = *inp.get_unchecked(i); let s = sgn(e);
            let (mut d0, mut d1) = (_mm512_setzero_si512(), _mm512_setzero_si512());
            if s > 0 {
                let mut j = 0; while j < nb { let p = wp.add(32 * j) as *mut _;
                    let nw = _mm512_add_epi16(_mm512_loadu_si512(p), _mm512_loadu_si512(ap.add(i + 32 * j) as *const _));
                    _mm512_storeu_si512(p, nw);
                    let m = _mm512_madd_epi16(nw, _mm512_loadu_si512(hp.add(i + 1 + 32 * j) as *const _));
                    if j & 1 == 0 { d0 = _mm512_add_epi32(d0, m); } else { d1 = _mm512_add_epi32(d1, m); } j += 1; }
                wv_lo = _mm256_add_epi16(wv_lo, av_lo); wv_hi = _mm256_add_epi16(wv_hi, av_hi); wl = wl.wrapping_add(pa);
            } else if s < 0 {
                let mut j = 0; while j < nb { let p = wp.add(32 * j) as *mut _;
                    let nw = _mm512_sub_epi16(_mm512_loadu_si512(p), _mm512_loadu_si512(ap.add(i + 32 * j) as *const _));
                    _mm512_storeu_si512(p, nw);
                    let m = _mm512_madd_epi16(nw, _mm512_loadu_si512(hp.add(i + 1 + 32 * j) as *const _));
                    if j & 1 == 0 { d0 = _mm512_add_epi32(d0, m); } else { d1 = _mm512_add_epi32(d1, m); } j += 1; }
                wv_lo = _mm256_sub_epi16(wv_lo, av_lo); wv_hi = _mm256_sub_epi16(wv_hi, av_hi); wl = wl.wrapping_sub(pa);
            } else {
                let mut j = 0; while j < nb {
                    let m = _mm512_madd_epi16(_mm512_loadu_si512(wp.add(32 * j) as *const _), _mm512_loadu_si512(hp.add(i + 1 + 32 * j) as *const _));
                    if j & 1 == 0 { d0 = _mm512_add_epi32(d0, m); } else { d1 = _mm512_add_epi32(d1, m); } j += 1; }
            }
            let dz = _mm512_add_epi32(d0, d1);
            let dl = _mm256_add_epi32(_mm256_madd_epi16(wv_lo, hv_lo), _mm256_madd_epi16(wv_hi, hv_hi));
            let vpart = hsum256(_mm256_add_epi32(_mm256_add_epi32(_mm512_castsi512_si256(dz), _mm512_extracti64x4_epi64::<1>(dz)), dl));
            let x = e.wrapping_add((acc >> sh) as i64);
            *out.get_unchecked_mut(i) = x;
            let hx = sat(x); let anew = if mu >= 0 { sgn(x) * mu } else { mac_delta(x, avg, mu.wrapping_neg()) };
            *hp.add(i + taps) = hx; *ap.add(i + taps) = anew;
            acc = vpart.wrapping_add(wl as i32 * hx as i32);
            if mu < 0 { let j = i + taps; pa >>= 1; *ap.add(j - 1) >>= 1; *ap.add(j - 2) >>= 1; *ap.add(j - 8) >>= 1; av_hi = halve_8_14(av_hi); }
            av_lo = slide(av_lo, av_hi); av_hi = slide_top(av_hi, pa);
            hv_lo = slide(hv_lo, hv_hi); hv_hi = slide_top(hv_hi, hx);
            pa = anew;
        }
        _mm256_storeu_si256(wp.add(l) as *mut __m256i, wv_lo);
        _mm256_storeu_si256(wp.add(l + 16) as *mut __m256i, wv_hi);
        *wp.add(taps - 1) = wl;
    }
}
/// v2.4: 4-tap branchless register-only decode kernel with off-critical-path partial dot (all architectures, bit-identical).
#[inline(always)]
fn undo_reg4_core(inp: &[i64], out: &mut [i64], sh: u32, mu: i16, w: &mut [i16], h_in: &[i16], a_in: &[i16], h_out: &mut [i16], a_out: &mut [i16]) {
    let n = inp.len(); if n == 0 { return; }
    let (mut w0, mut w1, mut w2, mut w3) = (w[0], w[1], w[2], w[3]);
    let (mut h0, mut h1, mut h2, mut h3) = (h_in[0], h_in[1], h_in[2], h_in[3]);
    let (mut a0, mut a1, mut a2, mut a3) = (a_in[0], a_in[1], a_in[2], a_in[3]);
    let mut acc = (w0 as i32 * h0 as i32).wrapping_add(w1 as i32 * h1 as i32)
        .wrapping_add(w2 as i32 * h2 as i32).wrapping_add(w3 as i32 * h3 as i32);
    for i in 0..n {
        let e = inp[i]; let s = sgn(e);
        w0 = w0.wrapping_add(a0.wrapping_mul(s));
        w1 = w1.wrapping_add(a1.wrapping_mul(s));
        w2 = w2.wrapping_add(a2.wrapping_mul(s));
        w3 = w3.wrapping_add(a3.wrapping_mul(s));
        let vpart = (w0 as i32 * h1 as i32).wrapping_add(w1 as i32 * h2 as i32).wrapping_add(w2 as i32 * h3 as i32);
        let x = e.wrapping_add((acc >> sh) as i64); out[i] = x;
        let hx = sat(x); let anew = sgn(x) * mu;
        acc = vpart.wrapping_add(w3 as i32 * hx as i32);
        h0 = h1; h1 = h2; h2 = h3; h3 = hx; a0 = a1; a1 = a2; a2 = a3; a3 = anew;
    }
    w[0] = w0; w[1] = w1; w[2] = w2; w[3] = w3;
    h_out[0] = h0; h_out[1] = h1; h_out[2] = h2; h_out[3] = h3;
    a_out[0] = a0; a_out[1] = a1; a_out[2] = a2; a_out[3] = a3;
}
fn undo_reg4(inp: &[i64], out: &mut [i64], sh: u32, mu: i16, w: &mut [i16], h: &mut [i16], a: &mut [i16]) {
    let n = inp.len(); if n == 0 { return; }
    let hi = [h[0], h[1], h[2], h[3]]; let ai = [a[0], a[1], a[2], a[3]];
    undo_reg4_core(inp, out, sh, mu, w, &hi, &ai, &mut h[n..n + 4], &mut a[n..n + 4]);
}
/// Dispatch one stage run to the widest exact kernel available.
fn run(inp: &[i64], out: &mut [i64], taps: usize, sh: u32, mu: i16, undo: bool, w: &mut [i16], h: &mut [i16], a: &mut [i16], avg: &mut i64) {
    if taps == 4 && undo && mu >= 0 { undo_reg4(inp, out, sh, mu, w, h, a); return; }
    #[cfg(target_arch = "x86_64")] {
        static AVX2: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        static AVX512: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *AVX2.get_or_init(|| std::env::var("UPA_NO_AVX2").is_err() && is_x86_feature_detected!("avx2")) {
            static REG: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); static UNDO2: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            static AVX512VNNI: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            let use_512 = *AVX512.get_or_init(|| std::env::var("UPA_NO_AVX512").is_err() && is_x86_feature_detected!("avx512f") && is_x86_feature_detected!("avx512bw") && is_x86_feature_detected!("avx512vl"));
            let use_vnni = use_512 && *AVX512VNNI.get_or_init(|| std::env::var("UPA_NO_VNNI").is_err() && is_x86_feature_detected!("avx512vnni"));
            let use_u2 = *UNDO2.get_or_init(|| std::env::var_os("UPA_NO_UNDO2").is_none());
            if *REG.get_or_init(|| std::env::var("UPA_NO_REGLMS").is_err()) { match taps {
                256 if undo && use_vnni && use_u2 => { unsafe { if mu < 0 { small::undo3_avx512_reg_vnni::<7, true>(inp, out, sh, mu, w, h, a, avg) } else { small::undo3_avx512_reg_vnni::<7, false>(inp, out, sh, mu, w, h, a, avg) } }; return; }
                512 if undo && use_vnni && use_u2 => { unsafe { if mu < 0 { small::undo3_avx512_reg_vnni::<15, true>(inp, out, sh, mu, w, h, a, avg) } else { small::undo3_avx512_reg_vnni::<15, false>(inp, out, sh, mu, w, h, a, avg) } }; return; }
                256 if undo && use_512 && use_u2 => { unsafe { small::undo3_avx512_reg::<7>(inp, out, sh, mu, w, h, a, avg) }; return; }
                512 if undo && use_512 && use_u2 => { unsafe { small::undo3_avx512_reg::<15>(inp, out, sh, mu, w, h, a, avg) }; return; }
                k if k >= 64 && k % 32 == 0 && undo && use_vnni && use_u2 => { unsafe { if mu < 0 { small::undo3_avx512_vnni::<true>(inp, out, taps, sh, mu, w, h, a, avg) } else { small::undo3_avx512_vnni::<false>(inp, out, taps, sh, mu, w, h, a, avg) } }; return; }
                k if k >= 64 && k % 32 == 0 && undo && use_512 && use_u2 => { unsafe { small::undo3_avx512(inp, out, taps, sh, mu, w, h, a, avg) }; return; }
                k if k >= 48 && k % 16 == 0 && undo && use_u2 => { unsafe { small::undo3_avx2(inp, out, taps, sh, mu, w, h, a, avg) }; return; }
                8 if undo => { unsafe { small::undo_reg8(inp, out, sh, mu, w, h, a, avg) }; return; }
                16 if undo && use_u2 => { unsafe { if mu < 0 { small::undo2_avx2::<1, true>(inp, out, sh, mu, w, h, a, avg) } else { small::undo2_avx2::<1, false>(inp, out, sh, mu, w, h, a, avg) } }; return; }
                32 if undo && use_u2 => { unsafe { if mu < 0 { small::undo2_avx2::<2, true>(inp, out, sh, mu, w, h, a, avg) } else { small::undo2_avx2::<2, false>(inp, out, sh, mu, w, h, a, avg) } }; return; }
                16 if undo => { unsafe { small::undo_avx2_reg::<1>(inp, out, sh, mu, w, h, a, avg) }; return; }
                32 if undo => { unsafe { small::undo_avx2_reg::<2>(inp, out, sh, mu, w, h, a, avg) }; return; }
                8 => { unsafe { small::run_reg8(inp, out, sh, mu, undo, w, h, a, avg) }; return; }
                16 => { unsafe { small::run_avx2_reg::<1>(inp, out, sh, mu, undo, w, h, a, avg) }; return; }
                32 => { unsafe { small::run_avx2_reg::<2>(inp, out, sh, mu, undo, w, h, a, avg) }; return; }
                _ => {} } }
            unsafe { run_avx2(inp, out, taps, sh, mu, undo, w, h, a, avg) }; return; }
        unsafe { run_sse2(inp, out, taps, sh, mu, undo, w, h, a, avg) }; return;
    }
    #[cfg(target_arch = "aarch64")] {
        if std::env::var("UPA_NO_NEON").is_err() {
            static REGN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            if undo && *REGN.get_or_init(|| std::env::var_os("UPA_NO_REGLMS").is_none() && std::env::var_os("UPA_NO_UNDO2").is_none()) { match taps {
                16 => { unsafe { if mu < 0 { neon_dec::undo2_neon::<2, true>(inp, out, sh, mu, w, h, a, avg) } else { neon_dec::undo2_neon::<2, false>(inp, out, sh, mu, w, h, a, avg) } }; return; }
                32 => { unsafe { if mu < 0 { neon_dec::undo2_neon::<4, true>(inp, out, sh, mu, w, h, a, avg) } else { neon_dec::undo2_neon::<4, false>(inp, out, sh, mu, w, h, a, avg) } }; return; }
                k if k >= 48 && k % 16 == 0 => { unsafe { neon_dec::undo3_neon(inp, out, taps, sh, mu, w, h, a, avg) }; return; }
                _ => {} } }
            unsafe { run_neon(inp, out, taps, sh, mu, undo, w, h, a, avg) }; return;
        }
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))] { unsafe { run_wasm(inp, out, taps, sh, mu, undo, w, h, a, avg) }; return; }
    #[allow(unreachable_code)] unsafe { run_scalar(inp, out, taps, sh, mu, undo, w, h, a, avg) }
}
/// One stage over a whole frame (state reset per frame). inp/out may not alias.
pub fn stage(inp: &[i64], out: &mut [i64], taps: usize, sh: u32, mu: i16, undo: bool) {
    let n = inp.len(); let mut w = vec![0i16; taps]; let mut h = vec![0i16; taps + n]; let mut a = vec![0i16; taps + n];
    run(inp, out, taps, sh, mu, undo, &mut w, &mut h, &mut a, &mut 0)
}
/// v1.1 frame mode 8: carried LMS stage state (weights + the last `taps` saturated inputs) across frames of one segment.
#[derive(Clone, Debug)]
pub struct St { pub w: Vec<i16>, pub h: Vec<i16>, pub a: Vec<i16>, pub avg: i64, sh: Vec<i16>, sa: Vec<i16> }
impl St { pub fn new(taps: usize) -> St { St { w: vec![0; taps], h: vec![0; taps], a: vec![0; taps], avg: 0, sh: Vec::new(), sa: Vec::new() } } }
/// Same as `stage` but continues from (and updates) `st`; running frame by frame is bit-identical to one run over the concatenation.
pub fn stage_st(inp: &[i64], out: &mut [i64], taps: usize, sh: u32, mu: i16, undo: bool, st: &mut St) {
    if taps == 4 && undo && mu >= 0 {
        let hi = [st.h[0], st.h[1], st.h[2], st.h[3]]; let ai = [st.a[0], st.a[1], st.a[2], st.a[3]];
        undo_reg4_core(inp, out, sh, mu, &mut st.w, &hi, &ai, &mut st.h, &mut st.a);
        return;
    }
    let n = inp.len();
    st.sh.clear(); st.sh.extend_from_slice(&st.h); st.sh.resize(taps + n, 0);
    st.sa.clear(); st.sa.extend_from_slice(&st.a); st.sa.resize(taps + n, 0); // carried adapt values (== sgn(h)·mu for mu >= 0)
    run(inp, out, taps, sh, mu, undo, &mut st.w, &mut st.sh, &mut st.sa, &mut st.avg);
    st.h.copy_from_slice(&st.sh[n..n + taps]); st.a.copy_from_slice(&st.sa[n..n + taps]);
}
/// Scalar reference (used by tests to prove SIMD == scalar).
pub fn stage_scalar(inp: &[i64], out: &mut [i64], taps: usize, sh: u32, mu: i16, undo: bool) {
    let n = inp.len(); let mut w = vec![0i16; taps]; let mut h = vec![0i16; taps + n]; let mut a = vec![0i16; taps + n];
    unsafe { run_scalar(inp, out, taps, sh, mu, undo, &mut w, &mut h, &mut a, &mut 0) }
}
pub fn apply(e1: &[i64], preset: u8) -> Vec<i64> {
    let mut t = e1.to_vec(); let mut o = vec![0i64; e1.len()];
    for &(k, sh, mu) in PRESETS7[preset as usize - 1] { stage(&t, &mut o, k, sh, mu, false); std::mem::swap(&mut t, &mut o); } t
}
pub fn undo(e2: Vec<i64>, preset: u8) -> crate::Result<Vec<i64>> {
    if preset == 0 || preset as usize > PRESETS7.len() { return crate::err("bad lms7 preset"); }
    let mut t = e2; let mut o = vec![0i64; t.len()];
    for &(k, sh, mu) in PRESETS7[preset as usize - 1].iter().rev() { stage(&t, &mut o, k, sh, mu, true); std::mem::swap(&mut t, &mut o); } Ok(t)
}
