//! Presentation helpers over `stegsolve_core::fileanalysis`.
//!
//! Parsing lives in the core crate; this module only turns structured findings into
//! widgets-friendly strings (and never re-parses the file).

pub use stegsolve_core::fileanalysis::TrailingRegion;

/// One-line hex preview of a trailing region (kept compact in the analysis tab).
pub fn preview_trailing_short(data: &[u8], region: TrailingRegion, max: usize) -> String {
    let start = region.offset.min(data.len());
    let len = region.len.min(max).min(data.len().saturating_sub(start));
    if len == 0 {
        return String::new();
    }
    let mut out = String::new();
    for &byte in &data[start..start + len] {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&format!("{byte:02X}"));
    }
    if region.len > len {
        out.push_str(" …");
    }
    out
}
