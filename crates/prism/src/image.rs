//! CPU image (RGBA8) plus PNG load/save.
//!
//! Decoding accepts every PNG colour type and bit depth (gray, gray+alpha, RGB, RGBA, palette with
//! `tRNS`, 1/2/4/8/16 bit, interlaced) and always yields RGBA8. Encoding writes 8-bit RGBA.

use std::fmt;
use std::io::Cursor;
use std::path::Path;

use crate::hash::fnv1a;

/// Decoded images larger than this are refused (a hostile header must not allocate gigabytes).
const MAX_DECODED_BYTES: usize = 256 << 20;

/// 8-bit RGBA, row-major, 4 bytes per pixel.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Image {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u8>,
}

#[derive(Debug)]
pub enum ImageError {
    Decode(String),
    Encode(String),
    Io(std::io::Error),
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImageError::Decode(m) => write!(f, "PNG decode error: {m}"),
            ImageError::Encode(m) => write!(f, "PNG encode error: {m}"),
            ImageError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ImageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ImageError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for ImageError {
    fn from(e: std::io::Error) -> Self {
        ImageError::Io(e)
    }
}

/// `0xRRGGBBAA` from channels.
pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> u32 {
    (r as u32) << 24 | (g as u32) << 16 | (b as u32) << 8 | a as u32
}

impl Image {
    /// A `w` x `h` image filled with `0xRRGGBBAA` (non-positive sizes give an empty image).
    pub fn new(w: i32, h: i32, rgba: u32) -> Image {
        let (w, h) = (w.max(0), h.max(0));
        let mut img = Image { width: w, height: h, pixels: vec![0; w as usize * h as usize * 4] };
        if rgba != 0 {
            img.fill(rgba);
        }
        img
    }

    pub fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub fn fill(&mut self, rgba: u32) {
        let px = rgba.to_be_bytes();
        self.pixels.as_chunks_mut::<4>().0.fill(px);
    }

    #[inline]
    fn offset(&self, x: i32, y: i32) -> Option<usize> {
        (x >= 0 && y >= 0 && x < self.width && y < self.height)
            .then(|| (y as usize * self.width as usize + x as usize) * 4)
    }

    /// The 4 bytes (RGBA) of pixel `(x, y)`. Panics outside the image; see [`get_pixel`](Self::get_pixel).
    pub fn px(&self, x: i32, y: i32) -> &[u8; 4] {
        let o = self.offset(x, y).expect("pixel inside the image");
        self.pixels[o..o + 4].try_into().expect("4 bytes")
    }

    /// Bounds-checked: writes outside the image are ignored.
    pub fn set_pixel(&mut self, x: i32, y: i32, rgba: u32) {
        if let Some(o) = self.offset(x, y) {
            self.pixels[o..o + 4].copy_from_slice(&rgba.to_be_bytes());
        }
    }

    /// Bounds-checked: `0` outside the image.
    pub fn get_pixel(&self, x: i32, y: i32) -> u32 {
        self.offset(x, y).map_or(0, |o| u32::from_be_bytes(self.pixels[o..o + 4].try_into().expect("4 bytes")))
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, rgba: u32) {
        for j in y..y.saturating_add(h) {
            for i in x..x.saturating_add(w) {
                self.set_pixel(i, j, rgba);
            }
        }
    }

    /// FNV-1a over the dimensions (little-endian `i32`s) and the pixel bytes (determinism tests).
    pub fn hash(&self) -> u64 {
        let size = [self.width, self.height].map(i32::to_le_bytes);
        // Not the standard FNV start value (a digit short): kept as it was, because frame hashes are quoted in the
        // goldens, the docs and every run report.
        fnv1a(fnv1a(fnv1a(1_469_598_103_934_665_603, &size[0]), &size[1]), &self.pixels)
    }

    /// Encodes as an 8-bit RGBA PNG.
    ///
    /// # Errors
    /// If the image is empty or its pixel buffer does not match its size.
    pub fn encode_png(&self) -> Result<Vec<u8>, ImageError> {
        if self.is_empty() {
            return Err(ImageError::Encode("the image is empty".to_owned()));
        }
        if self.pixels.len() != self.width as usize * self.height as usize * 4 {
            return Err(ImageError::Encode("pixel buffer does not match the image size".to_owned()));
        }
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, self.width as u32, self.height as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().map_err(|e| ImageError::Encode(e.to_string()))?;
        w.write_image_data(&self.pixels).map_err(|e| ImageError::Encode(e.to_string()))?;
        w.finish().map_err(|e| ImageError::Encode(e.to_string()))?;
        Ok(out)
    }

    /// Decodes any PNG to RGBA8.
    ///
    /// # Errors
    /// On malformed or truncated data, or an image larger than 256 MiB once decoded.
    pub fn decode_png(data: &[u8]) -> Result<Image, ImageError> {
        let err = |e: png::DecodingError| ImageError::Decode(e.to_string());
        let mut dec = png::Decoder::new_with_limits(Cursor::new(data), png::Limits { bytes: MAX_DECODED_BYTES });
        dec.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = dec.read_info().map_err(err)?;
        let size = reader.output_buffer_size().filter(|&n| n <= MAX_DECODED_BYTES);
        let size = size.ok_or_else(|| ImageError::Decode("image too large".to_owned()))?;
        let mut buf = vec![0; size];
        let info = reader.next_frame(&mut buf).map_err(err)?;
        reader.finish().map_err(err)?; // read through IEND: a file cut short after the pixel data is still damaged
        let (w, h) = (info.width as usize, info.height as usize);
        if w == 0 || h == 0 || w > i32::MAX as usize || h > i32::MAX as usize {
            return Err(ImageError::Decode("bad image dimensions".to_owned()));
        }
        let src = &buf[..info.buffer_size()];
        let mut pixels = Vec::with_capacity(w * h * 4);
        match info.color_type {
            png::ColorType::Rgba => pixels.extend_from_slice(src),
            png::ColorType::Rgb => {
                src.as_chunks::<3>().0.iter().for_each(|&[r, g, b]| pixels.extend_from_slice(&[r, g, b, 255]))
            }
            png::ColorType::Grayscale => src.iter().for_each(|&g| pixels.extend_from_slice(&[g, g, g, 255])),
            png::ColorType::GrayscaleAlpha => {
                src.as_chunks::<2>().0.iter().for_each(|&[g, a]| pixels.extend_from_slice(&[g, g, g, a]))
            }
            png::ColorType::Indexed => return Err(ImageError::Decode("palette image was not expanded".to_owned())),
        }
        Ok(Image { width: w as i32, height: h as i32, pixels })
    }

    /// Writes the image as a PNG file.
    pub fn save_png(&self, path: impl AsRef<Path>) -> Result<(), ImageError> {
        std::fs::write(path, self.encode_png()?)?;
        Ok(())
    }

    /// Reads and decodes a PNG file.
    pub fn load_png(path: impl AsRef<Path>) -> Result<Image, ImageError> {
        Image::decode_png(&std::fs::read(path)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_access_is_bounds_checked() {
        let mut im = Image::new(4, 3, rgba(10, 20, 30, 255));
        assert_eq!(im.get_pixel(1, 1), rgba(10, 20, 30, 255));
        im.set_pixel(1, 1, 0xDEAD_BEEF);
        assert_eq!(im.get_pixel(1, 1), 0xDEAD_BEEF);
        assert_eq!(im.px(1, 1), &[0xDE, 0xAD, 0xBE, 0xEF]);
        im.set_pixel(-1, 0, 1);
        im.set_pixel(4, 0, 1);
        im.set_pixel(0, 3, 1);
        assert_eq!(im.get_pixel(-1, 0), 0);
        assert_eq!(im.get_pixel(4, 0), 0);
        im.fill_rect(-2, -2, 4, 4, 0x1122_3344); // clipped
        assert_eq!(im.get_pixel(1, 1), 0x1122_3344);
        assert_eq!(im.get_pixel(2, 2), rgba(10, 20, 30, 255));
        assert!(Image::new(0, 5, 0).is_empty());
        assert!(Image::new(-3, 5, 0).is_empty());
    }

    #[test]
    fn hash_covers_size_and_pixels() {
        let a = Image::new(2, 2, 0xFF00_00FF);
        let mut b = a.clone();
        assert_eq!(a.hash(), b.hash());
        b.set_pixel(1, 1, 0xFF00_00FE);
        assert_ne!(a.hash(), b.hash());
        assert_ne!(Image::new(2, 4, 0).hash(), Image::new(4, 2, 0).hash());
        // Pinned from a separate implementation of the algorithm in the doc comment: frame hashes are quoted everywhere.
        let img = Image { width: 2, height: 1, pixels: vec![0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88] };
        assert_eq!(img.hash(), 0xCE5A_A597_834E_6598);
    }

    #[test]
    fn png_roundtrip() {
        let mut im = Image::new(17, 9, 0);
        for y in 0..9 {
            for x in 0..17 {
                im.set_pixel(x, y, rgba((x * 15) as u8, (y * 28) as u8, ((x ^ y) * 9) as u8, (255 - x * y) as u8));
            }
        }
        let bytes = im.encode_png().unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(Image::decode_png(&bytes).unwrap(), im);
    }

    #[test]
    fn garbage_is_rejected_without_panicking() {
        assert!(Image::decode_png(&[]).is_err());
        assert!(Image::decode_png(b"definitely not a png").is_err());
        let good = Image::new(8, 8, 0x1234_56FF).encode_png().unwrap();
        for cut in [8, 20, good.len() / 2, good.len() - 1] {
            assert!(Image::decode_png(&good[..cut]).is_err(), "truncated at {cut}");
        }
        for i in 0..good.len() {
            let mut bad = good.clone();
            bad[i] ^= 0x5A;
            let _ = Image::decode_png(&bad); // must not panic, whatever it decides
        }
        assert!(Image::new(0, 0, 0).encode_png().is_err());
    }
}
