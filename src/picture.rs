//! A PNG at half its size, for a Retina screenshot.

/// `bytes` (a PNG) with each 2×2 block averaged into one pixel, keeping its colour profile, and its new width and
/// height. None when it isn't 8-bit RGB or RGBA, or is too small: then it's best left as it is.
pub fn halved(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().ok()?;
    let mut from = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut from).ok()?;
    let channels = match (frame.color_type, frame.bit_depth) {
        (png::ColorType::Rgba, png::BitDepth::Eight) => 4,
        (png::ColorType::Rgb, png::BitDepth::Eight) => 3,
        _ => return None,
    };
    let (width, height) = (frame.width / 2, frame.height / 2);
    if width == 0 || height == 0 {
        return None;
    }
    let mut to = Vec::with_capacity(width as usize * height as usize * channels);
    for rows in from.chunks_exact(frame.line_size * 2) {
        let (top, bottom) = rows.split_at(frame.line_size);
        for (a, b) in top.chunks_exact(channels * 2).zip(bottom.chunks_exact(channels * 2)) {
            let block = [&a[..channels], &a[channels..], &b[..channels], &b[channels..]];
            // a colour counts as much as it's opaque, so a window's shadow doesn't bleed into its edge
            let weight = |p: &[u8]| if channels == 4 { u32::from(p[3]) } else { 255 };
            let total: u32 = block.iter().map(|p| weight(p)).sum();
            for c in 0..3 {
                let sum: u32 = block.iter().map(|p| u32::from(p[c]) * weight(p)).sum();
                to.push((sum + total / 2).checked_div(total).unwrap_or(0) as u8);
            }
            if channels == 4 {
                to.push(((total + 2) / 4) as u8);
            }
        }
    }

    let mut info = png::Info::with_size(width, height);
    info.color_type = frame.color_type;
    info.bit_depth = frame.bit_depth;
    info.srgb = reader.info().srgb;
    info.icc_profile = reader.info().icc_profile.clone();
    let mut out = Vec::new();
    let mut encoder = png::Encoder::with_info(&mut out, info).ok()?;
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(&to).ok()?;
    writer.finish().ok()?;
    Some((out, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(width: u32, height: u32, color: png::ColorType, pixels: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(color);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(pixels).unwrap();
        writer.finish().unwrap();
        out
    }

    fn pixels(bytes: &[u8]) -> Vec<u8> {
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().unwrap();
        let mut out = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut out).unwrap();
        out
    }

    #[test]
    fn four_pixels_become_one() {
        let from = [10, 0, 0, 30, 0, 0, 9, 9, 9, 50, 0, 0, 70, 0, 0, 9, 9, 9, 1, 1, 1, 1, 1, 1, 1, 1, 1];
        let (half, w, h) = halved(&encoded(3, 3, png::ColorType::Rgb, &from)).unwrap();
        assert_eq!((w, h), (1, 1), "an odd last row and column are dropped");
        assert_eq!(pixels(&half), [40, 0, 0]);
    }

    #[test]
    fn clear_pixels_dont_darken_an_edge() {
        let from = [200, 100, 50, 255, 0, 0, 0, 0, 200, 100, 50, 255, 0, 0, 0, 0];
        let (half, ..) = halved(&encoded(2, 2, png::ColorType::Rgba, &from)).unwrap();
        assert_eq!(pixels(&half), [200, 100, 50, 128]);
    }

    #[test]
    fn what_it_cant_halve_is_left() {
        assert!(halved(b"not a png").is_none());
        assert!(halved(&encoded(2, 2, png::ColorType::Grayscale, &[1, 2, 3, 4])).is_none());
        assert!(halved(&encoded(1, 1, png::ColorType::Rgb, &[1, 2, 3])).is_none());
    }
}
