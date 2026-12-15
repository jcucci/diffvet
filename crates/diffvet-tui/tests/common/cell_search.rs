//! Cell-coordinate lookup helper shared by `diffvet-tui` color/highlight integration tests.

use ratatui::buffer::Buffer;

/// Finds the `(col, row)` cell coordinates where `needle` first appears in `buf`.
pub fn find_substring_cell_pos(buf: &Buffer, needle: &str) -> Option<(u16, u16)> {
    let area = buf.area;
    for y in 0..area.height {
        let mut row = String::with_capacity(usize::from(area.width));
        let mut col_starts = Vec::with_capacity(usize::from(area.width));
        for x in 0..area.width {
            col_starts.push((row.len(), x));
            row.push_str(buf[(x, y)].symbol());
        }
        if let Some(byte_idx) = row.find(needle) {
            if let Some(&(_, col)) = col_starts.iter().find(|&&(b, _)| b == byte_idx) {
                return Some((col, y));
            }
        }
    }
    None
}
