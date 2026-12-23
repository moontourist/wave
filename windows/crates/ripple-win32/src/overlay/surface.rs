//! A reusable top-down 32-bit bitmap for one visible layered window.

use std::ptr::NonNull;

use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GdiFlush, HBITMAP, HDC, HGDIOBJ, SelectObject,
};

use super::{Look, paint_rows};

type Pixel = [u8; 4];

/// Bound the extra space kept for growth. Large windows still draw at their exact size.
fn capacity(width: u32, height: u32) -> Option<(u32, u32)> {
    let area = |w, h| u64::from(w) * u64::from(h);
    if width == 0 || height == 0 || area(width, height) > u64::from(i32::MAX.unsigned_abs()) / 4 {
        return None;
    }
    let w = width.next_multiple_of(256);
    let h = height.next_multiple_of(128);
    if area(w, h) <= 16 * 1024 * 1024 {
        Some((w, h))
    } else {
        Some((width, height))
    }
}

/// Only the edges and rounded corners of a hollow outline contain nonzero pixels.
/// The extra pixel includes fractional coverage from antialiasing.
fn margin(look: Look) -> usize {
    if look.fill == 0.0 {
        usize::try_from(super::px(look.radius.max(look.edge_width).ceil()).max(0))
            .unwrap_or_default()
            + 1
    } else {
        usize::MAX
    }
}

/// Visit the two edge strips, or the entire row across the corners and for filled previews.
fn strips(
    row: &mut [Pixel],
    y: usize,
    height: usize,
    edge: usize,
    mut visit: impl FnMut(usize, &mut [Pixel]),
) {
    if y < edge || y >= height.saturating_sub(edge) || row.len() <= edge.saturating_mul(2) {
        visit(0, row);
    } else {
        let offset = row.len() - edge;
        let (left, right) = row.split_at_mut(offset);
        visit(0, left.split_at_mut(edge).0);
        visit(offset, right);
    }
}

#[derive(Debug)]
pub(super) struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: NonNull<Pixel>,
    stride: usize,
    rows: usize,
    painted: Option<(u32, u32, Look)>,
}

impl Surface {
    pub(super) fn new(width: u32, height: u32) -> Option<Self> {
        let (w, h) = capacity(width, height)?;
        let stride = usize::try_from(w).ok()?;
        let rows = usize::try_from(h).ok()?;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: u32::try_from(size_of::<BITMAPINFOHEADER>()).ok()?,
                biWidth: i32::try_from(w).ok()?,
                biHeight: -i32::try_from(h).ok()?,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..BITMAPINFOHEADER::default()
            },
            ..BITMAPINFO::default()
        };
        // SAFETY: a null device requests a screen-compatible memory context.
        let dc = unsafe { CreateCompatibleDC(None) };
        if dc.is_invalid() {
            return None;
        }
        let mut bits = std::ptr::null_mut();
        // SAFETY: info is a bounded top-down BGRA bitmap and bits is a live output pointer.
        let bitmap = unsafe {
            CreateDIBSection(Some(dc), &raw const info, DIB_RGB_COLORS, &raw mut bits, None, 0)
        };
        let Ok(bitmap) = bitmap else {
            // SAFETY: the context is ours and has no bitmap selected.
            let _ = unsafe { DeleteDC(dc) };
            return None;
        };
        // SAFETY: the new bitmap is not selected into any other context.
        let previous = unsafe { SelectObject(dc, HGDIOBJ::from(bitmap)) };
        let Some(bits) = NonNull::new(bits.cast::<Pixel>()).filter(|_| !previous.is_invalid())
        else {
            // SAFETY: release the context before deleting any selected bitmap.
            let _ = unsafe { DeleteDC(dc) };
            // SAFETY: this bitmap has no remaining users.
            let _ = unsafe { DeleteObject(HGDIOBJ::from(bitmap)) };
            return None;
        };
        // SAFETY: the new 32-bit DIB has no row padding and capacity bounds its byte count.
        unsafe { bits.as_ptr().write_bytes(0, stride * rows) };
        Some(Self {
            dc,
            bitmap,
            previous,
            bits,
            stride,
            rows,
            painted: None,
        })
    }

    pub(super) fn fits(&self, width: u32, height: u32) -> bool {
        width > 0
            && height > 0
            && usize::try_from(width).is_ok_and(|w| w <= self.stride)
            && usize::try_from(height).is_ok_and(|h| h <= self.rows)
    }

    fn pixels(&mut self) -> &mut [Pixel] {
        // SAFETY: finish pending use of this context on its owning thread before CPU access.
        let _ = unsafe { GdiFlush() };
        // SAFETY: initialized in new, uniquely borrowed, with the bitmap live until drop.
        unsafe { std::slice::from_raw_parts_mut(self.bits.as_ptr(), self.stride * self.rows) }
    }

    pub(super) fn render(&mut self, width: u32, height: u32, look: Look) -> Option<HDC> {
        if !self.fits(width, height) {
            return None;
        }
        if self.painted == Some((width, height, look)) {
            return Some(self.dc);
        }
        let stride = self.stride;
        let old = self.painted;
        let pixels = self.pixels();
        // Erase the previous footprint, including parts outside the new rectangle. Otherwise
        // shrinking and then growing can reveal a stale bottom or right border.
        if let Some((w, h, style)) = old {
            let (w, h) = (usize::try_from(w).ok()?, usize::try_from(h).ok()?);
            let edge = margin(style);
            for (y, row) in pixels.chunks_exact_mut(stride).take(h).enumerate() {
                strips(row.split_at_mut(w).0, y, h, edge, |_, dst| dst.fill([0; 4]));
            }
        }
        let edge = margin(look);
        let h = usize::try_from(height).ok()?;
        let mut rows = pixels.chunks_exact_mut(stride).enumerate();
        paint_rows(width, height, look, |line| {
            if let Some((y, row)) = rows.next() {
                strips(row.split_at_mut(line.len()).0, y, h, edge, |x, dst| {
                    dst.copy_from_slice(line.split_at(x).1.split_at(dst.len()).0);
                });
            }
        });
        self.painted = Some((width, height, look));
        Some(self.dc)
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: restore the original object while both handles are live.
        let _ = unsafe { SelectObject(self.dc, self.previous) };
        // SAFETY: this is the memory context allocated in new.
        let _ = unsafe { DeleteDC(self.dc) };
        // SAFETY: no context still selects this bitmap.
        let _ = unsafe { DeleteObject(HGDIOBJ::from(self.bitmap)) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::paint;

    #[test]
    fn growth_is_bounded_and_invalid_bitmap_sizes_are_rejected() {
        assert_eq!(capacity(257, 129), Some((512, 256)));
        assert_eq!(capacity(4096, 4096), Some((4096, 4096)));
        assert_eq!(capacity(5001, 4001), Some((5001, 4001)));
        assert_eq!(capacity(u32::MAX, 1), None);
        assert_eq!(capacity(0, 40), None);
        assert_eq!(capacity(40, 0), None);
        assert_eq!(capacity(32768, 16384), None);
    }

    #[test]
    fn resized_bitmap_matches_fresh_pixels_even_after_shrinking_and_changing_styles() {
        let mut surface = Surface::new(321, 152).unwrap();
        let ring = Look {
            color: (87, 128, 190),
            fill: 0.,
            edge: 0.95,
            edge_width: 3.5,
            radius: 12.5,
        };
        let filled = Look { fill: 0.18, ..ring };
        let square = Look {
            radius: 0.,
            edge_width: 5.,
            ..ring
        };
        let stride = surface.stride;
        assert!(surface.render(513, 100, ring).is_none());
        assert!(surface.render(100, 257, ring).is_none());
        for (width, height, look) in [
            (321, 152, ring),
            (1, 1, ring),
            (302, 144, filled),
            (7, 80, square),
            (480, 78, ring),
            (112, 180, ring),
            (512, 256, square),
            (512, 256, ring),
        ] {
            let expected = paint(width, height, look);
            assert_eq!(surface.render(width, height, look), Some(surface.dc));
            let w = usize::try_from(width).unwrap();
            let h = usize::try_from(height).unwrap();
            for (y, row) in surface.pixels().chunks_exact(stride).enumerate() {
                let used = if y < h { w } else { 0 };
                if used > 0 {
                    assert_eq!(
                        &row[..w],
                        &expected[y * w..(y + 1) * w],
                        "row {y}, {width}x{height}"
                    );
                }
                assert!(row[used..].iter().all(|&pixel| pixel == [0; 4]));
            }
        }
    }
}
