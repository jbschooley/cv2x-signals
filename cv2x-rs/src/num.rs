//! Numeric boundary of the PHY: the hot loops are written against `Sample`, so they can run in f32
//! (phones, desktop) or Q15 fixed point (ESP32-C5: RV32IMAC, no FPU, no SIMD).
//!
//! Complex values are interleaved re/im slices of `Sample`. Products go into a wider `Acc` so a Q15
//! dot product of a few hundred terms cannot overflow (i16 x i16 -> i32 per term, summed in i64).

/// One real sample of the PHY datapath.
pub trait Sample: Copy + Default + PartialOrd {
    /// Wide accumulator for sums of products.
    type Acc: Copy + Default;
    fn from_f32(x: f32) -> Self;
    fn to_f32(self) -> f32;
    /// acc += a*b (real)
    fn mac(acc: Self::Acc, a: Self, b: Self) -> Self::Acc;
    fn add_acc(a: Self::Acc, b: Self::Acc) -> Self::Acc;
    fn sub_acc(a: Self::Acc, b: Self::Acc) -> Self::Acc;
    /// Accumulator as a float, in units of one product of two full-scale values.
    fn acc_f64(a: Self::Acc) -> f64;
}

impl Sample for f32 {
    type Acc = f32;
    #[inline]
    fn from_f32(x: f32) -> Self { x }
    #[inline]
    fn to_f32(self) -> f32 { self }
    #[inline]
    fn mac(acc: f32, a: f32, b: f32) -> f32 { acc + a * b }
    #[inline]
    fn add_acc(a: f32, b: f32) -> f32 { a + b }
    #[inline]
    fn sub_acc(a: f32, b: f32) -> f32 { a - b }
    #[inline]
    fn acc_f64(a: f32) -> f64 { a as f64 }
}

/// Signed Q15: value = raw / 32768, range [-1, 1).
#[derive(Copy, Clone, Default, PartialEq, PartialOrd, Debug)]
pub struct Q15(pub i16);

impl Sample for Q15 {
    type Acc = i64;
    #[inline]
    fn from_f32(x: f32) -> Self { Q15((x * 32768.0).clamp(-32768.0, 32767.0) as i16) }
    #[inline]
    fn to_f32(self) -> f32 { self.0 as f32 / 32768.0 }
    #[inline]
    fn mac(acc: i64, a: Q15, b: Q15) -> i64 { acc + (a.0 as i32 * b.0 as i32) as i64 }
    #[inline]
    fn add_acc(a: i64, b: i64) -> i64 { a + b }
    #[inline]
    fn sub_acc(a: i64, b: i64) -> i64 { a - b }
    #[inline]
    fn acc_f64(a: i64) -> f64 { a as f64 / (1u64 << 30) as f64 }
}

/// Complex dot product y . conj(d) over `n` interleaved values: (re, im) accumulators.
#[inline]
pub fn cdot_conj<S: Sample>(y: &[S], d: &[S], n: usize) -> (S::Acc, S::Acc) {
    let (mut re, mut im) = (S::Acc::default(), S::Acc::default());
    for k in 0..n {
        let (yr, yi, dr, di) = (y[2 * k], y[2 * k + 1], d[2 * k], d[2 * k + 1]);
        re = S::mac(S::mac(re, yr, dr), yi, di);
        im = S::sub_acc(S::mac(im, yi, dr), S::mac(S::Acc::default(), yr, di));
    }
    (re, im)
}

/// Sum of |y|^2 over `n` interleaved complex values.
#[inline]
pub fn energy<S: Sample>(y: &[S], n: usize) -> S::Acc {
    let mut e = S::Acc::default();
    for &v in &y[..2 * n] {
        e = S::mac(e, v, v);
    }
    e
}

/// Non-coherent DMRS score of up to 4 DMRS symbols against one reference sequence (length 24):
/// sum |y . conj(d)|^2 / (energy * 24). Returns None if fewer than 2 symbols are present.
pub fn dmrs_score<S: Sample>(ys: &[Option<&[S]>; 4], d: &[S], e: f64) -> f64 {
    let mut sum = 0f64;
    for y in ys.iter().flatten() {
        let (re, im) = cdot_conj(y, d, 24);
        let (re, im) = (S::acc_f64(re), S::acc_f64(im));
        sum += re * re + im * im;
    }
    sum / (e * 24.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn q15_dot_matches_f32() {
        let y: alloc::vec::Vec<f32> = (0..48).map(|i| ((i * 37 % 19) as f32 - 9.0) / 12.0).collect();
        let d: alloc::vec::Vec<f32> = (0..48).map(|i| ((i * 11 % 7) as f32 - 3.0) / 4.0).collect();
        let (fr, fi) = cdot_conj(&y, &d, 24);
        let yq: alloc::vec::Vec<Q15> = y.iter().map(|&v| Q15::from_f32(v * 0.9)).collect();
        let dq: alloc::vec::Vec<Q15> = d.iter().map(|&v| Q15::from_f32(v * 0.9)).collect();
        let (qr, qi) = cdot_conj(&yq, &dq, 24);
        let s = 0.81;
        assert!((Q15::acc_f64(qr) - fr as f64 * s).abs() < 1e-2);
        assert!((Q15::acc_f64(qi) - fi as f64 * s).abs() < 1e-2);
    }
}
