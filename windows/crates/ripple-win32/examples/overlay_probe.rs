//! Shows an overlay for a moment and reads the screen under it, to check it draws:
//! `cargo run -p ripple-win32 --example overlay_probe`. Colors print as Windows gives them,
//! `0xbbggrr`; the overlay is red, so the edge reads `0000ff` while it shows.

#![expect(
    clippy::print_stdout,
    reason = "a measuring tool, whose output is the point"
)]

use std::time::{Duration, Instant};

use ripple_core::geometry::{Point, Rect, Size};
use ripple_win32::overlay::{Look, Overlay};
use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW};

fn pump(for_: Duration) {
    let end = Instant::now() + for_;
    while Instant::now() < end {
        let mut message = MSG::default();
        // SAFETY: `message` is a valid out pointer; this thread owns its queue.
        while unsafe { PeekMessageW(&raw mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            // SAFETY: a message this thread just took from its own queue.
            let _ = unsafe { DispatchMessageW(&raw const message) };
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn pixel(x: i32, y: i32) -> u32 {
    // SAFETY: the screen's device context, released below.
    let screen = unsafe { GetDC(None) };
    // SAFETY: a live device context.
    let color = unsafe { GetPixel(screen, x, y) };
    // SAFETY: releases the context taken above.
    let _ = unsafe { ReleaseDC(None, screen) };
    color.0
}

fn main() {
    ripple_win32::make_dpi_aware();
    let frame = Rect::new(Point::new(200.0, 200.0), Size::new(400.0, 300.0));
    let before = (pixel(400, 200), pixel(400, 350));
    let Some(mut overlay) = Overlay::new() else {
        println!("Windows wouldn't make the overlay's window");
        return;
    };
    overlay.show(frame, Look {
        color: (255, 0, 0),
        fill: 0.2,
        edge: 1.0,
        edge_width: 2.0,
        radius: 8.0,
    });
    pump(Duration::from_millis(400));
    let during = (pixel(400, 200), pixel(400, 350));
    overlay.hide();
    pump(Duration::from_millis(200));
    let after = (pixel(400, 200), pixel(400, 350));
    println!(
        "edge before {:06x} during {:06x} after {:06x}",
        before.0, during.0, after.0
    );
    println!(
        "middle before {:06x} during {:06x} after {:06x}",
        before.1, during.1, after.1
    );
}
