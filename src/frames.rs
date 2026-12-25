//! Decode from the same bytes used for file analysis.

use image::codecs::{gif::GifDecoder, png::PngDecoder};
use image::{AnimationDecoder, DynamicImage, ImageError, ImageFormat, RgbaImage};
use std::io::Cursor;
use std::path::Path;

pub fn load_frames(path: impl AsRef<Path>) -> Result<Vec<RgbaImage>, ImageError> {
    decode_frames(&std::fs::read(path)?)
}

pub fn decode_frames(raw: &[u8]) -> Result<Vec<RgbaImage>, ImageError> {
    let reader = Cursor::new(raw);
    let format = image::guess_format(raw)?;
    let animation = match format {
        ImageFormat::Gif => GifDecoder::new(reader)?.into_frames(),
        ImageFormat::Png => {
            let decoder = PngDecoder::new(reader)?;
            if !decoder.is_apng()? {
                return Ok(vec![DynamicImage::from_decoder(decoder)?.into_rgba8()]);
            }
            decoder.apng()?.into_frames()
        }
        _ => return still_image(raw, format),
    };
    let frames: Result<Vec<_>, _> = animation
        .map(|frame| frame.map(image::Frame::into_buffer))
        .collect();
    match frames {
        Ok(frames) if !frames.is_empty() => Ok(frames),
        // Some animations (e.g. 16-bit APNG) have a readable default image
        // even when the decoder cannot composite the full sequence.
        _ => still_image(raw, format),
    }
}

fn still_image(raw: &[u8], format: ImageFormat) -> Result<Vec<RgbaImage>, ImageError> {
    Ok(vec![
        image::load_from_memory_with_format(raw, format)?.into_rgba8()
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apng_composites_partial_frames_at_their_offsets() {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_animated(2, 0).unwrap();
            let mut writer = encoder.write_header().unwrap();
            writer
                .write_image_data(&[255, 0, 0, 255, 0, 0, 0, 255])
                .unwrap();
            writer.set_frame_dimension(1, 1).unwrap();
            writer.set_frame_position(1, 0).unwrap();
            writer.write_image_data(&[0, 255, 0, 255]).unwrap();
        }
        let frames = decode_frames(&bytes).unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].as_raw(), &[255, 0, 0, 255, 0, 0, 0, 255]);
        assert_eq!(frames[1].as_raw(), &[255, 0, 0, 255, 0, 255, 0, 255]);
        assert!(decode_frames(&bytes[..24]).is_err());
    }

    #[test]
    fn static_png_and_gif_return_one_frame() {
        let image = RgbaImage::from_pixel(2, 1, image::Rgba([255, 0, 0, 255]));
        for format in [ImageFormat::Png, ImageFormat::Gif] {
            let mut bytes = Cursor::new(Vec::new());
            image.write_to(&mut bytes, format).unwrap();
            assert_eq!(
                decode_frames(bytes.get_ref()).unwrap(),
                std::slice::from_ref(&image)
            );
        }
    }
}
