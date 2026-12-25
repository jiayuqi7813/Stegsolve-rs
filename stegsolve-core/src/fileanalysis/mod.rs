//! File-format analysis shared by the GUI and the MCP server.
//!
//! Parsing works on the original byte stream. Findings are structured so the UI can
//! offer carving/preview without re-parsing, and so tests can assert offsets.

pub mod bmp;

use crc32fast::Hasher;
use std::path::Path;

/// Language used for human-readable report lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportLanguage {
    English,
    Chinese,
}

/// Bilingual report buffer.
pub(crate) struct Report {
    pub en: Vec<String>,
    pub zh: Vec<String>,
}

impl Report {
    fn new() -> Self {
        Self {
            en: Vec::new(),
            zh: Vec::new(),
        }
    }

    fn both(&mut self, en: impl Into<String>, zh: impl Into<String>) {
        self.en.push(en.into());
        self.zh.push(zh.into());
    }

    fn same(&mut self, text: impl Into<String>) {
        let text = text.into();
        self.en.push(text.clone());
        self.zh.push(text);
    }
}

/// A region of the file outside the format's logical end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrailingRegion {
    pub offset: usize,
    pub len: usize,
}

/// Detected container format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileFormat {
    Bmp,
    Png,
    Gif,
    Jpeg,
    Unknown,
}

impl FileFormat {
    pub fn name(self) -> &'static str {
        match self {
            FileFormat::Bmp => "BMP",
            FileFormat::Png => "PNG",
            FileFormat::Gif => "GIF",
            FileFormat::Jpeg => "JPEG",
            FileFormat::Unknown => "unknown",
        }
    }
}

/// Complete analysis result.
#[derive(Debug, Clone)]
pub struct FileReport {
    pub format: FileFormat,
    pub file_name: String,
    pub file_size: usize,
    /// Display-ready English report lines.
    pub lines: Vec<String>,
    /// Display-ready Chinese report lines.
    pub lines_zh: Vec<String>,
    /// Structured BMP analysis, when the input is BMP.
    pub bmp: Option<bmp::BmpAnalysis>,
    pub recovery: Option<crate::recovery::RecoveryInfo>,
    /// Bytes after the format's logical end (after pixels/IEND/trailer/EOI).
    pub trailing: Option<TrailingRegion>,
}

impl FileReport {
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    pub fn lines_for(&self, lang: ReportLanguage) -> &[String] {
        match lang {
            ReportLanguage::English => &self.lines,
            ReportLanguage::Chinese => &self.lines_zh,
        }
    }

    pub fn text_for(&self, lang: ReportLanguage) -> String {
        self.lines_for(lang).join("\n")
    }

    /// Slice the exact trailing payload from the original bytes.
    pub fn trailing_bytes<'a>(&self, data: &'a [u8]) -> &'a [u8] {
        match self.trailing {
            Some(t) => data
                .get(t.offset..t.offset.saturating_add(t.len))
                .unwrap_or(&[]),
            None => &[],
        }
    }
}

/// Read and analyse a file.
pub fn analyse_file(path: impl AsRef<Path>) -> Result<FileReport, String> {
    let path = path.as_ref();
    let data = std::fs::read(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    Ok(analyse_bytes_with_name(&data, &name))
}

/// Analyse bytes without touching the filesystem (used by tests and workers).
pub fn analyse_bytes(data: &[u8]) -> FileReport {
    analyse_bytes_with_name(data, "<memory>")
}

/// Analyse bytes and attach a display name.
pub fn analyse_bytes_with_name(data: &[u8], name: &str) -> FileReport {
    let mut report = Report::new();
    report.both("File format report", "文件格式报告");
    report.both(format!("File: {name}"), format!("文件: {name}"));
    report.both(
        format!("Size: {} bytes (0x{:X})", data.len(), data.len()),
        format!("大小: {} 字节 (0x{:X})", data.len(), data.len()),
    );

    let mut bmp_analysis = None;
    let mut trailing = None;
    let format;

    if data.starts_with(b"BM") {
        format = FileFormat::Bmp;
        let bmp = bmp::analyse(data);
        trailing = bmp.trailing;
        bmp.report_lines(data, &mut report);
        bmp_analysis = Some(bmp);
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        format = FileFormat::Png;
        trailing = analyse_png(data, &mut report);
    } else if data.len() >= 6 && data.starts_with(b"GIF8") {
        format = FileFormat::Gif;
        trailing = analyse_gif(data, &mut report);
    } else if data.starts_with(&[0xFF, 0xD8]) {
        format = FileFormat::Jpeg;
        trailing = analyse_jpeg(data, &mut report);
    } else {
        format = FileFormat::Unknown;
        report.both(
            "Format: unknown (no matching signature).",
            "格式: 未知（没有匹配的文件签名）。",
        );
    }

    if format != FileFormat::Bmp {
        match trailing {
            Some(t) => {
                report.both(
                    format!(
                        "Extra data after the logical end: {} bytes at offset 0x{:X}.",
                        t.len, t.offset
                    ),
                    format!(
                        "逻辑结束之后存在附加数据: {} 字节，偏移 0x{:X}。",
                        t.len, t.offset
                    ),
                );
                report.both(
                    "Export the trailing data for separate analysis.",
                    "可导出附加数据进行单独分析。",
                );
            }
            None => report.both(
                "No data after the logical end.",
                "逻辑结束之后没有附加数据。",
            ),
        }
    }

    let recovery = match &bmp_analysis {
        Some(bmp) => crate::recovery::inspect_bmp(bmp),
        None => crate::recovery::inspect(data),
    };
    if let Some(info) = &recovery {
        let (en, zh) = info.report_lines();
        report.en.extend(en);
        report.zh.extend(zh);
    }
    FileReport {
        recovery,
        format,
        file_name: name.to_string(),
        file_size: data.len(),
        lines: report.en,
        lines_zh: report.zh,
        bmp: bmp_analysis,
        trailing,
    }
}

fn read_u16_le(data: &[u8], offset: usize) -> Option<u16> {
    let b = data.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32_be(data: &[u8], offset: usize) -> Option<u32> {
    let b = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_u16_be(data: &[u8], offset: usize) -> Option<u16> {
    let b = data.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

/// Hex + ASCII dump with a base offset. `max` limits displayed payload bytes.
pub(crate) fn hex_dump(
    report: &mut Report,
    data: &[u8],
    from: usize,
    requested_len: usize,
    max: usize,
) {
    let start = from.min(data.len());
    let shown = requested_len.min(max).min(data.len().saturating_sub(start));
    if shown == 0 {
        return;
    }
    report.both(
        format!("Hex dump (offset 0x{start:X}, showing {shown} of {requested_len} bytes):"),
        format!("十六进制转储（偏移 0x{start:X}，显示 {shown}/{requested_len} 字节）:"),
    );
    let end = start.saturating_add(shown);
    for line_start in (start..end).step_by(16) {
        let line_end = (line_start + 16).min(end);
        let mut hex = String::new();
        let mut ascii = String::new();
        for (i, &byte) in data[line_start..line_end].iter().enumerate() {
            if i == 8 {
                hex.push(' ');
            }
            hex.push_str(&format!("{byte:02X} "));
            ascii.push(if (0x20..=0x7E).contains(&byte) {
                byte as char
            } else {
                '.'
            });
            if i == 7 {
                ascii.push(' ');
            }
        }
        report.same(format!("{line_start:08X}  {hex:<49} |{ascii}|"));
    }
}

// ───────────────────────── PNG ─────────────────────────

fn analyse_png(data: &[u8], report: &mut Report) -> Option<TrailingRegion> {
    if data.len() < 8 || !data.starts_with(b"\x89PNG\r\n\x1a\n") {
        report.both("Invalid PNG signature.", "无效的 PNG 文件签名。");
        return None;
    }
    report.both("PNG signature: valid", "PNG 签名: 有效");

    let mut pos = 8usize;
    let mut logical_end = data.len();
    let mut is_apng = false;
    let mut total_frames = 0u32;
    let mut idat_count = 0usize;
    let mut fdat_count = 0usize;
    let mut chunk_count = 0usize;
    const MAX_CHUNK_DETAIL: usize = 50;

    while pos < data.len() {
        if pos.checked_add(12).is_none_or(|end| end > data.len()) {
            report.both(
                format!("Premature end of file at offset 0x{pos:X}: chunk header is incomplete."),
                format!("文件在偏移 0x{pos:X} 处提前结束: chunk 头不完整。"),
            );
            break;
        }
        let Some(length) = read_u32_be(data, pos).map(|v| v as usize) else {
            break;
        };
        let Some(chunk_end) = pos
            .checked_add(12)
            .and_then(|v| v.checked_add(length))
            .filter(|&end| end <= data.len())
        else {
            report.both(
                format!("Chunk at 0x{pos:X} declares {length} data bytes, which exceeds the file."),
                format!("偏移 0x{pos:X} 的 chunk 声明 {length} 字节数据，超出文件范围。"),
            );
            break;
        };
        let chunk_type = &data[pos + 4..pos + 8];
        let chunk_name = std::str::from_utf8(chunk_type).unwrap_or("????");
        chunk_count += 1;
        let detail = chunk_count <= MAX_CHUNK_DETAIL
            || matches!(
                chunk_name,
                "IHDR" | "acTL" | "fcTL" | "IEND" | "PLTE" | "tRNS"
            );

        if detail {
            report.both(
                format!("Chunk {chunk_name} at 0x{pos:X}: {length} bytes"),
                format!("Chunk {chunk_name} @ 0x{pos:X}: {length} 字节"),
            );
            if length < 1024 * 1024 {
                let mut hasher = Hasher::new();
                hasher.update(&data[pos + 4..pos + 8 + length]);
                let calculated = hasher.finalize();
                let stored = read_u32_be(data, pos + 8 + length).unwrap_or(0);
                if calculated != stored {
                    report.both(
                        format!(
                            "  WARNING: CRC32 mismatch (stored {stored:08X}, calculated {calculated:08X})."
                        ),
                        format!(
                            "  警告: CRC32 不匹配（存储 {stored:08X}，计算 {calculated:08X}）。"
                        ),
                    );
                }
            }
        }

        match chunk_name {
            "IHDR" => {
                if length >= 13 {
                    let width = read_u32_be(data, pos + 8).unwrap_or(0);
                    let height = read_u32_be(data, pos + 12).unwrap_or(0);
                    let bit_depth = data[pos + 16];
                    let color_type = data[pos + 17];
                    let interlace = data[pos + 20];
                    report.both(
                        format!("  IHDR: {width}x{height}, {bit_depth} bits/sample"),
                        format!("  IHDR: {width}x{height}，{bit_depth} 位/样本"),
                    );
                    report.both(
                        format!(
                            "  Color type: {} ({})",
                            color_type,
                            png_color_type_name(color_type)
                        ),
                        format!(
                            "  颜色类型: {} ({})",
                            color_type,
                            png_color_type_name_zh(color_type)
                        ),
                    );
                    let (interlace_en, interlace_zh) = match interlace {
                        0 => ("none", "无"),
                        1 => ("Adam7", "Adam7"),
                        _ => ("unknown", "未知"),
                    };
                    report.both(
                        format!("  Interlace: {interlace_en}"),
                        format!("  隔行: {interlace_zh}"),
                    );
                } else {
                    report.both(
                        "  WARNING: IHDR is shorter than 13 bytes.",
                        "  警告: IHDR 长度小于 13 字节。",
                    );
                }
            }
            "acTL" => {
                is_apng = true;
                if length >= 8 {
                    total_frames = read_u32_be(data, pos + 8).unwrap_or(0);
                    let plays = read_u32_be(data, pos + 12).unwrap_or(0);
                    report.both(
                        format!(
                            "  APNG animation: {total_frames} frames, {plays} plays (0 = infinite)."
                        ),
                        format!(
                            "  APNG 动画: {total_frames} 帧，播放 {plays} 次（0 = 无限循环）。"
                        ),
                    );
                }
            }
            "fcTL" => {
                if length >= 26 {
                    report.both(
                        format!(
                            "  APNG frame: sequence={}, size={}x{}, delay={}/{} s",
                            read_u32_be(data, pos + 8).unwrap_or(0),
                            read_u32_be(data, pos + 12).unwrap_or(0),
                            read_u32_be(data, pos + 16).unwrap_or(0),
                            read_u16_be(data, pos + 28).unwrap_or(0),
                            read_u16_be(data, pos + 30).unwrap_or(0)
                        ),
                        format!(
                            "  APNG 帧: 序号={}，尺寸={}x{}，延迟={}/{} 秒",
                            read_u32_be(data, pos + 8).unwrap_or(0),
                            read_u32_be(data, pos + 12).unwrap_or(0),
                            read_u32_be(data, pos + 16).unwrap_or(0),
                            read_u16_be(data, pos + 28).unwrap_or(0),
                            read_u16_be(data, pos + 30).unwrap_or(0)
                        ),
                    );
                }
            }
            "IDAT" => idat_count += 1,
            "fdAT" => {
                fdat_count += 1;
                if detail && length >= 4 {
                    report.both(
                        format!(
                            "  APNG frame data sequence: {}",
                            read_u32_be(data, pos + 8).unwrap_or(0)
                        ),
                        format!(
                            "  APNG 帧数据序号: {}",
                            read_u32_be(data, pos + 8).unwrap_or(0)
                        ),
                    );
                }
            }
            "IEND" => {
                logical_end = chunk_end;
                report.both(
                    "IEND: logical end of PNG stream.",
                    "IEND: PNG 数据流的逻辑结束。",
                );
                break;
            }
            _ => {}
        }
        pos = chunk_end;
    }

    report.both("PNG statistics", "PNG 统计");
    report.both(
        format!(
            "  {} chunk(s), {idat_count} IDAT, {fdat_count} fdAT",
            chunk_count
        ),
        format!("  {chunk_count} 个 chunk，{idat_count} 个 IDAT，{fdat_count} 个 fdAT"),
    );
    if is_apng {
        report.both(
            format!("  APNG with {total_frames} declared frame(s)."),
            format!("  APNG 声明 {total_frames} 帧。"),
        );
    }
    if chunk_count > MAX_CHUNK_DETAIL {
        report.both(
            format!("  Only the first {MAX_CHUNK_DETAIL} chunks and key chunks are detailed."),
            format!("  仅显示前 {MAX_CHUNK_DETAIL} 个 chunk 和关键 chunk 的详细信息。"),
        );
    }
    if logical_end < data.len() {
        Some(TrailingRegion {
            offset: logical_end,
            len: data.len() - logical_end,
        })
    } else {
        None
    }
}

fn png_color_type_name(color_type: u8) -> &'static str {
    match color_type {
        0 => "grayscale",
        2 => "RGB",
        3 => "indexed",
        4 => "grayscale + alpha",
        6 => "RGBA",
        _ => "unknown",
    }
}

fn png_color_type_name_zh(color_type: u8) -> &'static str {
    match color_type {
        0 => "灰度",
        2 => "RGB",
        3 => "索引调色板",
        4 => "灰度 + Alpha",
        6 => "RGBA",
        _ => "未知",
    }
}

// ───────────────────────── GIF ─────────────────────────

fn analyse_gif(data: &[u8], report: &mut Report) -> Option<TrailingRegion> {
    if data.len() < 13 {
        report.both(
            "GIF file is too short for its header.",
            "GIF 文件过短，无法容纳文件头。",
        );
        return None;
    }
    let version = std::str::from_utf8(&data[3..6]).unwrap_or("???");
    let width = read_u16_le(data, 6).unwrap_or(0);
    let height = read_u16_le(data, 8).unwrap_or(0);
    let flags = data[10];
    let gct = (flags & 0x80) != 0;
    let gct_size = if gct {
        1usize << ((flags & 0x07) + 1)
    } else {
        0
    };
    report.both(
        format!("GIF version: {version}"),
        format!("GIF 版本: {version}"),
    );
    report.both(
        format!("Canvas: {width}x{height}"),
        format!("画布: {width}x{height}"),
    );
    report.both(
        format!(
            "Global color table: {} ({} entries)",
            if gct { "yes" } else { "no" },
            gct_size
        ),
        format!(
            "全局颜色表: {}（{} 项）",
            if gct { "有" } else { "无" },
            gct_size
        ),
    );

    let mut pos = 13usize;
    pos = pos.saturating_add(gct_size * 3);
    let mut logical_end = data.len();
    let mut images = 0usize;
    let mut extensions = 0usize;

    while pos < data.len() {
        match data[pos] {
            0x3B => {
                logical_end = pos + 1;
                report.both(
                    "GIF trailer found: logical end of stream.",
                    "找到 GIF 结束符: 数据流逻辑结束。",
                );
                break;
            }
            0x2C => {
                images += 1;
                if pos + 10 > data.len() {
                    report.both(
                        format!("Truncated image descriptor at 0x{pos:X}."),
                        format!("偏移 0x{pos:X} 的图像描述符被截断。"),
                    );
                    break;
                }
                let left = read_u16_le(data, pos + 1).unwrap_or(0);
                let top = read_u16_le(data, pos + 3).unwrap_or(0);
                let w = read_u16_le(data, pos + 5).unwrap_or(0);
                let h = read_u16_le(data, pos + 7).unwrap_or(0);
                let flags = data[pos + 9];
                let lct_size = if flags & 0x80 != 0 {
                    1usize << ((flags & 0x07) + 1)
                } else {
                    0
                };
                report.both(
                    format!(
                        "Image descriptor at 0x{pos:X}: {w}x{h} at ({left},{top}), local color table {lct_size}"
                    ),
                    format!(
                        "图像描述符 @ 0x{pos:X}: {w}x{h}，位置 ({left},{top})，局部颜色表 {lct_size} 项"
                    ),
                );
                pos += 10;
                pos = pos.saturating_add(lct_size * 3);
                pos = pos.saturating_add(1);
                pos = skip_sub_blocks(data, pos);
            }
            0x21 => {
                extensions += 1;
                if pos + 2 > data.len() {
                    break;
                }
                let label = data[pos + 1];
                let (name_en, name_zh) = match label {
                    0xF9 => ("graphic control", "图形控制"),
                    0xFE => ("comment", "注释"),
                    0x01 => ("plain text", "纯文本"),
                    0xFF => ("application", "应用程序"),
                    _ => ("unknown", "未知"),
                };
                report.both(
                    format!("Extension 0x{label:02X} ({name_en}) at 0x{pos:X}."),
                    format!("扩展块 0x{label:02X}（{name_zh}）@ 0x{pos:X}。"),
                );
                pos = skip_sub_blocks(data, pos + 2);
            }
            _ => {
                report.both(
                    format!(
                        "Unexpected byte 0x{:02X} at 0x{pos:X}; stopping GIF block scan.",
                        data[pos]
                    ),
                    format!(
                        "偏移 0x{pos:X} 出现意外字节 0x{:02X}，停止扫描 GIF 块。",
                        data[pos]
                    ),
                );
                break;
            }
        }
    }

    report.both(
        format!("GIF blocks: {images} image(s), {extensions} extension(s)."),
        format!("GIF 块: {images} 个图像，{extensions} 个扩展。"),
    );
    if logical_end < data.len() {
        Some(TrailingRegion {
            offset: logical_end,
            len: data.len() - logical_end,
        })
    } else {
        None
    }
}

/// Skip GIF data sub-blocks (size byte + payload, repeated until a zero size).
fn skip_sub_blocks(data: &[u8], mut pos: usize) -> usize {
    while let Some(&size) = data.get(pos) {
        pos = pos.saturating_add(1);
        if size == 0 {
            return pos;
        }
        pos = pos.saturating_add(size as usize);
    }
    pos.min(data.len())
}

// ───────────────────────── JPEG ─────────────────────────

fn analyse_jpeg(data: &[u8], report: &mut Report) -> Option<TrailingRegion> {
    if !data.starts_with(&[0xFF, 0xD8]) {
        report.both("Invalid JPEG SOI.", "无效的 JPEG SOI。");
        return None;
    }
    report.both("JPEG SOI found.", "找到 JPEG SOI。");
    let mut pos = 2usize;
    let mut logical_end = data.len();
    let mut saw_scan = false;

    while pos + 1 < data.len() {
        if data[pos] != 0xFF {
            report.both(
                format!("Unexpected non-marker byte at 0x{pos:X}; stopping JPEG scan."),
                format!("偏移 0x{pos:X} 出现非标记字节，停止扫描 JPEG。"),
            );
            break;
        }
        while pos < data.len() && data[pos] == 0xFF {
            pos += 1;
        }
        let Some(&marker) = data.get(pos) else {
            break;
        };
        pos += 1;
        match marker {
            0xD9 => {
                logical_end = pos;
                report.both(
                    "JPEG EOI found: logical end of stream.",
                    "找到 JPEG EOI: 数据流逻辑结束。",
                );
                break;
            }
            0xD8 | 0x01 | 0xD0..=0xD7 => continue,
            _ => {}
        }
        let Some(seg_len) = read_u16_be(data, pos).map(|v| v as usize) else {
            break;
        };
        if seg_len < 2 {
            report.both(
                format!("Invalid JPEG segment length {seg_len} at 0x{pos:X}."),
                format!("偏移 0x{pos:X} 的 JPEG 段长度 {seg_len} 无效。"),
            );
            break;
        }
        let Some(seg_end) = pos.checked_add(seg_len).filter(|&e| e <= data.len()) else {
            report.both(
                format!("JPEG segment at 0x{pos:X} runs past the end of the file."),
                format!("偏移 0x{pos:X} 的 JPEG 段超出文件末尾。"),
            );
            break;
        };
        match marker {
            0xDA => {
                saw_scan = true;
                report.both(
                    format!("Start of scan at 0x{pos:X}; header {seg_len} bytes."),
                    format!("扫描开始 @ 0x{pos:X}，段头 {seg_len} 字节。"),
                );
                let mut p = seg_end;
                while p + 1 < data.len() {
                    if data[p] == 0xFF {
                        let next = data[p + 1];
                        if next != 0x00 && !(0xD0..=0xD7).contains(&next) {
                            break;
                        }
                        p += 2;
                    } else {
                        p += 1;
                    }
                }
                pos = p;
            }
            m if (0xC0..=0xC3).contains(&m) || (0xC5..=0xC7).contains(&m) => {
                let height = read_u16_be(data, pos + 3).unwrap_or(0);
                let width = read_u16_be(data, pos + 5).unwrap_or(0);
                let precision = data.get(pos + 2).copied().unwrap_or(0);
                report.both(
                    format!(
                        "Start of frame (marker 0x{m:02X}): {width}x{height}, precision {precision}."
                    ),
                    format!(
                        "帧开始（标记 0x{m:02X}）: {width}x{height}，精度 {precision} 位。"
                    ),
                );
                pos = seg_end;
            }
            _ => pos = seg_end,
        }
    }

    if !saw_scan {
        report.both("No start-of-scan segment found.", "未找到扫描开始段。");
    }
    if logical_end > data.len() {
        logical_end = data.len();
    }
    if logical_end < data.len() {
        Some(TrailingRegion {
            offset: logical_end,
            len: data.len() - logical_end,
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_format_never_panics() {
        let r = analyse_bytes(b"not an image");
        assert_eq!(r.format, FileFormat::Unknown);
        assert!(r.trailing.is_none());
    }

    #[test]
    fn png_reports_sample_depth_and_crc_mismatch() {
        // Minimal PNG: signature + IHDR(13) + IEND, with deliberately bad CRC.
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&1u32.to_be_bytes());
        png.extend_from_slice(&1u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]);
        png.extend_from_slice(&0u32.to_be_bytes());
        png.extend_from_slice(&0u32.to_be_bytes());
        png.extend_from_slice(b"IEND");
        png.extend_from_slice(&0u32.to_be_bytes());
        let r = analyse_bytes(&png);
        assert!(r.lines.iter().any(|l| l.contains("8 bits/sample")));
        assert!(r.lines_zh.iter().any(|l| l.contains("8 位/样本")));
        assert!(r.lines.iter().any(|l| l.contains("CRC32 mismatch")));
        assert!(r.lines_zh.iter().any(|l| l.contains("CRC32 不匹配")));
    }
}
