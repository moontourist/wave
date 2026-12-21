//! Phase 4.0's first approach: moving real windows every frame. It opens four windows of its own,
//! springs them between a row and a grid a few times on the frame clock, and reports what placing
//! each frame costs, how far the windows trail the frames sent, and whether they land exactly.
//!
//! `cargo run --release -p ripple-win32 --example motion_spike`. Its own windows are plain
//! Win32 windows that redraw instantly; real apps redraw slower, which is what watching it with
//! them, in ripple itself, is for.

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
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WINDOW_EX_STYLE, WNDCLASSW,
    WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::w;

/// The signal code for a frame.
const FRAME: u32 = 1;
/// Round trips between the two layouts.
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

/// Opens one plain window.
fn open() -> Option<HWND> {
    // SAFETY: takes no pointers; a null name is this program's own module.
    let instance = unsafe { GetModuleHandleW(None) }.ok()?;
    let class = WNDCLASSW {
        lpfnWndProc: Some(on_message),
        hInstance: instance.into(),
        lpszClassName: w!("ripple.motion_spike"),
        ..WNDCLASSW::default()
    };
    // SAFETY: `class` is fully set up with a static name; registering twice fails harmlessly.
    let _ = unsafe { RegisterClassW(&raw const class) };
    // SAFETY: the class is registered; the names are static strings; no parameter is passed.
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("ripple.motion_spike"),
            w!("ripple motion spike"),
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

/// Four windows side by side across `area`, or in a two by two grid.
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
    let handles: Vec<HWND> = (0..4).filter_map(|_| open()).collect();
    let natives: Vec<NativeId> = handles.iter().filter_map(|&h| window::native_id(h)).collect();
    let ids: Vec<WindowId> = (1..=4).filter_map(|n| WindowId::try_new(1, n)).collect();
    let (row, grid) = (layout(primary.work_area, false), layout(primary.work_area, true));
    for (&native, &frame) in natives.iter().zip(&row) {
        let _ = window::set_frame(native, frame);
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
    let (mut frames, mut place_time, mut worst_place, mut worst_lag) =
        (0_u32, Duration::ZERO, Duration::ZERO, 0.0_f64);
    let mut last_sent: Vec<Option<Rect>> = vec![None; natives.len()];
    let mut landed = true;
    // Let the windows appear before moving them.
    std::thread::sleep(Duration::from_millis(300));
    clock.run();
    let started = Instant::now();
    events::run(|event| {
        if event != Event::Signal(FRAME) {
            return Flow::Continue;
        }
        // How far each window is from the frame sent to it last tick.
        for (&native, sent) in natives.iter().zip(&last_sent) {
            if let (Some(sent), Some(now)) = (sent, window::frame(native)) {
                let lag =
                    (now.origin.x - sent.origin.x).abs().max((now.origin.y - sent.origin.y).abs());
                worst_lag = worst_lag.max(lag);
            }
        }
        let tick = motion.tick(Instant::now(), Duration::from_secs_f64(0.5 / fps));
        let placing = Instant::now();
        for frame in &tick.frames {
            if let Some(slot) = ids.iter().position(|&id| id == frame.window)
                && let Some(&native) = natives.get(slot)
            {
                let _ = window::place(native, frame.frame, frame.set_size);
                if let Some(sent) = last_sent.get_mut(slot) {
                    *sent = Some(frame.frame);
                }
            }
        }
        let took = placing.elapsed();
        if !tick.frames.is_empty() {
            frames += 1;
            place_time += took;
            worst_place = worst_place.max(took);
        }
        clock.ticked();
        if tick.next.is_none() {
            trips += 1;
            let target = if trips % 2 == 1 { &grid } else { &row };
            // Give the last async moves a moment, then check every window landed.
            std::thread::sleep(Duration::from_millis(50));
            for (&native, &want) in natives.iter().zip(target) {
                landed &= window::frame(native).is_some_and(|got| got.is_within(1.0, want));
            }
            if trips == TRIPS * 2 {
                return Flow::Quit;
            }
            motion = start_trip(trips % 2 == 0);
        }
        Flow::Continue
    });
    let elapsed = started.elapsed();
    drop(clock);
    for handle in handles {
        // SAFETY: each window was created on this thread and is destroyed once.
        let _ = unsafe { DestroyWindow(handle) };
    }
    println!(
        "{} trips of 0.3 s at {fps:.0} Hz: {frames} frames in {:.2} s ({:.0} fps)",
        TRIPS * 2,
        elapsed.as_secs_f64(),
        f64::from(frames) / elapsed.as_secs_f64()
    );
    println!(
        "placing four windows: mean {:.3} ms, worst {:.3} ms a frame",
        place_time.as_secs_f64() * 1000.0 / f64::from(frames.max(1)),
        worst_place.as_secs_f64() * 1000.0
    );
    println!("worst trail behind the last frame sent: {worst_lag:.1} px");
    println!("every window landed on its target: {landed}");
}
