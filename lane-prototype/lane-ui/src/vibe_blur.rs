use tiny_skia::Pixmap;

/// Two separable box passes approximate the Canvas Gaussian on premultiplied
/// RGBA. Outside the stage the filter samples transparent black.
pub fn blur(image: &mut Pixmap, scratch: &mut Pixmap, radius: usize) {
    let width = image.width() as usize;
    let row_bytes = width * 4;
    let divisor = (radius * 2 + 1) as u32;
    let reciprocal = ((1 << 16) + divisor / 2) / divisor;
    for _ in 0..2 {
        for (src, dst) in image.data().chunks_exact(row_bytes)
            .zip(scratch.data_mut().chunks_exact_mut(row_bytes))
        {
            filter_row(src, dst, radius, reciprocal);
        }
        filter_columns(scratch.data(), image.data_mut(), row_bytes, radius, reciprocal);
    }
}

// Keep a stripe of running column sums in L1. Contiguous rows let LLVM
// vectorize across channels and pixels, including the fixed-point rounding.
fn filter_columns(
    source: &[u8],
    target: &mut [u8],
    row_bytes: usize,
    radius: usize,
    reciprocal: u32,
) {
    const STRIPE: usize = 2048;
    let height = source.len() / row_bytes;
    for start in (0..row_bytes).step_by(STRIPE) {
        let end = (start + STRIPE).min(row_bytes);
        let row = |y: usize| &source[y * row_bytes + start..y * row_bytes + end];
        let mut sums = [0u32; STRIPE];
        let sums = &mut sums[..end - start];
        for y in 0..radius.min(height) {
            for (sum, byte) in sums.iter_mut().zip(row(y)) {
                *sum += u32::from(*byte);
            }
        }
        for (y, dst) in target.chunks_exact_mut(row_bytes).enumerate() {
            if y + radius < height {
                for (sum, byte) in sums.iter_mut().zip(row(y + radius)) {
                    *sum += u32::from(*byte);
                }
            }
            for (byte, sum) in dst[start..end].iter_mut().zip(sums.iter()) {
                *byte = ((sum * reciprocal + (1 << 15)) >> 16).min(255) as u8;
            }
            if y >= radius {
                for (sum, byte) in sums.iter_mut().zip(row(y - radius)) {
                    *sum -= u32::from(*byte);
                }
            }
        }
    }
}

fn filter_row(
    source: &[u8],
    target: &mut [u8],
    radius: usize,
    reciprocal: u32,
) {
    let (source, _) = source.as_chunks::<4>();
    let (target, _) = target.as_chunks_mut::<4>();
    let mut sum = [0u32; 4];
    for value in source.iter().take(radius) {
        for channel in 0..4 {
            sum[channel] += u32::from(value[channel]);
        }
    }
    for (index, pixel) in target.iter_mut().enumerate() {
        if let Some(value) = source.get(index + radius) {
            for channel in 0..4 {
                sum[channel] += u32::from(value[channel]);
            }
        }
        *pixel = sum.map(|val| ((val * reciprocal + (1 << 15)) >> 16).min(255) as u8);
        if index >= radius {
            let value = source[index - radius];
            for channel in 0..4 {
                sum[channel] -= u32::from(value[channel]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_preserves_the_premultiplied_bound_and_symmetry() {
        let mut layer = Pixmap::new(9, 9).unwrap();
        let mut scratch = layer.clone();
        let offset = (4 + 4 * 9) * 4;
        layer.data_mut()[offset..offset + 4].copy_from_slice(&[200, 80, 40, 200]);
        blur(&mut layer, &mut scratch, 2);
        let sample = |x: usize, y: usize| {
            let offset = (x + y * 9) * 4;
            &layer.data()[offset..offset + 4]
        };
        assert!(sample(4, 4)[3] > sample(4, 2)[3]);
        assert_eq!(sample(4, 2), sample(2, 4));
        assert_eq!(sample(4, 2), sample(4, 6));
        assert!(layer.data().chunks_exact(4).all(|p| p[0] <= p[3]));
    }
}

/// CSS saturation matrix in sRGB; clamp RGB to alpha in premultiplied space.
pub fn saturate(image: &mut Pixmap, amount: f32) {
    for pixel in image.data_mut().chunks_exact_mut(4) {
        let alpha = pixel[3] as f32;
        let luma = 0.213 * pixel[0] as f32 + 0.715 * pixel[1] as f32 + 0.072 * pixel[2] as f32;
        for channel in &mut pixel[..3] {
            *channel = (luma + (*channel as f32 - luma) * amount).clamp(0.0, alpha).round() as u8;
        }
    }
}
