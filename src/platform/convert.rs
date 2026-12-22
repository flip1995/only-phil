//! Turns captured BGRA frames into scaled NV12 frames for the H.264 encoders.
//!
//! Pure Rust on the CPU. Fast enough for a few 1080p30 streams; moving this to
//! the GPU (a D3D11 video processor) is a possible later optimization.

/// A frame in NV12: a full-resolution Y plane followed by an interleaved,
/// half-resolution UV plane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nv12 {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

impl Nv12 {
    pub fn new(width: usize, height: usize) -> Self {
        assert!(
            width.is_multiple_of(2) && height.is_multiple_of(2),
            "NV12 needs even sizes"
        );
        Self {
            width,
            height,
            data: vec![0; width * height * 3 / 2],
        }
    }
}

/// The largest even size that fits into `max_w`×`max_h` with the aspect ratio
/// of `src_w`×`src_h`. Never upscales and never returns less than 2×2.
pub fn fit(src_w: usize, src_h: usize, max_w: usize, max_h: usize) -> (usize, usize) {
    let src_w = src_w.max(2);
    let src_h = src_h.max(2);
    let scale = (max_w as f64 / src_w as f64)
        .min(max_h as f64 / src_h as f64)
        .min(1.0);
    let even = |v: f64| ((v as usize) & !1).max(2);
    (even(src_w as f64 * scale), even(src_h as f64 * scale))
}

/// Converts a BGRA frame (`stride` bytes per row) into `dst`, scaling it to
/// `dst`'s size with bilinear filtering. Colors use BT.601 limited range, the
/// default decoders assume when the stream doesn't say otherwise.
pub fn bgra_to_nv12(src: &[u8], src_w: usize, src_h: usize, stride: usize, dst: &mut Nv12) {
    assert!(src_w > 0 && src_h > 0 && stride >= src_w * 4);
    assert!(src.len() >= stride * (src_h - 1) + src_w * 4);
    let (w, h) = (dst.width, dst.height);
    let xs = axis(src_w, w);
    let ys = axis(src_h, h);

    let rgb = |x: usize, y: usize| -> (i32, i32, i32) {
        let (x0, x1, fx) = xs[x];
        let (y0, y1, fy) = ys[y];
        let px = |sx: usize, sy: usize| {
            let i = sy * stride + sx * 4;
            (src[i + 2] as i32, src[i + 1] as i32, src[i] as i32)
        };
        let (a, b, c, d) = (px(x0, y0), px(x1, y0), px(x0, y1), px(x1, y1));
        let lerp = |p: i32, q: i32, f: i32| p + (((q - p) * f) >> 8);
        let mix = |p: i32, q: i32, r: i32, s: i32| lerp(lerp(p, q, fx), lerp(r, s, fx), fy);
        (
            mix(a.0, b.0, c.0, d.0),
            mix(a.1, b.1, c.1, d.1),
            mix(a.2, b.2, c.2, d.2),
        )
    };

    let (y_plane, uv_plane) = dst.data.split_at_mut(w * h);
    // Each pair of luma rows and its chroma row is independent: convert them
    // on all cores. A 1080p frame takes a few ms instead of tens.
    use rayon::prelude::*;
    y_plane
        .par_chunks_mut(2 * w)
        .zip(uv_plane.par_chunks_mut(w))
        .enumerate()
        .for_each(|(by, (y_rows, uv_row))| {
            convert_block_row(by, w, y_rows, uv_row, &rgb);
        });
}

/// Converts luma rows `2*by` and `2*by+1` and chroma row `by`.
fn convert_block_row(
    by: usize,
    w: usize,
    y_rows: &mut [u8],
    uv_row: &mut [u8],
    rgb: &(impl Fn(usize, usize) -> (i32, i32, i32) + Sync),
) {
    {
        for bx in 0..w / 2 {
            let (mut rs, mut gs, mut bs) = (0, 0, 0);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (x, y) = (bx * 2 + dx, by * 2 + dy);
                let (r, g, b) = rgb(x, y);
                y_rows[dy * w + x] = luma(r, g, b);
                rs += r;
                gs += g;
                bs += b;
            }
            let (r, g, b) = (rs / 4, gs / 4, bs / 4);
            let i = bx * 2;
            uv_row[i] = clamp(((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128);
            uv_row[i + 1] = clamp(((112 * r - 94 * g - 18 * b + 128) >> 8) + 128);
        }
    }
}

fn luma(r: i32, g: i32, b: i32) -> u8 {
    clamp(((66 * r + 129 * g + 25 * b + 128) >> 8) + 16)
}

fn clamp(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

/// For every destination coordinate: the two source coordinates to blend and
/// the weight of the second one (0..=256).
fn axis(src: usize, dst: usize) -> Vec<(usize, usize, i32)> {
    (0..dst)
        .map(|d| {
            // Sample at the center of the destination pixel.
            let pos = ((d as f64 + 0.5) * src as f64 / dst as f64 - 0.5).max(0.0);
            let p0 = (pos as usize).min(src - 1);
            let p1 = (p0 + 1).min(src - 1);
            let frac = ((pos - p0 as f64) * 256.0).round() as i32;
            (p0, p1, frac.clamp(0, 256))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: usize, h: usize, stride: usize, bgra: [u8; 4]) -> Vec<u8> {
        let mut buf = vec![0xAA; stride * h];
        for y in 0..h {
            for x in 0..w {
                buf[y * stride + x * 4..][..4].copy_from_slice(&bgra);
            }
        }
        buf
    }

    #[test]
    fn fit_keeps_aspect_and_even_sizes() {
        assert_eq!(fit(1920, 1080, 1920, 1080), (1920, 1080));
        assert_eq!(fit(3840, 2160, 1920, 1080), (1920, 1080));
        assert_eq!(fit(1920, 1080, 640, 1080), (640, 360));
        // Never upscale, always even.
        assert_eq!(fit(801, 601, 1920, 1080), (800, 600));
        // Very tall windows fit by height.
        assert_eq!(fit(500, 2000, 1920, 1080), (270, 1080));
        assert_eq!(fit(1, 1, 640, 360), (2, 2));
    }

    #[test]
    fn solid_colors_convert_to_bt601() {
        // White, black, and pure red (BGRA order).
        for (bgra, (y, u, v)) in [
            ([255, 255, 255, 255], (235, 128, 128)),
            ([0, 0, 0, 255], (16, 128, 128)),
            ([0, 0, 255, 255], (82, 90, 240)),
        ] {
            // A stride with padding, and a downscale.
            let src = solid(100, 60, 432, bgra);
            let mut dst = Nv12::new(50, 30);
            bgra_to_nv12(&src, 100, 60, 432, &mut dst);
            let (y_plane, uv) = dst.data.split_at(50 * 30);
            assert!(y_plane.iter().all(|&p| p == y), "Y for {bgra:?}");
            assert!(
                uv.chunks(2).all(|c| c[0] == u && c[1] == v),
                "UV for {bgra:?}"
            );
        }
    }

    #[test]
    fn scaling_keeps_left_and_right_halves() {
        // Left half black, right half white; downscale by 4.
        let (w, h, stride) = (64, 16, 256);
        let mut src = solid(w, h, stride, [0, 0, 0, 255]);
        for y in 0..h {
            for x in w / 2..w {
                src[y * stride + x * 4..][..4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let mut dst = Nv12::new(16, 4);
        bgra_to_nv12(&src, w, h, stride, &mut dst);
        let row = &dst.data[16..32];
        assert_eq!(row[0], 16);
        assert_eq!(row[15], 235);
        assert!(row.windows(2).all(|p| p[0] <= p[1]), "monotonic: {row:?}");
    }
}
