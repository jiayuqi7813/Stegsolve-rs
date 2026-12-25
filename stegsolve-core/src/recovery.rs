//! Format-aware image geometry recovery.
//!
//! The common CTF case is a PNG whose IHDR height is smaller than the number of
//! scanlines actually present in the zlib stream, or a BMP with extra raster rows
//! after the declared image. Recovery is read-only: callers receive a new image.

use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};

use flate2::read::ZlibDecoder;
use image::{Rgba, RgbaImage};

use crate::fileanalysis::bmp;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryFormat {
    Png,
    Bmp,
}

impl RecoveryFormat {
    pub fn name(self) -> &'static str {
        match self {
            RecoveryFormat::Png => "PNG",
            RecoveryFormat::Bmp => "BMP",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RecoveryInfo {
    pub format: RecoveryFormat,
    pub declared_width: u32,
    pub declared_height: u32,
    pub estimated_width: Option<u32>,
    pub estimated_height: Option<u32>,
    pub stream_len: Option<usize>,
    pub scanline_len: Option<usize>,
    pub suspicious: bool,
    pub can_search: bool,
    /// False when recovery cannot handle this bit depth/interlace/compression.
    pub supported: bool,
    pub note: String,
}

impl RecoveryInfo {
    /// Bilingual report lines for the file-format view. Only PNG has enough
    /// structured information here; BMP findings are already in the BMP report.
    pub fn report_lines(&self) -> (Vec<String>, Vec<String>) {
        if self.format != RecoveryFormat::Png {
            return (Vec::new(), Vec::new());
        }
        let mut en = vec!["PNG geometry check".to_string()];
        let mut zh = vec!["PNG 几何检查".to_string()];
        en.push(format!(
            "  Declared: {}x{}",
            self.declared_width, self.declared_height
        ));
        zh.push(format!(
            "  声明尺寸: {}×{}",
            self.declared_width, self.declared_height
        ));

        if !self.supported {
            en.push(format!("  Geometry check skipped: {}.", self.note));
            zh.push(format!(
                "  几何检查已跳过: 不支持的 PNG 布局或 IDAT 解压失败（解压上限为 {} MiB）。",
                MAX_IDAT_BYTES / (1024 * 1024)
            ));
            return (en, zh);
        }

        let Some(stream_len) = self.stream_len else {
            en.push("  Decompressed stream size is unavailable.".to_string());
            zh.push("  无法获取解压后的数据流大小。".to_string());
            return (en, zh);
        };
        let Some(scanline_len) = self.scanline_len else {
            en.push("  Scanline size is unavailable.".to_string());
            zh.push("  无法计算扫描行大小。".to_string());
            return (en, zh);
        };
        let complete_rows = stream_len / scanline_len.max(1);
        let remainder = stream_len % scanline_len.max(1);
        en.push(format!(
            "  Decompressed stream: {stream_len} bytes ({complete_rows} complete scanlines of {scanline_len} bytes)."
        ));
        zh.push(format!(
            "  解压后数据流: {stream_len} 字节（{complete_rows} 个完整扫描行，每行 {scanline_len} 字节）。"
        ));

        if self.suspicious {
            if remainder == 0 {
                if let Some(height) = self.estimated_height {
                    if height > self.declared_height {
                        en.push(format!(
                            "  WARNING: the stream contains more scanlines than the declared height; the height field may be too small. Suggested height: {height}."
                        ));
                        zh.push(format!(
                            "  警告: 数据流中的扫描行多于声明高度，高度字段可能被改小。建议高度: {height}。"
                        ));
                    } else {
                        en.push(format!(
                            "  WARNING: the stream contains fewer scanlines than the declared height; the file may be truncated. Actual rows: {height}."
                        ));
                        zh.push(format!(
                            "  警告: 数据流中的扫描行少于声明高度，文件可能被截断。实际扫描行数: {height}。"
                        ));
                    }
                }
            } else {
                en.push(
                    "  WARNING: the stream does not divide evenly into scanlines for the declared width; the width field may also be wrong."
                        .to_string(),
                );
                zh.push(
                    "  警告: 数据流无法按声明宽度整除为完整扫描行，宽度字段可能也有问题。"
                        .to_string(),
                );
            }
            en.push(
                "  Open Analyze -> Geometry Recovery to preview and save the recovered image."
                    .to_string(),
            );
            zh.push("  可在「分析 → 几何恢复」中预览并保存恢复结果。".to_string());
        } else {
            en.push("  Decompressed scanlines match the declared dimensions.".to_string());
            zh.push("  解压后的扫描行与声明尺寸一致。".to_string());
        }
        (en, zh)
    }
}

/// Inspect a file for a declared-vs-actual geometry mismatch.
pub fn inspect(data: &[u8]) -> Option<RecoveryInfo> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return inspect_png(data);
    }
    if data.starts_with(b"BM") {
        return inspect_bmp(&bmp::analyse(data));
    }
    None
}

fn inspect_png(data: &[u8]) -> Option<RecoveryInfo> {
    let header = parse_png(data).ok()?;
    let unavailable = |note| RecoveryInfo {
        format: RecoveryFormat::Png,
        declared_width: header.width,
        declared_height: header.height,
        estimated_width: None,
        estimated_height: None,
        stream_len: None,
        scanline_len: None,
        suspicious: false,
        can_search: false,
        supported: false,
        note,
    };
    let stream = match inflate_idat(&header) {
        Ok(stream) => stream,
        Err(error) => return Some(unavailable(error)),
    };
    let scanline_len = row_bytes(&header, header.width)?.checked_add(1)?;
    let estimated_rows = stream.len() / scanline_len;
    let declared_bytes = scanline_len.checked_mul(header.height as usize)?;
    // Any difference matters: extra rows are usually a hidden payload, while
    // missing rows indicate truncation. Both are geometry mismatches.
    let suspicious = stream.len() != declared_bytes;
    let estimated_height = if suspicious && estimated_rows > 0 {
        Some(estimated_rows as u32)
    } else {
        None
    };
    let note = if suspicious {
        format!(
            "The decompressed stream has {} bytes ({} complete scanlines), but the declared {}x{} image needs {} bytes.",
            stream.len(),
            estimated_rows,
            header.width,
            header.height,
            declared_bytes
        )
    } else {
        "The decompressed stream matches the declared dimensions.".to_string()
    };
    Some(RecoveryInfo {
        format: RecoveryFormat::Png,
        declared_width: header.width,
        declared_height: header.height,
        estimated_width: Some(header.width),
        estimated_height,
        stream_len: Some(stream.len()),
        scanline_len: Some(scanline_len),
        suspicious,
        can_search: suspicious,
        supported: true,
        note,
    })
}

pub(crate) fn inspect_bmp(bmp: &bmp::BmpAnalysis) -> Option<RecoveryInfo> {
    if bmp.width <= 0 || bmp.height == 0 {
        return None;
    }
    let stride = bmp.row_stride? as usize;
    let extra_rows = bmp.extra_rows.unwrap_or_default();
    let declared_height = bmp.height.unsigned_abs();
    let suspicious = extra_rows > 0;
    Some(RecoveryInfo {
        format: RecoveryFormat::Bmp,
        declared_width: bmp.width as u32,
        declared_height,
        estimated_width: Some(bmp.width as u32),
        estimated_height: if suspicious {
            declared_height.checked_add(extra_rows)
        } else {
            None
        },
        stream_len: bmp.trailing.map(|t| t.len),
        scanline_len: Some(stride),
        suspicious,
        can_search: false,
        supported: bmp.supports_recovery(),
        note: if suspicious {
            format!(
                "{} extra raster row(s) of {stride} bytes follow the declared image.",
                extra_rows
            )
        } else if let Some(tail) = bmp.trailing {
            format!("{} trailing bytes, no reliable height estimate.", tail.len)
        } else {
            "No extra raster rows detected.".to_string()
        },
    })
}

/// Recover an image with explicit dimensions. Returns the image and a filter
/// validity percentage (PNG only; BMP is always 100).
pub fn recover(
    data: &[u8],
    width: u32,
    height: u32,
    top_down: bool,
) -> Result<(RgbaImage, f32), String> {
    if width == 0 || height == 0 {
        return Err("width and height must be non-zero".to_string());
    }
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        let header = parse_png(data)?;
        let mut stream = inflate_idat(&header)?;
        decode_png_candidate(&header, width, height, &mut stream)
    } else if data.starts_with(b"BM") {
        recover_bmp(data, width, height, top_down).map(|img| (img, 100.0))
    } else {
        Err("unsupported image format for geometry recovery".to_string())
    }
}

#[derive(Debug, Clone)]
pub struct SearchBounds {
    pub min_width: u32,
    pub max_width: u32,
    pub min_height: u32,
    pub max_height: u32,
    pub max_pixels: u64,
    pub max_results: usize,
}

impl Default for SearchBounds {
    fn default() -> Self {
        Self {
            min_width: 1,
            max_width: 4096,
            min_height: 1,
            max_height: 4096,
            max_pixels: 64_000_000,
            max_results: 16,
        }
    }
}

#[derive(Clone)]
pub struct Candidate {
    pub width: u32,
    pub height: u32,
    pub valid_filter_percent: f32,
}

/// Bounded PNG width/height search.
///
/// For every candidate width the stream length must divide exactly into
/// `(1 + row_bytes) * height`. Only filter bytes are scored here. Call
/// [recover] to decode the selected geometry.
pub fn search_png(
    data: &[u8],
    bounds: &SearchBounds,
    cancel: &AtomicBool,
    mut progress: impl FnMut(usize, usize),
) -> Result<Vec<Candidate>, String> {
    let header = parse_png(data)?;
    if cancel.load(Ordering::Relaxed) {
        return Ok(Vec::new());
    }
    let stream = inflate_idat(&header)?;
    let min_w = bounds.min_width.max(1);
    let max_w = bounds.max_width.max(min_w);
    let total = (max_w - min_w + 1) as usize;
    let mut scored = Vec::new();

    for (i, width) in (min_w..=max_w).enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Ok(Vec::new());
        }
        if i % 32 == 0 || i + 1 == total {
            progress(i + 1, total);
        }
        let Some(row_bytes) = row_bytes(&header, width) else {
            continue;
        };
        let Some(scanline) = row_bytes.checked_add(1) else {
            continue;
        };
        if stream.is_empty() || stream.len() % scanline != 0 {
            continue;
        }
        let height = (stream.len() / scanline) as u32;
        if height < bounds.min_height || height > bounds.max_height {
            continue;
        }
        if u64::from(width) * u64::from(height) > bounds.max_pixels.min(MAX_PIXELS) {
            continue;
        }
        let mut valid = 0usize;
        for (row, &filter) in stream.iter().step_by(scanline).enumerate() {
            if row % 4096 == 0 && cancel.load(Ordering::Relaxed) {
                return Ok(Vec::new());
            }
            valid += usize::from(filter <= 4);
        }
        scored.push(Candidate {
            width,
            height,
            valid_filter_percent: valid as f32 / height as f32 * 100.0,
        });
    }

    // Prefer valid filters, then the declared width, then smaller images.
    let declared = header.width;
    scored.sort_by(|a, b| {
        b.valid_filter_percent
            .total_cmp(&a.valid_filter_percent)
            .then_with(|| a.width.abs_diff(declared).cmp(&b.width.abs_diff(declared)))
            .then_with(|| (a.width * a.height).cmp(&(b.width * b.height)))
    });
    scored.truncate(bounds.max_results.max(1));
    Ok(scored)
}

// ───────────────────────── PNG internals ─────────────────────────

struct PngHeader {
    width: u32,
    height: u32,
    bit_depth: u8,
    color_type: u8,
    interlace: u8,
    methods: [u8; 2],
    palette: Vec<[u8; 3]>,
    trns: Vec<u8>,
    idat: Vec<u8>,
}

impl PngHeader {
    fn interlaced(&self) -> bool {
        self.interlace != 0
    }
}

fn parse_png(data: &[u8]) -> Result<PngHeader, String> {
    if !data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("not a PNG file".to_string());
    }
    let mut pos = 8usize;
    let mut header = PngHeader {
        width: 0,
        height: 0,
        bit_depth: 0,
        color_type: 0,
        interlace: 0,
        methods: [0; 2],
        palette: Vec::new(),
        trns: Vec::new(),
        idat: Vec::new(),
    };
    while pos + 12 <= data.len() {
        let len =
            u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        let end = pos
            .checked_add(12)
            .and_then(|v| v.checked_add(len))
            .filter(|&e| e <= data.len())
            .ok_or_else(|| format!("PNG chunk at 0x{pos:X} exceeds the file"))?;
        let ty = &data[pos + 4..pos + 8];
        let body = &data[pos + 8..pos + 8 + len];
        match ty {
            b"IHDR" if len >= 13 => {
                header.width = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
                header.height = u32::from_be_bytes([body[4], body[5], body[6], body[7]]);
                header.bit_depth = body[8];
                header.color_type = body[9];
                header.methods = [body[10], body[11]];
                header.interlace = body[12];
            }
            b"PLTE" => {
                header.palette = body.as_chunks::<3>().0.to_vec();
            }
            b"tRNS" => header.trns = body.to_vec(),
            b"IDAT" => header.idat.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        pos = end;
    }
    if header.width == 0 || header.height == 0 {
        return Err("PNG has no valid IHDR".to_string());
    }
    Ok(header)
}

// Inspection runs on every open, before we know the actual geometry.
const MAX_IDAT_BYTES: usize = 256 * 1024 * 1024;
const MAX_PIXELS: u64 = 256_000_000;

fn inflate_idat(header: &PngHeader) -> Result<Vec<u8>, String> {
    if header.interlaced() || header.methods != [0, 0] {
        return Err("unsupported PNG interlace, compression or filter method".to_string());
    }
    if !matches!(
        (header.color_type, header.bit_depth),
        (0 | 2 | 4 | 6, 8 | 16) | (3, 8)
    ) {
        return Err(format!(
            "unsupported PNG color type {} or bit depth {}",
            header.color_type, header.bit_depth
        ));
    }
    inflate_bounded(&header.idat, MAX_IDAT_BYTES)
}

fn inflate_bounded(idat: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    let mut decoder = ZlibDecoder::new(idat);
    let mut out = Vec::new();
    let failure = |e| format!("zlib decompression failed: {e}");
    decoder
        .by_ref()
        .take(limit as u64)
        .read_to_end(&mut out)
        .map_err(failure)?;
    // Probe separately so an extra byte cannot double the vector capacity.
    if decoder.read(&mut [0]).map_err(failure)? != 0 {
        return Err(format!(
            "decompressed PNG IDAT exceeds the {limit}-byte recovery limit"
        ));
    }
    Ok(out)
}

fn channels(color_type: u8) -> Option<u8> {
    match color_type {
        0 => Some(1),
        2 => Some(3),
        3 => Some(1),
        4 => Some(2),
        6 => Some(4),
        _ => None,
    }
}

fn row_bytes(header: &PngHeader, width: u32) -> Option<usize> {
    let bpp = usize::from(channels(header.color_type)?) * usize::from(header.bit_depth / 8);
    (width as usize).checked_mul(bpp)
}

fn decode_png_candidate(
    header: &PngHeader,
    width: u32,
    height: u32,
    stream: &mut [u8],
) -> Result<(RgbaImage, f32), String> {
    let row_len = row_bytes(header, width).ok_or("invalid row size")?;
    let scanline = row_len.checked_add(1).ok_or("row size overflow")?;
    let needed = scanline
        .checked_mul(height as usize)
        .ok_or("image size overflow")?;
    if needed > stream.len() {
        return Err(format!(
            "stream has {} bytes, but {}x{} needs {needed}",
            stream.len(),
            width,
            height
        ));
    }
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err("refusing to allocate an image larger than 256 megapixels".to_string());
    }
    let bpp = row_bytes(header, 1).ok_or("unsupported color type")?;
    let mut out = RgbaImage::new(width, height);
    let mut prev: &[u8] = &[];
    let mut valid = 0usize;
    for (y, line) in (0..height).zip(stream[..needed].chunks_exact_mut(scanline)) {
        let (filter, row) = line.split_at_mut(1);
        if filter[0] <= 4 {
            valid += 1;
            unfilter_row(row, prev, filter[0], bpp);
        }
        write_png_row(header, row, width, y, &mut out);
        prev = row;
    }
    let score = valid as f32 / height as f32 * 100.0;
    Ok((out, score))
}

fn unfilter_row(cur: &mut [u8], prev: &[u8], filter: u8, bpp: usize) {
    if filter == 0 {
        return;
    }
    // Average and Paeth depend on already reconstructed bytes, including
    // the first pixel. Missing neighbors at the top and left are zero.
    for i in 0..cur.len() {
        let left = if i < bpp { 0 } else { cur[i - bpp] };
        let up = prev.get(i).copied().unwrap_or(0);
        let prediction = match filter {
            1 => left,
            2 => up,
            3 => left.midpoint(up),
            4 => {
                let corner = i
                    .checked_sub(bpp)
                    .and_then(|j| prev.get(j))
                    .copied()
                    .unwrap_or(0);
                paeth(left, up, corner)
            }
            _ => return,
        };
        cur[i] = cur[i].wrapping_add(prediction);
    }
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i16::from(a) + i16::from(b) - i16::from(c);
    let pa = (p - i16::from(a)).abs();
    let pb = (p - i16::from(b)).abs();
    let pc = (p - i16::from(c)).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn write_png_row(header: &PngHeader, row: &[u8], width: u32, y: u32, out: &mut RgbaImage) {
    let sample = (header.bit_depth / 8) as usize;
    // tRNS uses big-endian 16-bit keys even for 8-bit samples.
    let alpha = |pixel: &[u8]| {
        if header.trns.is_empty() {
            return 255;
        }
        let matches = if sample == 2 {
            pixel == header.trns
        } else {
            pixel
                .iter()
                .flat_map(|&v| [0, v])
                .eq(header.trns.iter().copied())
        };
        if matches {
            0
        } else {
            255
        }
    };
    for x in 0..width as usize {
        let rgba = match header.color_type {
            0 => {
                let i = x * sample;
                let g = row[i];
                Rgba([g, g, g, alpha(&row[i..i + sample])])
            }
            2 => {
                let i = x * 3 * sample;
                Rgba([
                    row[i],
                    row[i + sample],
                    row[i + 2 * sample],
                    alpha(&row[i..i + 3 * sample]),
                ])
            }
            3 => {
                let index = row[x] as usize;
                let [r, g, b] = header.palette.get(index).copied().unwrap_or([255, 0, 255]);
                let a = header.trns.get(index).copied().unwrap_or(255);
                Rgba([r, g, b, a])
            }
            4 => {
                let i = x * 2 * sample;
                let g = row[i];
                Rgba([g, g, g, row[i + sample]])
            }
            6 => {
                let i = x * 4 * sample;
                Rgba([
                    row[i],
                    row[i + sample],
                    row[i + 2 * sample],
                    row[i + 3 * sample],
                ])
            }
            _ => Rgba([255, 0, 255, 255]),
        };
        out.put_pixel(x as u32, y, rgba);
    }
}

// ───────────────────────── BMP recovery ─────────────────────────

fn recover_bmp(data: &[u8], width: u32, height: u32, top_down: bool) -> Result<RgbaImage, String> {
    let info = bmp::analyse(data);
    let bpp = info.bits_per_pixel;
    if !info.supports_recovery() {
        return Err(format!("unsupported BMP layout: {bpp} bits per pixel, compression {}, planes {}, pixel offset 0x{:X}", info.compression, info.planes, info.pixel_data_offset));
    }
    let stride = usize::try_from((u64::from(width) * u64::from(bpp)).div_ceil(32) * 4)
        .map_err(|_| "BMP stride overflow")?;
    let pixel_offset = info.pixel_data_offset as usize;
    let needed = stride
        .checked_mul(height as usize)
        .ok_or("BMP image size overflow")?;
    let end = pixel_offset
        .checked_add(needed)
        .ok_or("BMP offset overflow")?;
    if end > data.len() {
        return Err(format!(
            "BMP needs {needed} raster bytes at 0x{pixel_offset:X}, but the file ends at 0x{:X}",
            data.len()
        ));
    }
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err("refusing to allocate an image larger than 256 megapixels".to_string());
    }
    let mut out = RgbaImage::new(width, height);
    let palette = &data[info.color_table_start..info.metadata_end];
    for y in 0..height {
        let source_row = if top_down {
            y as usize
        } else {
            height as usize - 1 - y as usize
        };
        let row =
            &data[pixel_offset + source_row * stride..pixel_offset + (source_row + 1) * stride];
        for x in 0..width {
            let rgba = match bpp {
                8 => {
                    let idx = row[x as usize] as usize;
                    let base = idx * info.palette_entry_size;
                    let [b, g, r] = palette
                        .get(base..base + 3)
                        .map(|s| [s[0], s[1], s[2]])
                        .ok_or_else(|| format!("BMP palette index {idx} is out of range"))?;
                    Rgba([r, g, b, 255])
                }
                24 => {
                    let i = x as usize * 3;
                    Rgba([row[i + 2], row[i + 1], row[i], 255])
                }
                32 => {
                    let i = x as usize * 4;
                    Rgba([row[i + 2], row[i + 1], row[i], 255])
                }
                _ => unreachable!(),
            };
            out.put_pixel(x, y, rgba);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    fn png_with_stream(width: u32, height: u32, stream: &[u8]) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        out.extend_from_slice(&13u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&ihdr);
        out.extend_from_slice(&0u32.to_be_bytes());
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(stream).unwrap();
        let idat = enc.finish().unwrap();
        out.extend_from_slice(&(idat.len() as u32).to_be_bytes());
        out.extend_from_slice(b"IDAT");
        out.extend_from_slice(&idat);
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(b"IEND");
        out.extend_from_slice(&0u32.to_be_bytes());
        out
    }

    #[test]
    fn average_and_paeth_use_the_decoded_left_pixel() {
        for row in [[3, 30, 40, 50, 5, 10, 15], [4, 10, 10, 10, 0, 5, 10]] {
            let stream = [[0, 40, 60, 80, 40, 60, 80], row].concat();
            let png = png_with_stream(2, 1, &stream);
            let (image, _) = recover(&png, 2, 2, false).unwrap();
            assert_eq!(image.get_pixel(0, 1).0, [50, 70, 90, 255]);
            assert_eq!(image.get_pixel(1, 1).0, [50, 75, 100, 255]);
        }
    }

    #[test]
    fn detects_extra_scanlines_and_recovers_them() {
        // 2 px * 3 channels = 6 row bytes; 4 rows, each with filter byte 0.
        let width = 2u32;
        let row = [0u8, 10, 20, 30, 40, 50, 60];
        let mut stream = Vec::new();
        for _ in 0..4 {
            stream.extend_from_slice(&row);
        }
        let png = png_with_stream(width, 2, &stream);
        let info = inspect(&png).expect("PNG info");
        assert!(info.suspicious);
        assert_eq!(info.estimated_height, Some(4));
        let (img, score) = recover(&png, width, 4, false).unwrap();
        assert_eq!(img.dimensions(), (2, 4));
        assert_eq!(score, 100.0);
    }

    #[test]
    fn matching_png_is_not_suspicious() {
        let width = 2u32;
        let stream = vec![0u8; (1 + width as usize * 3) * 2];
        let png = png_with_stream(width, 2, &stream);
        let info = inspect(&png).expect("PNG info");
        assert!(!info.suspicious);
        assert_eq!(info.estimated_height, None);
        let (en, zh) = info.report_lines();
        assert!(en
            .iter()
            .any(|l| l.contains("match the declared dimensions")));
        assert!(zh.iter().any(|l| l.contains("与声明尺寸一致")));
    }

    #[test]
    fn report_lines_explain_extra_scanlines() {
        let width = 2u32;
        let row = [0u8, 10, 20, 30, 40, 50, 60];
        let mut stream = Vec::new();
        for _ in 0..4 {
            stream.extend_from_slice(&row);
        }
        let png = png_with_stream(width, 2, &stream);
        let info = inspect(&png).expect("PNG info");
        let (en, zh) = info.report_lines();
        assert!(en.iter().any(|l| l.contains("PNG geometry check")));
        assert!(en.iter().any(|l| l.contains("Suggested height: 4")));
        assert!(en.iter().any(|l| l.contains("Geometry Recovery")));
        assert!(zh.iter().any(|l| l.contains("PNG 几何检查")));
        assert!(zh.iter().any(|l| l.contains("建议高度: 4")));
    }

    #[test]
    fn truncation_is_reported_as_geometry_mismatch() {
        let width = 2u32;
        let row = [0u8, 10, 20, 30, 40, 50, 60];
        let mut stream = Vec::new();
        for _ in 0..2 {
            stream.extend_from_slice(&row);
        }
        // Declared 3 rows, but only 2 are present.
        let png = png_with_stream(width, 3, &stream);
        let info = inspect(&png).expect("PNG info");
        assert!(info.suspicious);
        assert_eq!(info.estimated_height, Some(2));
        let (en, zh) = info.report_lines();
        assert!(en.iter().any(|l| l.contains("truncated")));
        assert!(zh.iter().any(|l| l.contains("截断")));
    }

    #[test]
    fn search_finds_the_extra_rows() {
        let width = 2u32;
        let row = [0u8, 10, 20, 30, 40, 50, 60];
        let mut stream = Vec::new();
        for _ in 0..4 {
            stream.extend_from_slice(&row);
        }
        let png = png_with_stream(width, 2, &stream);
        let bounds = SearchBounds {
            max_width: 8,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let results = search_png(&png, &bounds, &cancel, |_, _| {}).unwrap();
        assert!(results.iter().any(|c| c.width == 2 && c.height == 4));
    }

    #[test]
    fn bounded_inflation_accepts_exact_limit_and_rejects_one_more_byte() {
        let header = parse_png(&png_with_stream(1, 1, &[0; 8192])).unwrap();
        assert_eq!(inflate_bounded(&header.idat, 8192).unwrap().len(), 8192);
        assert!(inflate_bounded(&header.idat, 8191)
            .unwrap_err()
            .contains("8191-byte"));
    }

    #[test]
    fn keyed_transparency_uses_the_full_sample() {
        for color in [0, 2] {
            for depth in [8, 16] {
                let channels = if color == 0 { 1 } else { 3 };
                let key = [if depth == 8 { 0 } else { 42 }, 7].repeat(channels);
                let pixel = if depth == 8 {
                    vec![7; channels]
                } else {
                    key.clone()
                };
                let mut stream = vec![0];
                stream.extend_from_slice(&pixel);
                stream.extend_from_slice(&pixel);
                *stream.last_mut().unwrap() = 8;
                let mut png = png_with_stream(2, 1, &stream);
                png[24] = depth;
                png[25] = color;
                let mut chunk = (key.len() as u32).to_be_bytes().to_vec();
                chunk.extend_from_slice(b"tRNS");
                chunk.extend_from_slice(&key);
                chunk.extend_from_slice(&[0; 4]);
                png.splice(33..33, chunk);
                let (img, _) = recover(&png, 2, 1, false).unwrap();
                assert_eq!(img.get_pixel(0, 0)[3], 0);
                assert_eq!(img.get_pixel(1, 0)[3], 255);
            }
        }
    }

    #[test]
    fn unsupported_png_layouts_disable_inspection_and_decoding() {
        for (offset, value) in [(24, 4), (26, 1), (27, 1), (28, 1)] {
            let mut png = png_with_stream(1, 1, &[0; 8]);
            png[offset] = value;
            let info = inspect(&png).unwrap();
            assert!(!info.supported && !info.can_search && !info.suspicious);
            assert!(recover(&png, 1, 1, false).is_err());
            assert!(search_png(
                &png,
                &SearchBounds::default(),
                &AtomicBool::new(false),
                |_, _| {}
            )
            .is_err());
        }
    }

    #[test]
    fn search_scores_filter_positions_and_defers_decoding() {
        let mut stream = vec![255; 120];
        for i in (0..120).step_by(8) {
            stream[i] = 4;
        }
        let mut png = png_with_stream(3, 1, &stream);
        png[25] = 0;
        let cancel = AtomicBool::new(false);
        let bounds = SearchBounds::default();
        let results = search_png(&png, &bounds, &cancel, |_, _| {}).unwrap();
        assert!(results.len() > 1);
        assert!(std::mem::size_of::<Candidate>() <= 16);
        let candidate = results.iter().find(|c| c.width == 3).unwrap();
        assert_eq!(candidate.valid_filter_percent, 50.0);
        assert_eq!(recover(&png, 3, candidate.height, false).unwrap().1, 50.0);
        assert!(search_png(&png, &bounds, &cancel, |_, _| cancel
            .store(true, Ordering::Relaxed))
        .unwrap()
        .is_empty());
    }

    #[test]
    fn shared_reports_include_geometry_once_in_both_languages() {
        use crate::fileanalysis::{analyse_bytes, ReportLanguage};
        for (height, en, zh) in [
            (1, "Suggested height: 2", "建议高度: 2"),
            (3, "truncated", "截断"),
        ] {
            let report = analyse_bytes(&png_with_stream(1, height, &[0; 8]));
            let info = report.recovery.as_ref().unwrap();
            assert_eq!((info.scanline_len, info.stream_len), (Some(4), Some(8)));
            assert_eq!(report.text().matches(en).count(), 1);
            assert_eq!(
                report.text_for(ReportLanguage::Chinese).matches(zh).count(),
                1
            );
        }
    }

    #[test]
    fn unrelated_trailers_only_suggest_export() {
        use crate::fileanalysis::{analyse_bytes, ReportLanguage, TrailingRegion};
        for mut file in [
            png_with_stream(1, 1, &[0; 4]),
            b"GIF89a\x01\0\x01\0\0\0\0;".to_vec(),
            vec![255, 216, 255, 217],
        ] {
            let offset = file.len();
            file.extend_from_slice(b"extra");
            let report = analyse_bytes(&file);
            assert_eq!(report.trailing, Some(TrailingRegion { offset, len: 5 }));
            let zh = report.text_for(ReportLanguage::Chinese);
            assert!(report.text().contains("Export") && zh.contains("导出"));
            assert!(!report.text().contains("Geometry Recovery") && !zh.contains("几何恢复"));
        }
    }
}
