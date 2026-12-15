//! Captured BGRA pixels to the JPEG frame the brain gets. Pure: the capture
//! backend hands raw pixels here, so masking, scaling and encoding are tested
//! on any OS.

/// Longest edge of a frame sent to the brain, like `max_edge` in the brain's
/// config: enough to read text, small enough to stream.
pub const MAX_EDGE: u32 = 1280;
pub const JPEG_QUALITY: u8 = 70;

/// Top-down 32-bit BGRA pixels, `width * height * 4` bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct Bgra {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Bgra {
    pub fn black(width: u32, height: u32) -> Self {
        Bgra { width, height, data: vec![0; width as usize * height as usize * 4] }
    }

    /// Copy `src` into this image with its top-left at `(x, y)`, clipped.
    pub fn blit(&mut self, src: &Bgra, x: i64, y: i64) {
        for sy in 0..src.height as i64 {
            let dy = y + sy;
            if dy < 0 || dy >= self.height as i64 {
                continue;
            }
            let x0 = x.max(0);
            let x1 = (x + src.width as i64).min(self.width as i64);
            if x1 <= x0 {
                return;
            }
            let s = ((sy * src.width as i64 + (x0 - x)) * 4) as usize;
            let d = ((dy * self.width as i64 + x0) * 4) as usize;
            let n = ((x1 - x0) * 4) as usize;
            self.data[d..d + n].copy_from_slice(&src.data[s..s + n]);
        }
    }

    /// Black out every pixel outside `keep` (rects in this image's pixels).
    pub fn mask(&mut self, keep: &[[i64; 4]]) {
        let (w, h) = (self.width as i64, self.height as i64);
        for y in 0..h {
            for x in 0..w {
                let inside = keep.iter().any(|r| x >= r[0] && y >= r[1] && x < r[0] + r[2] && y < r[1] + r[3]);
                if !inside {
                    let i = ((y * w + x) * 4) as usize;
                    self.data[i..i + 4].fill(0);
                }
            }
        }
    }
}

/// Output size for an input size: longest edge at most `max_edge`, aspect kept.
pub fn fit(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    let long = width.max(height);
    if long <= max_edge || long == 0 {
        return (width.max(1), height.max(1));
    }
    let s = max_edge as f64 / long as f64;
    (((width as f64 * s).round() as u32).max(1), ((height as f64 * s).round() as u32).max(1))
}

/// Area-average downscale to RGB. Text stays legible, unlike nearest-neighbour.
pub fn to_rgb_scaled(img: &Bgra, out_w: u32, out_h: u32) -> Vec<u8> {
    let (iw, ih) = (img.width as usize, img.height as usize);
    let (ow, oh) = (out_w as usize, out_h as usize);
    let mut out = Vec::with_capacity(ow * oh * 3);
    for oy in 0..oh {
        let y0 = oy * ih / oh;
        let y1 = (((oy + 1) * ih).div_ceil(oh)).clamp(y0 + 1, ih);
        for ox in 0..ow {
            let x0 = ox * iw / ow;
            let x1 = (((ox + 1) * iw).div_ceil(ow)).clamp(x0 + 1, iw);
            let (mut r, mut g, mut b) = (0u64, 0u64, 0u64);
            for y in y0..y1 {
                let row = y * iw;
                for x in x0..x1 {
                    let i = (row + x) * 4;
                    b += img.data[i] as u64;
                    g += img.data[i + 1] as u64;
                    r += img.data[i + 2] as u64;
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u64;
            out.extend_from_slice(&[(r / n) as u8, (g / n) as u8, (b / n) as u8]);
        }
    }
    out
}

/// Scale to at most `max_edge` and encode as JPEG. Returns `(jpeg, w, h)`.
pub fn encode_jpeg(img: &Bgra, max_edge: u32) -> Result<(Vec<u8>, u32, u32), String> {
    if img.width == 0 || img.height == 0 || img.data.len() != img.width as usize * img.height as usize * 4 {
        return Err("capture returned an empty or malformed image".into());
    }
    let (w, h) = fit(img.width, img.height, max_edge);
    let rgb = to_rgb_scaled(img, w, h);
    let mut jpeg = Vec::new();
    let enc = jpeg_encoder::Encoder::new(&mut jpeg, JPEG_QUALITY);
    enc.encode(&rgb, w as u16, h as u16, jpeg_encoder::ColorType::Rgb).map_err(|e| format!("jpeg: {e}"))?;
    Ok((jpeg, w, h))
}

/// A rect in global pixels to pixels of an image that shows `region`
/// (global pixels) at `size`.
pub fn to_image_rect(rect: [f64; 4], region: [f64; 4], size: [u32; 2]) -> [i64; 4] {
    let sx = size[0] as f64 / region[2];
    let sy = size[1] as f64 / region[3];
    [
        ((rect[0] - region[0]) * sx).round() as i64,
        ((rect[1] - region[1]) * sy).round() as i64,
        (rect[2] * sx).round() as i64,
        (rect[3] * sy).round() as i64,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, bgra: [u8; 4]) -> Bgra {
        Bgra { width: w, height: h, data: bgra.repeat((w * h) as usize) }
    }

    #[test]
    fn fit_keeps_aspect_and_never_upscales() {
        assert_eq!(fit(2560, 1440, 1280), (1280, 720));
        assert_eq!(fit(1440, 2560, 1280), (720, 1280));
        assert_eq!(fit(800, 600, 1280), (800, 600));
        assert_eq!(fit(5000, 1, 1280), (1280, 1));
    }

    #[test]
    fn blit_clips_and_mask_blacks_out_everything_else() {
        let mut canvas = solid(10, 10, [255, 255, 255, 255]);
        canvas.blit(&solid(4, 4, [1, 2, 3, 255]), -2, 8);
        assert_eq!(&canvas.data[(9 * 10) * 4..(9 * 10) * 4 + 4], &[1, 2, 3, 255]);
        assert_eq!(&canvas.data[(9 * 10 + 2) * 4..(9 * 10 + 2) * 4 + 4], &[255, 255, 255, 255]);
        canvas.mask(&[[0, 0, 5, 5]]);
        assert_eq!(&canvas.data[0..4], &[255, 255, 255, 255]);
        assert!(canvas.data[(5 * 10 + 5) * 4..].iter().all(|b| *b == 0), "outside the kept rect is black");
    }

    #[test]
    fn downscale_averages_and_jpeg_round_trips_its_size() {
        let mut img = solid(4, 2, [0, 0, 0, 255]);
        // Left half white: averaging 2x2 blocks gives one white and one black pixel.
        for y in 0..2 {
            for x in 0..2 {
                let i = (y * 4 + x) * 4;
                img.data[i..i + 3].fill(255);
            }
        }
        assert_eq!(to_rgb_scaled(&img, 2, 1), vec![255, 255, 255, 0, 0, 0]);
        let (jpeg, w, h) = encode_jpeg(&solid(3000, 1000, [10, 20, 30, 255]), MAX_EDGE).unwrap();
        assert_eq!((w, h), (1280, 427));
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8], "JPEG start of image");
        assert!(encode_jpeg(&Bgra { width: 2, height: 2, data: vec![] }, MAX_EDGE).is_err());
    }

    #[test]
    fn global_rects_map_into_the_frame() {
        let r = to_image_rect([200.0, 150.0, 100.0, 50.0], [100.0, 50.0, 1000.0, 500.0], [500, 250]);
        assert_eq!(r, [50, 50, 50, 25]);
    }
}
