//! Synthetic BMP fixtures for the byte-level forensic parser.
//!
//! Every fixture is built in memory so the tests stay deterministic and do not
//! depend on encoder quirks.

use stegsolve_core::fileanalysis::bmp::{BmpIssueKind, BI_BITFIELDS, BI_RGB};
use stegsolve_core::fileanalysis::{analyse_bytes, FileFormat};

#[derive(Debug, Clone)]
struct BmpFixture {
    width: i32,
    height: i32,
    bpp: u16,
    compression: u32,
    dib_size: u32,
    palette_entries: usize,
    masks: Vec<u8>,
    gap: Vec<u8>,
    raster: Vec<u8>,
    declared_override: Option<u32>,
}

impl BmpFixture {
    fn rgb24(width: i32, height: i32) -> Self {
        let raster = raster_for(width, height, 24);
        Self {
            width,
            height,
            bpp: 24,
            compression: BI_RGB,
            dib_size: 40,
            palette_entries: 0,
            masks: Vec::new(),
            gap: Vec::new(),
            raster,
            declared_override: None,
        }
    }

    fn build(&self) -> Vec<u8> {
        let entry_size = if self.dib_size == 12 { 3 } else { 4 };
        let palette_len = self.palette_entries * entry_size;
        let pixel_offset =
            14 + self.dib_size as usize + self.masks.len() + palette_len + self.gap.len();
        let total = pixel_offset + self.raster.len();
        let declared = self.declared_override.unwrap_or(total as u32);

        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&declared.to_le_bytes());
        out.extend_from_slice(&[0, 0, 0, 0]);
        out.extend_from_slice(&(pixel_offset as u32).to_le_bytes());

        if self.dib_size == 12 {
            out.extend_from_slice(&12u32.to_le_bytes());
            out.extend_from_slice(&(self.width as u16).to_le_bytes());
            out.extend_from_slice(&(self.height as u16).to_le_bytes());
            out.extend_from_slice(&1u16.to_le_bytes());
            out.extend_from_slice(&self.bpp.to_le_bytes());
        } else {
            out.extend_from_slice(&self.dib_size.to_le_bytes());
            out.extend_from_slice(&self.width.to_le_bytes());
            out.extend_from_slice(&self.height.to_le_bytes());
            out.extend_from_slice(&1u16.to_le_bytes());
            out.extend_from_slice(&self.bpp.to_le_bytes());
            out.extend_from_slice(&self.compression.to_le_bytes());
            out.extend_from_slice(&(self.raster.len() as u32).to_le_bytes());
            out.extend_from_slice(&2835u32.to_le_bytes());
            out.extend_from_slice(&2835u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
            out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant
            out.resize(14 + self.dib_size as usize, 0);
        }

        out.extend_from_slice(&self.masks);
        out.resize(out.len() + palette_len, 0);
        out.extend_from_slice(&self.gap);
        out.extend_from_slice(&self.raster);
        out
    }
}

fn row_stride(width: i32, bpp: u16) -> usize {
    (((width as u64 * u64::from(bpp)).div_ceil(32)) * 4) as usize
}

fn raster_for(width: i32, height: i32, bpp: u16) -> Vec<u8> {
    let stride = row_stride(width, bpp);
    let rows = height.unsigned_abs() as usize;
    (0..stride * rows).map(|i| (i % 251) as u8).collect()
}

#[test]
fn valid_24bpp_bottom_up_has_no_trailing_data() {
    let data = BmpFixture::rgb24(2, 2).build();
    let report = analyse_bytes(&data);
    assert_eq!(report.format, FileFormat::Bmp);
    assert!(report.trailing.is_none());
    let bmp = report.bmp.expect("BMP analysis");
    assert_eq!(bmp.row_stride, Some(8));
    assert_eq!(bmp.raster_end, Some(data.len()));
    assert!(!bmp.top_down);
    assert!(bmp.issues.is_empty(), "unexpected issues: {:?}", bmp.issues);
}

#[test]
fn appended_payload_reports_exact_offset_and_length() {
    let mut fixture = BmpFixture::rgb24(2, 2);
    let payload = b"secret-payload";
    fixture.raster.extend_from_slice(payload);
    fixture.declared_override = Some(70); // the declared end is before the payload
    let data = fixture.build();

    let report = analyse_bytes(&data);
    let trailing = report.trailing.expect("trailing data");
    assert_eq!(trailing.offset, 14 + 40 + 16);
    assert_eq!(trailing.len, payload.len());
    assert_eq!(report.trailing_bytes(&data), payload);
    let bmp = report.bmp.expect("BMP analysis");
    assert!(bmp
        .issues
        .iter()
        .any(|i| i.kind == BmpIssueKind::DeclaredSizeSmallerThanActual));
}

#[test]
fn appended_recognizable_signature_is_preserved() {
    let mut fixture = BmpFixture::rgb24(2, 2);
    let signature = b"PK\x03\x04\x14\x00";
    fixture.raster.extend_from_slice(signature);
    let data = fixture.build();

    let trailing = analyse_bytes(&data).trailing.expect("trailing data");
    assert_eq!(
        &data[trailing.offset..trailing.offset + trailing.len],
        signature
    );
}

#[test]
fn declared_size_smaller_than_actual_is_classified() {
    let mut fixture = BmpFixture::rgb24(2, 2);
    fixture.declared_override = Some(60);
    let data = fixture.build();
    assert_eq!(data.len(), 70);

    let bmp = analyse_bytes(&data).bmp.expect("BMP analysis");
    assert!(bmp
        .issues
        .iter()
        .any(|i| i.kind == BmpIssueKind::DeclaredSizeSmallerThanActual));
    // The physical file ends exactly at the computed raster end; the mismatch is
    // in the header, not an appended payload.
    assert!(bmp.trailing.is_none());
}

#[test]
fn declared_size_larger_than_actual_is_classified() {
    let mut fixture = BmpFixture::rgb24(2, 2);
    fixture.declared_override = Some(4096);
    let data = fixture.build();

    let bmp = analyse_bytes(&data).bmp.expect("BMP analysis");
    assert!(bmp
        .issues
        .iter()
        .any(|i| i.kind == BmpIssueKind::DeclaredSizeLargerThanActual));
    assert!(bmp.trailing.is_none());
}

#[test]
fn truncated_raster_is_not_trailing_data() {
    let mut fixture = BmpFixture::rgb24(2, 2);
    fixture.raster.truncate(8); // one of two rows
    let data = fixture.build();

    let bmp = analyse_bytes(&data).bmp.expect("BMP analysis");
    assert!(bmp
        .issues
        .iter()
        .any(|i| i.kind == BmpIssueKind::RasterTruncated));
    assert!(bmp.trailing.is_none());
}

#[test]
fn row_padding_is_not_treated_as_payload() {
    // 3 px * 24 bpp = 9 bytes, padded to 12; 2 rows = 24 bytes.
    let data = BmpFixture::rgb24(3, 2).build();
    let bmp = analyse_bytes(&data).bmp.expect("BMP analysis");
    assert_eq!(bmp.row_stride, Some(12));
    assert_eq!(bmp.raster_end, Some(data.len()));
    assert!(bmp.trailing.is_none());
}

#[test]
fn top_down_image_uses_absolute_height() {
    let fixture = BmpFixture::rgb24(2, -2);
    assert_eq!(fixture.raster.len(), 16);
    let data = fixture.build();
    let bmp = analyse_bytes(&data).bmp.expect("BMP analysis");
    assert!(bmp.top_down);
    assert_eq!(bmp.raster_end, Some(data.len()));
    assert!(bmp.trailing.is_none());
}

#[test]
fn eight_bpp_palette_is_accounted_for() {
    let mut fixture = BmpFixture::rgb24(3, 2);
    fixture.bpp = 8;
    fixture.palette_entries = 256;
    fixture.raster = raster_for(3, 2, 8);
    let data = fixture.build();
    let bmp = analyse_bytes(&data).bmp.expect("BMP analysis");
    assert_eq!(bmp.palette_entries, 256);
    assert_eq!(bmp.row_stride, Some(4));
    assert_eq!(bmp.color_table_start, 54);
    assert_eq!(bmp.metadata_end, 54 + 1024);
    assert_eq!(bmp.raster_end, Some(data.len()));
    assert!(bmp.trailing.is_none());
}

#[test]
fn one_bpp_palette_is_accounted_for() {
    let mut fixture = BmpFixture::rgb24(8, 1);
    fixture.bpp = 1;
    fixture.palette_entries = 2;
    fixture.raster = raster_for(8, 1, 1);
    let data = fixture.build();
    let bmp = analyse_bytes(&data).bmp.expect("BMP analysis");
    assert_eq!(bmp.palette_entries, 2);
    assert_eq!(bmp.row_stride, Some(4));
    assert_eq!(bmp.raster_end, Some(data.len()));
    assert!(bmp.trailing.is_none());
}

#[test]
fn four_bpp_palette_is_accounted_for() {
    let mut fixture = BmpFixture::rgb24(2, 1);
    fixture.bpp = 4;
    fixture.palette_entries = 16;
    fixture.raster = raster_for(2, 1, 4);
    let data = fixture.build();
    let bmp = analyse_bytes(&data).bmp.expect("BMP analysis");
    assert_eq!(bmp.palette_entries, 16);
    assert_eq!(bmp.row_stride, Some(4));
    assert_eq!(bmp.raster_end, Some(data.len()));
    assert!(bmp.trailing.is_none());
}

#[test]
fn core_header_uses_three_byte_palette_entries() {
    let mut fixture = BmpFixture::rgb24(2, 1);
    fixture.dib_size = 12;
    fixture.bpp = 8;
    fixture.palette_entries = 256;
    fixture.raster = raster_for(2, 1, 8);
    let data = fixture.build();
    let bmp = analyse_bytes(&data).bmp.expect("BMP analysis");
    assert_eq!(bmp.dib_header_size, 12);
    assert_eq!(bmp.palette_entry_size, 3);
    assert_eq!(bmp.color_table_start, 26);
    assert_eq!(bmp.metadata_end, 26 + 256 * 3);
    assert_eq!(bmp.raster_end, Some(data.len()));
    assert!(bmp.trailing.is_none());
}

#[test]
fn extended_v5_header_is_not_trailing_data() {
    let mut fixture = BmpFixture::rgb24(2, 2);
    fixture.dib_size = 124;
    let data = fixture.build();
    let bmp = analyse_bytes(&data).bmp.expect("BMP analysis");
    assert_eq!(bmp.dib_header_size, 124);
    assert_eq!(bmp.metadata_end, 14 + 124);
    assert_eq!(bmp.raster_end, Some(data.len()));
    assert!(bmp.trailing.is_none());
}

#[test]
fn bitfields_masks_are_part_of_metadata() {
    let mut fixture = BmpFixture::rgb24(2, 2);
    fixture.bpp = 32;
    fixture.compression = BI_BITFIELDS;
    fixture.masks = vec![0u8; 12];
    fixture.raster = raster_for(2, 2, 32);
    let data = fixture.build();
    let bmp = analyse_bytes(&data).bmp.expect("BMP analysis");
    assert_eq!(bmp.metadata_end, 54 + 12);
    assert!(bmp.metadata_gap.is_none());
    assert_eq!(bmp.raster_end, Some(data.len()));
    assert!(bmp.trailing.is_none());
}

#[test]
fn zero_declared_size_uses_computed_boundaries() {
    let mut fixture = BmpFixture::rgb24(2, 2);
    fixture.declared_override = Some(0);
    let data = fixture.build();
    let bmp = analyse_bytes(&data).bmp.expect("BMP analysis");
    assert!(bmp
        .issues
        .iter()
        .any(|i| i.kind == BmpIssueKind::DeclaredSizeZero));
    assert!(bmp.trailing.is_none());
}

#[test]
fn gap_between_metadata_and_pixels_is_reported_separately() {
    let mut fixture = BmpFixture::rgb24(2, 2);
    fixture.gap = b"\xDE\xAD\xBE\xEF".to_vec();
    let data = fixture.build();
    let bmp = analyse_bytes(&data).bmp.expect("BMP analysis");
    let gap = bmp.metadata_gap.expect("metadata gap");
    assert_eq!(gap.offset, 54);
    assert_eq!(gap.len, 4);
    assert!(bmp.trailing.is_none());
}

#[test]
fn core_header_is_supported() {
    let mut fixture = BmpFixture::rgb24(2, 2);
    fixture.dib_size = 12;
    let data = fixture.build();
    let bmp = analyse_bytes(&data).bmp.expect("BMP analysis");
    assert_eq!(bmp.dib_header_size, 12);
    assert_eq!(bmp.width, 2);
    assert_eq!(bmp.height, 2);
    assert!(bmp.trailing.is_none());
}

#[test]
fn malformed_and_truncated_inputs_never_panic() {
    for data in [
        &b""[..],
        b"BM",
        b"BM\x00\x00\x00\x00\x00\x00\x00\x00\x36\x00\x00\x00",
        &[0u8; 200],
    ] {
        let report = analyse_bytes(data);
        if data.starts_with(b"BM") {
            assert_eq!(report.format, FileFormat::Bmp);
        }
        let _ = report.text();
    }
}

#[test]
fn recovery_rejects_encoded_or_ambiguous_layouts() {
    use stegsolve_core::recovery::{inspect, recover};
    for (bpp, compression, planes) in [
        (8, 1, 1u16),
        (32, BI_BITFIELDS, 1),
        (24, BI_RGB, 2),
        (16, BI_RGB, 1),
    ] {
        let mut fixture = BmpFixture::rgb24(1, 1);
        fixture.bpp = bpp;
        fixture.compression = compression;
        if bpp == 8 {
            fixture.palette_entries = 256;
        }
        if compression == BI_BITFIELDS {
            fixture.masks = vec![0; 12];
        }
        let mut data = fixture.build();
        data[26..28].copy_from_slice(&planes.to_le_bytes());
        let info = inspect(&data).unwrap();
        assert!(!info.supported && !info.suspicious && !info.can_search);
        assert!(recover(&data, 1, 1, false).is_err());
    }
}

#[test]
fn recovery_uses_core_palette_and_rejects_out_of_range_indices() {
    use stegsolve_core::recovery::recover;
    let mut fixture = BmpFixture::rgb24(1, 1);
    fixture.dib_size = 12;
    fixture.bpp = 8;
    fixture.palette_entries = 256;
    fixture.raster = vec![1, 0, 0, 0];
    let mut data = fixture.build();
    data[29..32].copy_from_slice(&[11, 22, 33]);
    let bmp = analyse_bytes(&data).bmp.unwrap();
    assert_eq!(
        (bmp.color_table_start, bmp.metadata_end),
        (26, 26 + 256 * 3)
    );
    assert_eq!(
        recover(&data, 1, 1, false).unwrap().0.get_pixel(0, 0).0,
        [33, 22, 11, 255]
    );
    fixture.dib_size = 40;
    fixture.palette_entries = 1;
    let mut data = fixture.build();
    data[46..50].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(analyse_bytes(&data).bmp.unwrap().metadata_end, 58);
    assert!(recover(&data, 1, 1, false)
        .unwrap_err()
        .contains("palette index"));
    data.truncate(57);
    assert!(recover(&data, 1, 1, false).is_err());
}

#[test]
fn recovery_ignores_bi_rgb_reserved_byte() {
    let mut fixture = BmpFixture::rgb24(1, 1);
    fixture.bpp = 32;
    fixture.raster = vec![1, 2, 3, 0];
    let (img, _) = stegsolve_core::recovery::recover(&fixture.build(), 1, 1, false).unwrap();
    assert_eq!(img.get_pixel(0, 0).0, [3, 2, 1, 255]);
}

#[test]
fn height_suggestion_needs_aligned_and_corroborated_rows() {
    for (bytes, included, expected) in [(9, true, None), (8, false, None), (8, true, Some(3))] {
        let mut fixture = BmpFixture::rgb24(2, 2);
        let mut data = if included {
            fixture.raster.extend(vec![1; bytes]);
            fixture.build()
        } else {
            let mut data = fixture.build();
            data.extend(vec![1; bytes]);
            data
        };
        let report = analyse_bytes(&data);
        assert_eq!(
            report.trailing.unwrap(),
            stegsolve_core::fileanalysis::TrailingRegion {
                offset: 70,
                len: bytes
            }
        );
        let recovery = report.recovery.as_ref().unwrap();
        assert_eq!(recovery.estimated_height, expected);
        assert_eq!(recovery.suspicious, expected.is_some());
        assert_eq!(
            report.text().contains("Geometry Recovery"),
            expected.is_some()
        );
        data.truncate(70);
        assert!(!analyse_bytes(&data).recovery.unwrap().suspicious);
    }
}

#[test]
fn patterned_rows_survive_rewritten_bmp_sizes() {
    // All three size fields describe the visible part. The hidden strip
    // contains repeated strokes separated from the image by blank rows.
    let mut data = BmpFixture::rgb24(500, 332).build();
    let offset = data.len();
    assert_eq!(offset, 498_054);
    for y in 0..45 {
        for x in 0..500 {
            let ink = (12..33).contains(&y) && x % 20 < 5;
            data.extend_from_slice(if ink { &[255; 3] } else { &[30, 20, 10] });
        }
    }
    let report = analyse_bytes(&data);
    assert_eq!(
        report.trailing.unwrap(),
        stegsolve_core::fileanalysis::TrailingRegion {
            offset,
            len: 67_500
        }
    );
    let bmp = report.bmp.as_ref().unwrap();
    assert_eq!(bmp.declared_file_size as usize, offset);
    assert_eq!(bmp.image_size, 498_000);
    assert_eq!(bmp.extra_rows, Some(45));
    let info = report.recovery.as_ref().unwrap();
    assert!(info.suspicious);
    assert_eq!(info.estimated_height, Some(377));
    assert_eq!(
        stegsolve_core::recovery::inspect(&data)
            .unwrap()
            .estimated_height,
        Some(377)
    );
    assert!(report.text().contains("Geometry Recovery"));
    assert!(report.lines_zh.iter().any(|line| line.contains("几何恢复")));
    let (image, _) = stegsolve_core::recovery::recover(&data, 500, 377, false).unwrap();
    assert_eq!(image.get_pixel(0, 12).0, [255; 4]);
    assert_eq!(image.get_pixel(5, 12).0, [10, 20, 30, 255]);

    data.pop();
    let partial = analyse_bytes(&data);
    assert_eq!(partial.trailing.unwrap().len, 67_499);
    assert!(!partial.recovery.unwrap().suspicious);
}

#[test]
fn aligned_fill_and_unrelated_bytes_are_still_exportable_without_auto_preview() {
    let mut data = BmpFixture::rgb24(32, 2).build();
    let offset = data.len();
    for tail in [
        vec![0; 96 * 10],
        (0..96 * 10)
            .map(|i| if i % 96 == 0 { (i / 96) as u8 } else { 0 })
            .collect(),
        (0..96 * 10).map(|i| (i % 251) as u8).collect(),
    ] {
        data.truncate(offset);
        data.extend_from_slice(&tail);
        let report = analyse_bytes(&data);
        assert_eq!(report.trailing_bytes(&data), tail);
        assert!(!report.text().contains("Geometry Recovery"));
        assert_eq!(report.recovery.unwrap().estimated_height, None);
    }
}
