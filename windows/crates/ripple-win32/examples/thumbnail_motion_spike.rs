//! Phase 4.0's second approach (b): animating live DWM thumbnails in a topmost overlay window
//! on the compositor clock, and moving each real window only once, at the end of the transition.
//!
//! `cargo run --release -p ripple-win32 --example thumbnail_motion_spike`
//!
//! Compare directly against `motion_spike` (approach a) to measure per-frame thumbnail update
//! cost vs moving real windows every frame on high-refresh displays.

#![expect(
    clippy::print_stdout,
    reason = "a measuring tool, whose output is the point"
)]

use std::time::{Duration, Instant};

use ripple_core::common::config::AnimationEasing;
use ripple_core::geometry::{Point, Rect, Size};
use ripple_core::motion::Motion;
use ripple_core::window::{NativeId, WindowId};
use ripple_win32::events::{self, Event, Flow, Signaller};
use ripple_win32::frame_clock::FrameClock;
use ripple_win32::{monitor, window};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_VISIBLE,
    DwmRegisterThumbnail, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE,
    ShowWindow, WINDOW_EX_STYLE, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
};
use windows::core::{BOOL, w};

const FRAME: u32 = 1;
const TRIPS: usize = 3;

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: passes the message's own arguments on unchanged.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

fn px(value: f64) -> i32 {
    #[expect(clippy::as_conversions, reason = "bounded screen coordinates")]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "rounded screen coordinates"
    )]
    {
        value.round() as i32
    }
}

fn open_test_window() -> Option<HWND> {
    // SAFETY: null requests this module's own handle.
    let instance = unsafe { GetModuleHandleW(None) }.ok()?;
    let class = WNDCLASSW {
        lpfnWndProc: Some(on_message),
        hInstance: instance.into(),
        lpszClassName: w!("ripple.thumb_spike.app"),
        ..WNDCLASSW::default()
    };
    // SAFETY: static class name; registering twice fails harmlessly.
    let _ = unsafe { RegisterClassW(&raw const class) };
    // SAFETY: class is registered and all strings are static.
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("ripple.thumb_spike.app"),
            w!("ripple thumbnail spike"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            100,
            100,
            400,
            300,
            None,
            None,
            Some(instance.into()),
            None,
        )
    }
    .ok()
}

fn open_overlay(area: Rect) -> Option<HWND> {
    // SAFETY: null requests this module's own handle.
    let instance = unsafe { GetModuleHandleW(None) }.ok()?;
    let class = WNDCLASSW {
        lpfnWndProc: Some(on_message),
        hInstance: instance.into(),
        lpszClassName: w!("ripple.thumb_spike.overlay"),
        ..WNDCLASSW::default()
    };
    // SAFETY: static class name; registering twice fails harmlessly.
    let _ = unsafe { RegisterClassW(&raw const class) };
    // SAFETY: class is registered and all strings are static.
    unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
            w!("ripple.thumb_spike.overlay"),
            w!("ripple thumbnail overlay"),
            WS_POPUP,
            px(area.origin.x),
            px(area.origin.y),
            px(area.size.width),
            px(area.size.height),
            None,
            None,
            Some(instance.into()),
            None,
        )
    }
    .ok()
}

fn layout(area: Rect, grid: bool) -> Vec<Rect> {
    let (width, height) = (area.size.width, area.size.height);
    (0..4_u32)
        .map(|slot| {
            let slot = f64::from(slot);
            let (left, top, across, down) = if grid {
                (
                    (slot % 2.0) * width / 2.0,
                    (slot / 2.0).floor() * height / 2.0,
                    width / 2.0,
                    height / 2.0,
                )
            } else {
                (slot * width / 4.0, 0.0, width / 4.0, height)
            };
            Rect::new(
                Point::new(area.origin.x + left, area.origin.y + top),
                Size::new(across, down),
            )
        })
        .collect()
}

fn to_local_rect(frame: Rect, origin: Point) -> RECT {
    RECT {
        left: px(frame.origin.x - origin.x),
        top: px(frame.origin.y - origin.y),
        right: px(frame.origin.x + frame.size.width - origin.x),
        bottom: px(frame.origin.y + frame.size.height - origin.y),
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "a measuring script, read top to bottom"
)]
fn main() {
    ripple_win32::make_dpi_aware();
    let Some(primary) = monitor::all().into_iter().next() else {
        println!("no monitor");
        return;
    };
    let fps = if primary.refresh > 0.0 {
        primary.refresh
    } else {
        60.0
    };
    let area = primary.work_area;
    let handles: Vec<HWND> = (0..4).filter_map(|_| open_test_window()).collect();
    let natives: Vec<NativeId> = handles.iter().filter_map(|&h| window::native_id(h)).collect();
    let ids: Vec<WindowId> = (1..=4).filter_map(|n| WindowId::try_new(1, n)).collect();
    let (row, grid) = (layout(area, false), layout(area, true));
    for (&native, &frame) in natives.iter().zip(&row) {
        let _ = window::set_frame(native, frame);
    }
    let Some(overlay) = open_overlay(area) else {
        println!("couldn't open overlay");
        return;
    };
    let thumbnails: Vec<isize> = handles
        .iter()
        // SAFETY: `overlay` and each `source` are valid top-level windows owned by this thread.
        .filter_map(|&source| unsafe { DwmRegisterThumbnail(overlay, source) }.ok())
        .collect();
    if thumbnails.len() != handles.len() {
        println!(
            "registered only {} of {} thumbnails",
            thumbnails.len(),
            handles.len()
        );
    }

    let signaller = Signaller::for_this_thread();
    let Some(clock) = FrameClock::new(signaller, FRAME, Duration::from_secs_f64(1.0 / fps)) else {
        println!("no frame clock");
        return;
    };
    let start_trip = |to_grid: bool| {
        let (from, to) = if to_grid {
            (&row, &grid)
        } else {
            (&grid, &row)
        };
        let mut motion = Motion::new(fps, 0.3, AnimationEasing::Spring);
        for ((&id, &a), &b) in ids.iter().zip(from).zip(to) {
            motion.add(id, a, b);
        }
        motion.start(Instant::now());
        motion
    };

    let mut motion = start_trip(true);
    let mut trips = 0;
    let (mut frames, mut update_time, mut worst_update, mut final_place_time) =
        (0_u32, Duration::ZERO, Duration::ZERO, Duration::ZERO);
    let mut landed = true;

    std::thread::sleep(Duration::from_millis(300));
    // SAFETY: shows our overlay window without taking focus.
    let _ = unsafe { ShowWindow(overlay, SW_SHOWNOACTIVATE) };
    clock.run();
    let started = Instant::now();

    events::run(|event| {
        if event != Event::Signal(FRAME) {
            return Flow::Continue;
        }
        let tick = motion.tick(Instant::now(), Duration::from_secs_f64(0.5 / fps));
        let before = Instant::now();
        for frame in &tick.frames {
            if let Some(index) = ids.iter().position(|&id| id == frame.window)
                && let Some(&thumb) = thumbnails.get(index)
            {
                let props = DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
                    rcDestination: to_local_rect(frame.frame, area.origin),
                    opacity: 255,
                    fVisible: BOOL(1),
                    ..DWM_THUMBNAIL_PROPERTIES::default()
                };
                // SAFETY: `thumb` was registered above and `props` outlives the call.
                let _ = unsafe { DwmUpdateThumbnailProperties(thumb, &raw const props) };
            }
        }
        let elapsed = before.elapsed();
        update_time += elapsed;
        worst_update = worst_update.max(elapsed);
        frames += 1;

        if tick.next.is_none() {
            // Move real windows ONCE at the end of the transition.
            let place_start = Instant::now();
            let targets = if trips % 2 == 0 { &grid } else { &row };
            for (&native, &target) in natives.iter().zip(targets) {
                let _ = window::set_frame(native, target);
                if window::frame(native).is_none_or(|now| !now.is_within(1.0, target)) {
                    landed = false;
                }
            }
            final_place_time += place_start.elapsed();
            trips += 1;
            if trips >= TRIPS * 2 {
                clock.pause();
                return Flow::Quit;
            }
            motion = start_trip(trips % 2 == 0);
        }
        clock.ticked();
        Flow::Continue
    });

    let total = started.elapsed();
    // SAFETY: hides our overlay window before cleanup.
    let _ = unsafe { ShowWindow(overlay, SW_HIDE) };
    for thumb in thumbnails {
        // SAFETY: `thumb` was registered above and is unregistered once.
        let _ = unsafe { DwmUnregisterThumbnail(thumb) };
    }
    // SAFETY: `overlay` was created above and is destroyed once.
    let _ = unsafe { DestroyWindow(overlay) };
    for handle in handles {
        // SAFETY: each window was created above and is destroyed once.
        let _ = unsafe { DestroyWindow(handle) };
    }
    let avg_us = update_time.as_secs_f64() * 1_000_000.0 / f64::from(frames.max(1));
    let worst_us = worst_update.as_secs_f64() * 1_000_000.0;
    let avg_place_ms = final_place_time.as_secs_f64() * 1000.0
        / (f64::from(u32::try_from(TRIPS * 2).unwrap_or(1)));
    println!(
        "thumbnail_motion_spike (4.0b): {:.0} Hz, {} frames in {:.2} s, thumb update avg {:.0} us (worst {:.0} us), final real-window place avg {:.2} ms, landed={}",
        fps,
        frames,
        total.as_secs_f64(),
        avg_us,
        worst_us,
        avg_place_ms,
        landed,
    );
}
