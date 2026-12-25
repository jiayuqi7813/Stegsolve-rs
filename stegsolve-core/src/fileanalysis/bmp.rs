//! BMP header/raster analysis.
//!
//! The parser is deliberately independent from any image decoder: it works on the
//! original file bytes and reports structural findings even when the bitmap cannot
//! be decoded. All offsets are checked before slicing.

use super::{hex_dump, Report, TrailingRegion};

/// Size of the `BITMAPFILEHEADER`.
pub const FILE_HEADER_SIZE: usize = 14;

/// Compression methods defined by the BMP family.
pub const BI_RGB: u32 = 0;
pub const BI_RLE8: u32 = 1;
pub const BI_RLE4: u32 = 2;
pub const BI_BITFIELDS: u32 = 3;
pub const BI_JPEG: u32 = 4;
pub const BI_PNG: u32 = 5;
pub const BI_ALPHABITFIELDS: u32 = 6;

/// Why a BMP structure looks suspicious or inconsistent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BmpIssueKind {
    InvalidSignature,
    TooShort,
    InvalidDibHeaderSize,
    TruncatedHeader,
    InvalidDimensions,
    InvalidBitDepth,
    PaletteTruncated,
    MetadataOverlapsPixels,
    PixelOffsetOutOfRange,
    PixelOffsetBeforeMetadata,
    DeclaredSizeZero,
    DeclaredSizeSmallerThanActual,
    DeclaredSizeLargerThanActual,
    DeclaredSizeBeforePixelData,
    RasterTruncated,
    RasterSizeUnknown,
    UnsupportedCompression,
    TrailingMayBeRows,
}

/// One BMP finding. `detail` is user-facing English text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BmpIssue {
    pub kind: BmpIssueKind,
    pub detail: String,
}

impl BmpIssue {
    fn new(kind: BmpIssueKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
        }
    }
}

/// Parsed BMP structure and derived boundaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BmpAnalysis {
    pub actual_file_size: usize,
    pub declared_file_size: u32,
    pub pixel_data_offset: u32,
    pub dib_header_size: u32,
    pub width: i32,
    pub height: i32,
    pub top_down: bool,
    pub planes: u16,
    pub bits_per_pixel: u16,
    pub compression: u32,
    pub image_size: u32,
    pub colors_used: u32,
    pub colors_important: u32,
    pub row_stride: Option<u32>,
    pub palette_entries: u32,
    pub palette_entry_size: usize,
    pub color_table_start: usize,
    pub metadata_end: usize,
    /// End of the declared raster, computed from the header (or from `biSizeImage`).
    pub raster_end: Option<usize>,
    /// Gap between the end of metadata and the pixel-data offset, if any.
    pub metadata_gap: Option<TrailingRegion>,
    /// Bytes after the logical raster end.
    pub trailing: Option<TrailingRegion>,
    /// Complete trailing rows with supporting size or pixel evidence.
    pub extra_rows: Option<u32>,
    pub issues: Vec<BmpIssue>,
}

impl BmpAnalysis {
    pub(crate) fn supports_recovery(&self) -> bool {
        self.compression == BI_RGB
            && self.planes == 1
            && matches!(self.dib_header_size, 12 | 40 | 52 | 56 | 64 | 108 | 124)
            && matches!(self.bits_per_pixel, 8 | 24 | 32)
            && (self.bits_per_pixel != 8 || self.colors_used <= 256)
            && (self.metadata_end..=self.actual_file_size)
                .contains(&(self.pixel_data_offset as usize))
    }

    fn estimate_extra_rows(&self, data: &[u8]) -> Option<u32> {
        let trailing = self.trailing?;
        let stride = self.row_stride? as usize;
        if !self.supports_recovery() || stride == 0 || !trailing.len.is_multiple_of(stride) {
            return None;
        }
        let rows = u32::try_from(trailing.len / stride).ok()?;
        let raster_size = data.len().checked_sub(self.pixel_data_offset as usize)?;
        let size_matches = self.image_size as usize == raster_size
            || (self.image_size == 0 && self.declared_file_size as usize == data.len());

        // Both size fields can be rewritten along with the height. In that case
        // look for image structure before treating an aligned trailer as pixels.
        let tail = data.get(trailing.offset..)?;
        (size_matches || self.has_row_pattern(tail, stride)).then_some(rows)
    }

    fn has_row_pattern(&self, tail: &[u8], stride: usize) -> bool {
        // Sample adjacent rows at the same columns. Repeated, non-uniform
        // scanlines are common in lettering. Ignore padding and solid fill.
        let width = self.width as usize;
        let pixel_size = usize::from(self.bits_per_pixel / 8);
        let rows = tail.len() / stride;
        let row_step = rows.div_ceil(64).max(1);
        let col_step = width.div_ceil(128).max(1);
        let mut patterned = 0;
        for y in (1..rows).step_by(row_step) {
            let (before, after) = tail.split_at(y * stride);
            let prev = &before[before.len() - stride..];
            let row = &after[..stride];
            let mut first_match = None;
            let mut varied = false;
            let mut matches = 0;
            for x in (0..width).step_by(col_step) {
                let start = x * pixel_size;
                let end = start + pixel_size.min(3);
                let pixel = &row[start..end];
                if pixel == &prev[start..end] {
                    varied |= pixel != *first_match.get_or_insert(pixel);
                    matches += 1;
                }
            }
            // Require two pairs with at least 75% agreement and multiple
            // matching colors so zero-padded records alone cannot qualify.
            if varied && matches * 4 >= width.div_ceil(col_step) * 3 {
                patterned += 1;
                if patterned >= 2 {
                    return true;
                }
            }
        }
        false
    }

    fn empty(data_len: usize) -> Self {
        Self {
            actual_file_size: data_len,
            declared_file_size: 0,
            pixel_data_offset: 0,
            dib_header_size: 0,
            width: 0,
            height: 0,
            top_down: false,
            planes: 0,
            bits_per_pixel: 0,
            compression: BI_RGB,
            image_size: 0,
            colors_used: 0,
            colors_important: 0,
            row_stride: None,
            palette_entries: 0,
            palette_entry_size: 0,
            color_table_start: FILE_HEADER_SIZE,
            metadata_end: FILE_HEADER_SIZE,
            raster_end: None,
            metadata_gap: None,
            trailing: None,
            extra_rows: None,
            issues: Vec::new(),
        }
    }

    pub fn compression_name(&self) -> &'static str {
        match self.compression {
            BI_RGB => "BI_RGB (none)",
            BI_RLE8 => "BI_RLE8",
            BI_RLE4 => "BI_RLE4",
            BI_BITFIELDS => "BI_BITFIELDS",
            BI_JPEG => "BI_JPEG",
            BI_PNG => "BI_PNG",
            BI_ALPHABITFIELDS => "BI_ALPHABITFIELDS",
            _ => "unknown",
        }
    }

    /// True when the raster plus any padding ends before the physical file end.
    pub fn has_trailing(&self) -> bool {
        self.trailing.is_some()
    }

    /// Human-readable report lines. `data` is the same byte stream that was parsed.
    pub(crate) fn report_lines(&self, data: &[u8], report: &mut Report) {
        report.both("BMP file header", "BMP 文件头");
        report.both(
            format!(
                "  Declared file size: {} bytes (0x{:X})",
                self.declared_file_size, self.declared_file_size
            ),
            format!(
                "  声明文件大小: {} 字节 (0x{:X})",
                self.declared_file_size, self.declared_file_size
            ),
        );
        report.both(
            format!(
                "  Actual file size:   {} bytes (0x{:X})",
                self.actual_file_size, self.actual_file_size
            ),
            format!(
                "  实际文件大小: {} 字节 (0x{:X})",
                self.actual_file_size, self.actual_file_size
            ),
        );
        report.both(
            format!(
                "  Pixel data offset:  {} bytes (0x{:X})",
                self.pixel_data_offset, self.pixel_data_offset
            ),
            format!(
                "  像素数据偏移: {} 字节 (0x{:X})",
                self.pixel_data_offset, self.pixel_data_offset
            ),
        );
        report.both("DIB header", "DIB 信息头");
        report.both(
            format!(
                "  Header size:        {} bytes (0x{:X})",
                self.dib_header_size, self.dib_header_size
            ),
            format!(
                "  信息头大小: {} 字节 (0x{:X})",
                self.dib_header_size, self.dib_header_size
            ),
        );
        report.both(
            format!("  Width:              {} px", self.width),
            format!("  宽度: {} 像素", self.width),
        );
        report.both(
            format!(
                "  Height:             {} px ({})",
                self.height,
                if self.top_down {
                    "top-down"
                } else {
                    "bottom-up"
                }
            ),
            format!(
                "  高度: {} 像素（{}）",
                self.height,
                if self.top_down {
                    "自上而下"
                } else {
                    "自下而上"
                }
            ),
        );
        report.both(
            format!("  Planes:             {}", self.planes),
            format!("  色彩平面数: {}", self.planes),
        );
        report.both(
            format!("  Bits per pixel:     {}", self.bits_per_pixel),
            format!("  位深度: {} 位/像素", self.bits_per_pixel),
        );
        report.both(
            format!(
                "  Compression:        {} ({})",
                self.compression,
                self.compression_name()
            ),
            format!(
                "  压缩方式: {} ({})",
                self.compression,
                self.compression_name()
            ),
        );
        report.both(
            format!("  Image data size:    {} bytes", self.image_size),
            format!("  图像数据大小: {} 字节", self.image_size),
        );
        report.both(
            format!("  Colors used:        {}", self.colors_used),
            format!("  已用颜色数: {}", self.colors_used),
        );
        report.both(
            format!("  Colors important:   {}", self.colors_important),
            format!("  重要颜色数: {}", self.colors_important),
        );
        report.both("Derived geometry", "推导几何");
        report.both(
            format!(
                "  Row stride:         {}",
                self.row_stride
                    .map(|s| format!("{s} bytes"))
                    .unwrap_or_else(|| "unknown".to_string())
            ),
            format!(
                "  行步长: {}",
                self.row_stride
                    .map(|s| format!("{s} 字节"))
                    .unwrap_or_else(|| "未知".to_string())
            ),
        );
        report.both(
            format!(
                "  Palette:            {} entries x {} bytes (starts at 0x{:X})",
                self.palette_entries, self.palette_entry_size, self.color_table_start
            ),
            format!(
                "  调色板: {} 项 × {} 字节（起始 0x{:X}）",
                self.palette_entries, self.palette_entry_size, self.color_table_start
            ),
        );
        report.both(
            format!("  Metadata ends at:   0x{:X}", self.metadata_end),
            format!("  元数据结束: 0x{:X}", self.metadata_end),
        );
        report.both(
            format!(
                "  Raster ends at:     {}",
                self.raster_end
                    .map(|e| format!("0x{e:X} ({e})"))
                    .unwrap_or_else(|| "unknown".to_string())
            ),
            format!(
                "  栅格数据结束: {}",
                self.raster_end
                    .map(|e| format!("0x{e:X} ({e})"))
                    .unwrap_or_else(|| "未知".to_string())
            ),
        );

        if let Some(gap) = &self.metadata_gap {
            report.both(
                format!(
                    "  Metadata gap:       {} bytes at 0x{:X} between headers/palette and pixels",
                    gap.len, gap.offset
                ),
                format!(
                    "  元数据间隙: {} 字节 @ 0x{:X}（头部/调色板与像素之间）",
                    gap.len, gap.offset
                ),
            );
            hex_dump(report, data, gap.offset, gap.len, 256);
        }

        report.both("Findings", "检查结果");
        if self.issues.is_empty() {
            report.both(
                "  No structural inconsistencies detected.",
                "  未发现结构性不一致。",
            );
        } else {
            for issue in &self.issues {
                report.both(
                    format!("  - {}", issue.detail),
                    format!("  - {}", self.issue_text_zh(issue, data.len())),
                );
            }
        }

        match &self.trailing {
            Some(t) => {
                report.both(
                    format!(
                        "Extra data after the logical image: {} bytes at offset 0x{:X} ({})",
                        t.len, t.offset, t.offset
                    ),
                    format!(
                        "逻辑图像之后存在附加数据: {} 字节，偏移 0x{:X} ({})",
                        t.len, t.offset, t.offset
                    ),
                );
                if self.extra_rows.is_some() {
                    report.both(
                        "Try Analyze → Geometry Recovery to test a larger height.",
                        "可在「分析 → 几何恢复」中尝试更大的高度。",
                    );
                } else {
                    report.both(
                        "Export the trailing data for separate analysis.",
                        "可导出附加数据进行单独分析。",
                    );
                }
            }
            None => report.both(
                "No data after the logical image end.",
                "逻辑图像结束之后没有附加数据。",
            ),
        }
    }

    fn issue_text_zh(&self, issue: &BmpIssue, data_len: usize) -> String {
        match issue.kind {
            BmpIssueKind::InvalidSignature => "缺少 'BM' BMP 签名。".to_string(),
            BmpIssueKind::TooShort => "文件过短，无法解析 BMP 头部。".to_string(),
            BmpIssueKind::InvalidDibHeaderSize => format!(
                "非标准 DIB 信息头大小 {}，按常见的 32 位字段布局解析。",
                self.dib_header_size
            ),
            BmpIssueKind::TruncatedHeader => format!(
                "DIB 信息头声明 {} 字节，但文件头之后只剩 {} 字节。",
                self.dib_header_size,
                data_len.saturating_sub(FILE_HEADER_SIZE)
            ),
            BmpIssueKind::InvalidDimensions => {
                format!("图像尺寸无效: 宽度={}，高度={}。", self.width, self.height)
            }
            BmpIssueKind::InvalidBitDepth => "位深度为 0。".to_string(),
            BmpIssueKind::PaletteTruncated => "调色板被截断或条目数超出范围。".to_string(),
            BmpIssueKind::MetadataOverlapsPixels => format!(
                "像素数据起始于 0x{:X}，早于元数据结束位置 0x{:X}。",
                self.pixel_data_offset, self.metadata_end
            ),
            BmpIssueKind::PixelOffsetOutOfRange => format!(
                "像素数据偏移 0x{:X} 超出文件末尾 ({} 字节)。",
                self.pixel_data_offset, data_len
            ),
            BmpIssueKind::PixelOffsetBeforeMetadata => "像素数据偏移早于元数据区域。".to_string(),
            BmpIssueKind::DeclaredSizeZero => {
                "bfSize 为 0（未指定），改用推导出的栅格边界。".to_string()
            }
            BmpIssueKind::DeclaredSizeSmallerThanActual => format!(
                "bfSize 声明 {} 字节，但文件实际有 {} 字节（声明值偏小）。",
                self.declared_file_size, data_len
            ),
            BmpIssueKind::DeclaredSizeLargerThanActual => format!(
                "bfSize 声明 {} 字节，但文件实际只有 {} 字节（声明值偏大）。",
                self.declared_file_size, data_len
            ),
            BmpIssueKind::DeclaredSizeBeforePixelData => {
                "bfSize 小于 bfOffBits（像素数据偏移）。".to_string()
            }
            BmpIssueKind::RasterTruncated => match self.raster_end {
                Some(end) => format!(
                    "栅格数据应在 0x{end:X} 结束，但文件在 0x{data_len:X} 处结束（缺少 {} 字节）。",
                    end.saturating_sub(data_len)
                ),
                None => "栅格数据被截断。".to_string(),
            },
            BmpIssueKind::RasterSizeUnknown => format!(
                "{} 的栅格大小未知，因为 biSizeImage 为 0。",
                self.compression_name()
            ),
            BmpIssueKind::UnsupportedCompression => {
                format!("未知的压缩方式 {}。", self.compression)
            }
            BmpIssueKind::TrailingMayBeRows => match (&self.trailing, self.row_stride) {
                (Some(t), Some(stride)) if stride > 0 => format!(
                    "附加区域包含 {} 行、每行 {} 字节；可尝试增大高度。",
                    t.len / stride as usize,
                    stride
                ),
                _ => "附加区域可能是隐藏的图像行。".to_string(),
            },
        }
    }
}

fn read_u16(data: &[u8], offset: usize) -> Option<u16> {
    let bytes = data.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_i32(data: &[u8], offset: usize) -> Option<i32> {
    read_u32(data, offset).map(|v| v as i32)
}

/// Parse a BMP byte stream. Never panics and never slices out of bounds.
pub fn analyse(data: &[u8]) -> BmpAnalysis {
    let mut a = BmpAnalysis::empty(data.len());

    if data.len() < 2 || &data[0..2] != b"BM" {
        a.issues.push(BmpIssue::new(
            BmpIssueKind::InvalidSignature,
            "Missing the 'BM' BMP signature.",
        ));
        return a;
    }

    a.declared_file_size = read_u32(data, 2).unwrap_or(0);
    a.pixel_data_offset = read_u32(data, 10).unwrap_or(0);
    a.dib_header_size = read_u32(data, 14).unwrap_or(0);

    let header_end = FILE_HEADER_SIZE.saturating_add(a.dib_header_size as usize);
    if header_end > data.len() {
        a.issues.push(BmpIssue::new(
            BmpIssueKind::TruncatedHeader,
            format!(
                "DIB header claims {} bytes, but only {} bytes remain after the file header.",
                a.dib_header_size,
                data.len().saturating_sub(FILE_HEADER_SIZE)
            ),
        ));
        return a;
    }

    let is_core_header = a.dib_header_size == 12;
    if is_core_header {
        a.width = read_u16(data, 18).map(i32::from).unwrap_or(0);
        a.height = read_u16(data, 20).map(i32::from).unwrap_or(0);
        a.planes = read_u16(data, 22).unwrap_or(0);
        a.bits_per_pixel = read_u16(data, 24).unwrap_or(0);
        a.compression = BI_RGB;
        a.image_size = 0;
        a.colors_used = 0;
        a.colors_important = 0;
    } else if a.dib_header_size >= 40 {
        a.width = read_i32(data, 18).unwrap_or(0);
        a.height = read_i32(data, 22).unwrap_or(0);
        a.planes = read_u16(data, 26).unwrap_or(0);
        a.bits_per_pixel = read_u16(data, 28).unwrap_or(0);
        a.compression = read_u32(data, 30).unwrap_or(0);
        a.image_size = read_u32(data, 34).unwrap_or(0);
        a.colors_used = read_u32(data, 46).unwrap_or(0);
        a.colors_important = read_u32(data, 50).unwrap_or(0);
    } else {
        // Small OS/2-style headers use the 32-bit field layout after the 14-byte
        // file header. This covers the 16-byte and 64-byte variants in practice.
        a.width = read_i32(data, 18).unwrap_or(0);
        a.height = read_i32(data, 22).unwrap_or(0);
        a.planes = read_u16(data, 26).unwrap_or(0);
        a.bits_per_pixel = read_u16(data, 28).unwrap_or(0);
        a.issues.push(BmpIssue::new(
            BmpIssueKind::InvalidDibHeaderSize,
            format!(
                "Non-standard DIB header size {}; parsed using the common 32-bit layout.",
                a.dib_header_size
            ),
        ));
    }

    a.top_down = a.height < 0;
    if a.width <= 0 || a.height == 0 {
        a.issues.push(BmpIssue::new(
            BmpIssueKind::InvalidDimensions,
            format!(
                "Invalid dimensions: width={}, height={}.",
                a.width, a.height
            ),
        ));
    }
    if a.bits_per_pixel == 0 {
        a.issues.push(BmpIssue::new(
            BmpIssueKind::InvalidBitDepth,
            "Bits per pixel is zero.",
        ));
    }

    // BITFIELDS masks with a 40-byte header live between the header and palette.
    let mut masks_len = 0usize;
    if a.dib_header_size == 40 {
        if a.compression == BI_BITFIELDS {
            masks_len = 12;
        } else if a.compression == BI_ALPHABITFIELDS {
            masks_len = 16;
        }
    }

    a.color_table_start = header_end.saturating_add(masks_len);
    a.palette_entry_size = if is_core_header { 3 } else { 4 };
    if a.bits_per_pixel > 0 && a.bits_per_pixel <= 8 {
        let max_entries = 1u32
            .checked_shl(u32::from(a.bits_per_pixel))
            .unwrap_or(256)
            .min(256);
        let entries = if a.colors_used == 0 {
            max_entries
        } else {
            a.colors_used.min(max_entries)
        };
        a.palette_entries = entries;
        if a.colors_used > max_entries {
            a.issues.push(BmpIssue::new(
                BmpIssueKind::PaletteTruncated,
                format!(
                    "biClrUsed={} exceeds the {} entries supported by {}-bit pixels.",
                    a.colors_used, max_entries, a.bits_per_pixel
                ),
            ));
        }
    }
    let palette_len = a
        .palette_entries
        .saturating_mul(a.palette_entry_size as u32) as usize;
    let metadata_end = a.color_table_start.saturating_add(palette_len);
    a.metadata_end = metadata_end;
    if metadata_end > data.len() {
        a.issues.push(BmpIssue::new(
            BmpIssueKind::PaletteTruncated,
            format!(
                "Color table ends at 0x{metadata_end:X}, beyond the {}-byte file.",
                data.len()
            ),
        ));
    }

    let pixel_offset = a.pixel_data_offset as usize;
    if pixel_offset < metadata_end {
        a.issues.push(BmpIssue::new(
            BmpIssueKind::MetadataOverlapsPixels,
            format!(
                "Pixel data starts at 0x{pixel_offset:X}, before the metadata end 0x{metadata_end:X}."
            ),
        ));
    } else if pixel_offset > metadata_end && pixel_offset <= data.len() {
        a.metadata_gap = Some(TrailingRegion {
            offset: metadata_end,
            len: pixel_offset - metadata_end,
        });
    }
    if pixel_offset > data.len() {
        a.issues.push(BmpIssue::new(
            BmpIssueKind::PixelOffsetOutOfRange,
            format!(
                "Pixel data offset 0x{pixel_offset:X} is beyond the {}-byte file.",
                data.len()
            ),
        ));
    }

    // Row stride: rows are padded to a multiple of four bytes.
    if a.width > 0 && a.bits_per_pixel > 0 {
        let row_bits = (a.width as u64).saturating_mul(u64::from(a.bits_per_pixel));
        let stride = row_bits.div_ceil(32).saturating_mul(4);
        a.row_stride = u32::try_from(stride).ok();
    }

    let height = u64::from(a.height.unsigned_abs());
    let raster_size: Option<u64> = match a.compression {
        BI_RGB | BI_BITFIELDS | BI_ALPHABITFIELDS => {
            a.row_stride.map(|s| u64::from(s).saturating_mul(height))
        }
        BI_RLE8 | BI_RLE4 | BI_JPEG | BI_PNG => {
            if a.image_size > 0 {
                Some(u64::from(a.image_size))
            } else {
                a.issues.push(BmpIssue::new(
                    BmpIssueKind::RasterSizeUnknown,
                    format!(
                        "{} raster size is unavailable because biSizeImage is zero.",
                        a.compression_name()
                    ),
                ));
                None
            }
        }
        _ => {
            a.issues.push(BmpIssue::new(
                BmpIssueKind::UnsupportedCompression,
                format!("Unknown compression method {}.", a.compression),
            ));
            None
        }
    };

    let raster_end = raster_size
        .and_then(|size| (pixel_offset as u64).checked_add(size))
        .and_then(|end| usize::try_from(end).ok());
    a.raster_end = raster_end;

    if let Some(end) = raster_end {
        if end > data.len() {
            a.issues.push(BmpIssue::new(
                BmpIssueKind::RasterTruncated,
                format!(
                    "Raster ends at 0x{end:X}, but the file ends at 0x{:X} ({} bytes missing).",
                    data.len(),
                    end - data.len()
                ),
            ));
        } else if end >= metadata_end && data.len() > end {
            a.trailing = Some(TrailingRegion {
                offset: end,
                len: data.len() - end,
            });
        }
    }

    // Declared-size classification. A zero size is common in the wild and means
    // "unspecified"; it must not be reported as an appended payload by itself.
    if a.declared_file_size == 0 {
        a.issues.push(BmpIssue::new(
            BmpIssueKind::DeclaredSizeZero,
            "bfSize is zero (unspecified); using computed raster boundaries instead.",
        ));
    } else {
        let declared = a.declared_file_size as usize;
        if declared > data.len() {
            a.issues.push(BmpIssue::new(
                BmpIssueKind::DeclaredSizeLargerThanActual,
                format!(
                    "bfSize declares {} bytes but the file has {} (declared size is larger).",
                    a.declared_file_size,
                    data.len()
                ),
            ));
        } else if declared < data.len() {
            a.issues.push(BmpIssue::new(
                BmpIssueKind::DeclaredSizeSmallerThanActual,
                format!(
                    "bfSize declares {} bytes but the file has {} (declared size is smaller).",
                    a.declared_file_size,
                    data.len()
                ),
            ));
        }
        if declared < a.pixel_data_offset as usize {
            a.issues.push(BmpIssue::new(
                BmpIssueKind::DeclaredSizeBeforePixelData,
                "bfSize is smaller than bfOffBits (pixel data offset).",
            ));
        }
    }

    a.extra_rows = a.estimate_extra_rows(data);
    if let (Some(rows), Some(stride)) = (a.extra_rows, a.row_stride) {
        a.issues.push(BmpIssue::new(
            BmpIssueKind::TrailingMayBeRows,
            format!("Trailing region is {rows} rows of {stride} bytes; consider testing a larger height."),
        ));
    }

    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_bmp_and_truncated_input_without_panicking() {
        assert_eq!(analyse(b"").issues[0].kind, BmpIssueKind::InvalidSignature);
        assert_eq!(analyse(b"BM").issues[0].kind, BmpIssueKind::TruncatedHeader);
        assert_eq!(
            analyse(&[b'B', b'M', 0, 0]).issues[0].kind,
            BmpIssueKind::TruncatedHeader
        );
    }
}
