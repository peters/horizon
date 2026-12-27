//! Fixed-point bilinear downscaling for both packed H.264 input layouts.

#[derive(Default)]
pub(crate) struct Scaler {
    output: Vec<u8>,
    row: Vec<u16>,
    taps: Vec<Tap>,
    // The table contains byte offsets, so changing RGB to RGBA also invalidates it.
    key: (usize, usize, usize),
}

struct Tap {
    offset: usize,
    weight: u16,
}

/// Source pixel and fraction at the centre of a destination pixel.
fn position(index: usize, source: usize, target: usize) -> (usize, u16) {
    let fixed = ((2 * index + 1) * source - target) * 128 / target;
    (fixed >> 8, u16::from(fixed.to_le_bytes()[0]))
}

impl Scaler {
    pub(crate) fn scale_pixels_into<'a, const BPP: usize>(
        &'a mut self,
        src: (u32, u32),
        pixels: &'a [u8],
        dst: (u32, u32),
    ) -> Option<&'a [u8]> {
        let (sw, sh) = (src.0 as usize, src.1 as usize);
        let (dw, dh) = (dst.0 as usize, dst.1 as usize);
        let stride = sw.checked_mul(BPP)?;
        if !matches!(BPP, 3 | 4)
            || dw == 0
            || dh == 0
            || dw > sw
            || dh > sh
            || pixels.len() != stride.checked_mul(sh)?
        {
            return None;
        }
        if src == dst {
            return Some(pixels);
        }
        self.output.resize(dw * dh * BPP, 0);
        if sw == 2 * dw && sh == 2 * dh {
            halve::<BPP>(pixels, stride, &mut self.output);
            return Some(&self.output);
        }
        // At most three input pixels per output pixel justify a full vertical pass.
        // For larger reductions read only the source pairs that contribute to the output.
        let dense = sw <= 3 * dw;
        if dense && sw != dw {
            self.row.resize(stride, 0);
        }
        if sw != dw && self.key != (sw, dw, BPP) {
            self.taps.clear();
            self.taps.extend((0..dw).map(|x| {
                // With strict width reduction the last centre precedes the last source pixel.
                let (left, weight) = position(x, sw, dw);
                Tap {
                    offset: left * BPP,
                    weight,
                }
            }));
            self.key = (sw, dw, BPP);
        }
        for (y, out) in self.output.chunks_exact_mut(dw * BPP).enumerate() {
            let (top, weight) = position(y, sh, dh);
            let bottom = (top + 1).min(sh - 1);
            let upper_row = &pixels[top * stride..][..stride];
            let lower_row = &pixels[bottom * stride..][..stride];
            if sw == dw {
                for ((&u, &v), channel) in upper_row.iter().zip(lower_row).zip(out) {
                    *channel = ((vertical(u, v, weight) + 128) >> 8) as u8;
                }
            } else if dense {
                // No rounding between axes. The largest intermediate value is 255 * 256.
                for ((&u, &v), value) in upper_row.iter().zip(lower_row).zip(&mut self.row) {
                    *value = vertical(u, v, weight);
                }
                for (pixel, tap) in out.as_chunks_mut::<BPP>().0.iter_mut().zip(&self.taps) {
                    let pair = &self.row[tap.offset..][..2 * BPP];
                    for c in 0..BPP {
                        pixel[c] = rounded(blend(pair[c].into(), pair[c + BPP].into(), tap.weight));
                    }
                }
            } else {
                for (pixel, tap) in out.as_chunks_mut::<BPP>().0.iter_mut().zip(&self.taps) {
                    let top_pair = &upper_row[tap.offset..][..2 * BPP];
                    let bottom_pair = &lower_row[tap.offset..][..2 * BPP];
                    let right = u32::from(tap.weight);
                    let left = 256 - right;
                    let down = u32::from(weight);
                    for c in 0..BPP {
                        let upper = u32::from(top_pair[c]) * left + u32::from(top_pair[c + BPP]) * right;
                        let lower = u32::from(bottom_pair[c]) * left + u32::from(bottom_pair[c + BPP]) * right;
                        pixel[c] = (upper * (256 - down) + lower * down + 32_768).to_le_bytes()[2];
                    }
                }
            }
        }
        Some(&self.output)
    }
}

fn vertical(a: u8, b: u8, weight: u16) -> u16 {
    u16::from(a) * (256 - weight) + u16::from(b) * weight
}

fn blend(a: i32, b: i32, weight: u16) -> i32 {
    a * 256 + (b - a) * i32::from(weight)
}

fn rounded(value: i32) -> u8 {
    // Two 8-bit fractional weights give a nonnegative result bounded by 255 * 65536.
    (value + 32_768).to_le_bytes()[2]
}

fn halve<const BPP: usize>(pixels: &[u8], stride: usize, output: &mut [u8]) {
    // Each weight is exactly one half. Round the sum once, as in the general filter.
    for (rows, out) in pixels.chunks_exact(2 * stride).zip(output.chunks_exact_mut(stride / 2)) {
        let (top, bottom) = rows.split_at(stride);
        let pairs = top.chunks_exact(2 * BPP).zip(bottom.chunks_exact(2 * BPP));
        for ((p, q), pixel) in pairs.zip(out.as_chunks_mut::<BPP>().0) {
            for c in 0..BPP {
                let sum = u16::from(p[c]) + u16::from(p[c + BPP]) + u16::from(q[c]) + u16::from(q[c + BPP]);
                #[allow(clippy::cast_possible_truncation)]
                {
                    pixel[c] = ((sum + 2) >> 2) as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hint::black_box;
    use std::time::{Duration, Instant};

    // Keep the original four-tap implementation independent, including its cached X offsets.
    struct ReferenceTap {
        left: usize,
        right: usize,
        w0: u32,
        w1: u32,
    }

    fn reference_tap(index: usize, source: usize, target: usize, stride: usize) -> ReferenceTap {
        let num = (2 * index + 1).saturating_mul(source).saturating_sub(target);
        let pos = num * 128 / target;
        let left = (pos >> 8).min(source - 1);
        let right = (left + 1).min(source - 1);
        let w1 = if left == right {
            0
        } else {
            u32::try_from(pos & 255).unwrap()
        };
        ReferenceTap {
            left: left * stride,
            right: right * stride,
            w0: 256 - w1,
            w1,
        }
    }

    fn reference<const BPP: usize>(
        src: (u32, u32),
        pixels: &[u8],
        dst: (u32, u32),
        taps: &[ReferenceTap],
        output: &mut [u8],
    ) {
        let stride = src.0 as usize * BPP;
        for (y, row) in output.chunks_exact_mut(dst.0 as usize * BPP).enumerate() {
            let vertical = reference_tap(y, src.1 as usize, dst.1 as usize, stride);
            let upper_row = &pixels[vertical.left..][..stride];
            let lower_row = &pixels[vertical.right..][..stride];
            for (pixel, horizontal) in row.as_chunks_mut::<BPP>().0.iter_mut().zip(taps) {
                let top_left = &upper_row[horizontal.left..horizontal.left + BPP];
                let top_right = &upper_row[horizontal.right..horizontal.right + BPP];
                let bottom_left = &lower_row[horizontal.left..horizontal.left + BPP];
                let bottom_right = &lower_row[horizontal.right..horizontal.right + BPP];
                for c in 0..BPP {
                    let top = u32::from(top_left[c]) * horizontal.w0 + u32::from(top_right[c]) * horizontal.w1;
                    let bottom = u32::from(bottom_left[c]) * horizontal.w0 + u32::from(bottom_right[c]) * horizontal.w1;
                    #[allow(clippy::cast_possible_truncation)]
                    {
                        pixel[c] = ((top * vertical.w0 + bottom * vertical.w1 + 32_768) >> 16) as u8;
                    }
                }
            }
        }
    }

    fn compare<const BPP: usize>(scaler: &mut Scaler, src: (u32, u32), dst: (u32, u32), measure: bool) {
        let mut seed = 0x1279_8591_u32;
        let input: Vec<_> = (0..src.0 as usize * src.1 as usize * BPP)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                seed.to_be_bytes()[0]
            })
            .collect();
        let taps: Vec<_> = (0..dst.0 as usize)
            .map(|x| reference_tap(x, src.0 as usize, dst.0 as usize, BPP))
            .collect();
        let mut expected = vec![0; dst.0 as usize * dst.1 as usize * BPP];
        reference::<BPP>(src, &input, dst, &taps, &mut expected);
        let result = scaler.scale_pixels_into::<BPP>(src, &input, dst).unwrap();
        assert!(
            result == expected,
            "mismatch for {BPP} bytes per pixel, {src:?} to {dst:?}"
        );
        if !measure {
            return;
        }

        let repetitions = 1_000_000_u32.div_ceil(dst.0 * dst.1);
        let mut samples = [[Duration::ZERO; 9]; 2];
        let [baseline, candidate] = &mut samples;
        for (round, (old, new)) in baseline.iter_mut().zip(candidate).enumerate() {
            let timings = [old, new];
            for index in [round % 2, 1 - round % 2] {
                let start = Instant::now();
                for _ in 0..repetitions {
                    if index == 0 {
                        reference::<BPP>(
                            black_box(src),
                            black_box(&input),
                            black_box(dst),
                            black_box(&taps),
                            &mut expected,
                        );
                        black_box(&expected);
                    } else {
                        black_box(
                            scaler
                                .scale_pixels_into::<BPP>(black_box(src), black_box(&input), black_box(dst))
                                .unwrap(),
                        );
                    }
                }
                *timings[index] = start.elapsed() / repetitions;
            }
        }
        for times in &mut samples {
            times.sort_unstable();
        }
        let [before, after] = samples.map(|times| times[4].as_secs_f64() * 1000.0);
        println!(
            "{BPP} B/px {src:?} to {dst:?} equal, median ms/frame {before:.4} -> {after:.4} ({:.2}x)",
            before / after
        );
    }

    #[test]
    fn scaling_matches_bilinear_reference_across_layouts() {
        let mut scaler = Scaler::default();
        for width in 1..=9 {
            for height in 1..=8 {
                for w in 1..=width {
                    for h in 1..=height {
                        compare::<3>(&mut scaler, (width, height), (w, h), false);
                        compare::<4>(&mut scaler, (width, height), (w, h), false);
                    }
                }
            }
        }
        compare::<4>(&mut scaler, (641, 481), (480, 360), false);
    }

    #[test]
    fn invalid_source_cannot_return_a_previous_frame() {
        let mut scaler = Scaler::default();
        let full = [255; 4 * 3 * 3];
        assert_eq!(scaler.scale_pixels_into::<3>((4, 3), &full, (2, 2)).unwrap(), [255; 12]);
        assert!(scaler.scale_pixels_into::<3>((4, 3), &full[..35], (2, 2)).is_none());
        assert!(scaler.scale_pixels_into::<3>((4, 3), &full, (0, 2)).is_none());
        assert!(scaler.scale_pixels_into::<3>((4, 3), &full, (5, 2)).is_none());
        assert!(
            scaler
                .scale_pixels_into::<3>((u32::MAX, u32::MAX), &full, (2, 2))
                .is_none()
        );
    }

    #[test]
    #[ignore = "manual release timing of the production scaler and the four-tap reference"]
    fn benchmark_h264_scaling() {
        for (source, target) in [
            ((320, 240), (160, 120)),
            ((1920, 1080), (1280, 720)),
            ((1920, 1080), (960, 540)),
            ((1919, 1079), (1918, 1078)),
            ((3840, 2160), (1920, 1080)),
            ((3840, 2160), (1280, 720)),
            ((3840, 2160), (320, 180)),
        ] {
            compare::<3>(&mut Scaler::default(), source, target, true);
            compare::<4>(&mut Scaler::default(), source, target, true);
        }
    }
}
