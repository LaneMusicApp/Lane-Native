use tiny_skia::Pixmap;

/// Two separable box passes approximate the Canvas Gaussian on premultiplied
/// RGBA. Outside the stage the filter samples transparent black.
pub fn blur(image: &mut Pixmap, scratch: &mut Pixmap, radius: usize) {
    let width = image.width() as usize;
    let height = image.height() as usize;
    for _ in 0..2 {
        for y in 0..height {
            filter_line(image.data(), scratch.data_mut(), y * width, 1, width, radius);
        }
        for x in 0..width {
            filter_line(scratch.data(), image.data_mut(), x, width, height, radius);
        }
    }
}

fn filter_line(
    source: &[u8],
    target: &mut [u8],
    start: usize,
    stride: usize,
    length: usize,
    radius: usize,
) {
    let divisor = (radius * 2 + 1) as u32;
    let reciprocal = ((1 << 16) + divisor / 2) / divisor;
    let mut sum = [0; 4];
    let pixel = |index| {
        let offset = (start + index * stride) * 4;
        std::array::from_fn::<_, 4, _>(|channel| u32::from(source[offset + channel]))
    };
    for index in 0..radius.min(length) {
        let value = pixel(index);
        for channel in 0..4 {
            sum[channel] += value[channel];
        }
    }
    for index in 0..length {
        if index + radius < length {
            let value = pixel(index + radius);
            for channel in 0..4 {
                sum[channel] += value[channel];
            }
        }
        let offset = (start + index * stride) * 4;
        for channel in 0..4 {
            target[offset + channel] = ((sum[channel] * reciprocal + (1 << 15)) >> 16)
                .min(255) as u8;
        }
        if index >= radius {
            let value = pixel(index - radius);
            for channel in 0..4 {
                sum[channel] -= value[channel];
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
