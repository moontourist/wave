//! Optional two-tile compositor experiment. All capture and layer work stays
//! on the worker. The presenter never waits for it or parks a real window.
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crossbeam_channel::{Receiver, Sender, bounded};
use objc2::rc::autoreleasepool;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGPreflightScreenCaptureAccess;
use objc2_quartz_core::CALayer;

use super::{
    AnimationEasing, CLOSE_CAPTURE_OPTIONS, CgsWindow, Duration, Instant, Overlay, Picture,
    WindowId, WindowServerId, WindowSurface, animate_transform, overlay_rate, show_picture,
    window_server, with_disabled_actions,
};
use crate::sys::geometry::SameAs;

type Tile = (WindowId, CGRect, CGRect);

/// Restrict the prototype to an adjacent pair sharing a moving split. Swaps
/// or changes to the outer footprint could expose the underlying windows.
pub(in crate::actor::reactor) fn split_bounds([(_, a, x), (_, b, y)]: [Tile; 2]) -> Option<CGRect> {
    if [a, b, x, y].iter().any(|r| {
        !r.origin.x.is_finite()
            || !r.origin.y.is_finite()
            || !r.size.width.is_finite()
            || !r.size.height.is_finite()
            || r.size.width < 1.
            || r.size.height < 1.
    }) {
        return None;
    }
    let row = |a: CGRect, b: CGRect, x: CGRect, y: CGRect| {
        let gap = b.origin.x - a.max().x;
        (0.0..=32.).contains(&gap)
            && (y.origin.x - x.max().x - gap).abs() < 0.1
            && [b, x, y]
                .iter()
                .all(|r| r.origin.y == a.origin.y && r.size.height == a.size.height)
            && a.origin.x == x.origin.x
            && b.max().x == y.max().x
            && a.size.width != x.size.width
    };
    let flip = |r: CGRect| {
        CGRect::new(
            CGPoint::new(r.origin.y, r.origin.x),
            CGSize::new(r.size.height, r.size.width),
        )
    };
    let horizontal = |a, b, x, y| row(a, b, x, y) || row(b, a, y, x);
    if !horizontal(a, b, x, y) && !horizontal(flip(a), flip(b), flip(x), flip(y)) {
        return None;
    }
    let origin = CGPoint::new(a.origin.x.min(b.origin.x), a.origin.y.min(b.origin.y));
    let size = CGSize::new(
        a.max().x.max(b.max().x) - origin.x,
        a.max().y.max(b.max().y) - origin.y,
    );
    (size.width * size.height <= 8_500_000.).then_some(CGRect::new(origin, size))
}

// Process totals. Preparation runs concurrently with the first tick, so a missed
// deadline and a subsequent worker cancellation can refer to the same attempt.
#[derive(Default, serde::Serialize)]
pub(in crate::actor::reactor) struct ResizeMetrics {
    eligible: AtomicU64,
    busy: AtomicU64,
    permission_denied: AtomicU64,
    window_changed: AtomicU64,
    capture_failed: AtomicU64,
    setup_failed: AtomicU64,
    deferred_ticks: AtomicU64,
    missed_deadline: AtomicU64,
    cancelled_during_setup: AtomicU64,
    presented: AtomicU64,
}

pub(in crate::actor::reactor) static METRICS: LazyLock<ResizeMetrics> =
    LazyLock::new(ResizeMetrics::default);

fn count(counter: &AtomicU64) { counter.fetch_add(1, Ordering::Relaxed); }

static BUSY: AtomicBool = AtomicBool::new(false);
struct Permit;
impl Drop for Permit {
    fn drop(&mut self) { BUSY.store(false, Ordering::Release); }
}

#[derive(Debug)]
pub(in crate::actor::reactor) struct Resize {
    ready: Receiver<()>,
    commands: Sender<Command>,
}

#[derive(Debug)]
enum Command {
    Start(Duration),
    Land,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::actor::reactor) enum Playback {
    Pending,
    Started,
    Live,
}

impl Resize {
    pub(in crate::actor::reactor) fn prepare(
        tiles: [Tile; 2],
        easing: AnimationEasing,
    ) -> Option<Self> {
        if cfg!(test) {
            return None;
        }
        let bounds = split_bounds(tiles)?;
        count(&METRICS.eligible);
        if BUSY.swap(true, Ordering::AcqRel) {
            count(&METRICS.busy);
            return None;
        }
        let permit = Permit;
        let (notify, ready) = bounded(1);
        let (commands, rx) = bounded(2);
        std::thread::Builder::new()
            .name("wave-resize".into())
            .spawn(move || {
                let _permit = permit;
                autoreleasepool(|_| {
                    run(tiles, bounds, easing, notify, rx);
                });
            })
            .inspect_err(|_| count(&METRICS.setup_failed))
            .ok()?;
        Some(Self { ready, commands })
    }

    /// Allow setup only while the next display target still fits the startup budget.
    /// Short animations and slow displays always start moving on their first tick.
    pub(in crate::actor::reactor) fn poll_start(
        &self,
        duration: Duration,
        elapsed: Duration,
        period: Duration,
    ) -> Playback {
        if duration <= period {
            return Playback::Live;
        }
        match self.ready.try_recv() {
            Ok(()) => {
                let command = Command::Start(duration.saturating_sub(period));
                if self.commands.try_send(command).is_ok() {
                    Playback::Started
                } else {
                    Playback::Live
                }
            }
            Err(crossbeam_channel::TryRecvError::Empty)
                if duration >= Duration::from_millis(100)
                    && elapsed.saturating_add(period) <= Duration::from_millis(13) =>
            {
                count(&METRICS.deferred_ticks);
                Playback::Pending
            }
            Err(crossbeam_channel::TryRecvError::Empty) => {
                count(&METRICS.missed_deadline);
                Playback::Live
            }
            Err(crossbeam_channel::TryRecvError::Disconnected) => Playback::Live,
        }
    }

    pub(in crate::actor::reactor) fn running(&self) -> bool {
        matches!(
            self.ready.try_recv(),
            Err(crossbeam_channel::TryRecvError::Empty)
        )
    }

    pub(in crate::actor::reactor) fn land(self) { let _ = self.commands.try_send(Command::Land); }
}

// Before the ready signal, no command can have been sent. Once the presenter
// selects live motion, stop before the next capture or surface allocation.
fn still_preparing(rx: &Receiver<Command>) -> Option<()> {
    if matches!(rx.try_recv(), Err(crossbeam_channel::TryRecvError::Empty)) {
        Some(())
    } else {
        count(&METRICS.cancelled_during_setup);
        None
    }
}

fn run(
    tiles: [Tile; 2],
    bounds: CGRect,
    easing: AnimationEasing,
    ready: Sender<()>,
    rx: Receiver<Command>,
) -> Option<()> {
    still_preparing(&rx)?;
    if !CGPreflightScreenCaptureAccess() {
        count(&METRICS.permission_denied);
        return None;
    }
    let local = CGRect::new(CGPoint::ZERO, bounds.size);
    let root = CALayer::layer();
    with_disabled_actions(|| {
        root.setBounds(local);
        root.setPosition(CGPoint::ZERO);
        root.setAnchorPoint(CGPoint::ZERO);
        root.setGeometryFlipped(true);
    });
    let mut layers = Vec::with_capacity(2);
    for (wid, from, to) in tiles {
        still_preparing(&rx)?;
        let id = WindowServerId::from(wid);
        if !window_server::get_window(id)
            .is_some_and(|info| info.pid == wid.pid && info.frame.same_as(from) && info.layer == 0)
        {
            count(&METRICS.window_changed);
            return None;
        }
        still_preparing(&rx)?;
        let Some(picture) = Picture::take(id, CLOSE_CAPTURE_OPTIONS, from.size) else {
            count(&METRICS.capture_failed);
            return None;
        };
        still_preparing(&rx)?;
        let layer = CALayer::layer();
        show_picture(&layer, &picture);
        with_disabled_actions(|| {
            layer.setFrame(CGRect::new(
                CGPoint::new(to.origin.x - bounds.origin.x, to.origin.y - bounds.origin.y),
                to.size,
            ));
            let mut transform = super::CATransform3D::new_scale(
                from.size.width / to.size.width,
                from.size.height / to.size.height,
                1.,
            );
            transform.m41 = from.mid().x - to.mid().x;
            transform.m42 = from.mid().y - to.mid().y;
            layer.setTransform(transform);
            root.addSublayer(&layer);
        });
        layers.push(layer);
    }
    still_preparing(&rx)?;
    let failed = |_: &super::CgsWindowError| count(&METRICS.setup_failed);
    let window = CgsWindow::new_compositor(bounds, 0.).inspect_err(failed).ok()?;
    window.disable_shadow();
    // Use the same visibility and input behavior as opening overlays.
    window.set_alpha(1.).inspect_err(failed).ok()?;
    window.set_tags(1 << 3).inspect_err(failed).ok()?;
    still_preparing(&rx)?;
    let surface = WindowSurface::new(window.id(), local, &root).inspect_err(failed).ok()?;
    let overlay = Overlay {
        surface,
        window,
        tile: root,
        rate: overlay_rate(bounds),
    };
    overlay.surface.flush();
    ready.try_send(()).ok()?;
    let Command::Start(duration) = rx.recv().ok()? else {
        return None;
    };
    overlay.window.order_above(None).inspect_err(failed).ok()?;
    with_disabled_actions(|| {
        for layer in layers {
            animate_transform(
                &layer,
                super::CATransform3D::new_scale(1., 1., 1.),
                duration,
                easing,
                overlay.rate,
            );
        }
    });
    overlay.surface.flush();
    count(&METRICS.presented);
    // Closing the channel cancels a capture or a running animation immediately.
    let Command::Land =
        rx.recv_timeout(duration.saturating_add(Duration::from_millis(100))).ok()?
    else {
        return None;
    };
    let until = Instant::now() + Duration::from_millis(64);
    while Instant::now() < until
        && !tiles.iter().all(|(wid, _, to)| {
            window_server::window_bounds((*wid).into()).is_ok_and(|r| r.same_as(*to))
        })
    {
        std::thread::sleep(super::FRAME_POLL);
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dropping_a_late_overlay_stops_preparation_before_more_capture_work() {
        let (_notify, ready) = bounded(1);
        let (commands, rx) = bounded(2);
        let overlay = Resize { ready, commands };
        assert!(still_preparing(&rx).is_some());
        assert_eq!(
            overlay.poll_start(
                Duration::from_millis(220),
                Duration::ZERO,
                Duration::from_millis(16)
            ),
            Playback::Live
        );
        drop(overlay);
        assert!(still_preparing(&rx).is_none());
        let stats = serde_json::to_value(&*METRICS).unwrap();
        assert!(stats["missed_deadline"].as_u64().unwrap() >= 1);
        assert!(stats["cancelled_during_setup"].as_u64().unwrap() >= 1);
    }

    #[test]
    fn missing_or_failed_capture_keeps_live_frames_eligible() {
        let (notify, ready) = bounded(1);
        let (commands, rx) = bounded(2);
        let overlay = Resize { ready, commands };
        let duration = Duration::from_millis(220);
        assert_eq!(
            overlay.poll_start(duration, duration, Duration::ZERO),
            Playback::Live
        );
        assert!(rx.try_recv().is_err());
        notify.send(()).unwrap();
        assert_eq!(
            overlay.poll_start(duration, duration, Duration::ZERO),
            Playback::Started
        );
        assert!(overlay.running());
        assert!(matches!(rx.try_recv().unwrap(),Command::Start(d) if d == duration));
        drop(notify);
        assert!(!overlay.running());
        drop(overlay);
        assert!(rx.recv().is_err());
    }

    #[test]
    fn fast_display_allows_a_bounded_retry_before_live_motion() {
        let (notify, ready) = bounded(1);
        let (commands, rx) = bounded(2);
        let overlay = Resize { ready, commands };
        let ms = Duration::from_millis;
        let poll = |elapsed, interval| overlay.poll_start(ms(220), ms(elapsed), ms(interval));
        assert_eq!(poll(4, 4), Playback::Pending);
        assert_eq!(poll(8, 4), Playback::Pending);
        assert_eq!(poll(12, 4), Playback::Live);
        assert_eq!(poll(16, 16), Playback::Live);
        assert_eq!(overlay.poll_start(ms(12), ms(4), ms(4)), Playback::Live);
        assert!(rx.is_empty());
        notify.send(()).unwrap();
        assert_eq!(poll(8, 4), Playback::Started);
        assert!(matches!(rx.try_recv(), Ok(Command::Start(t)) if t == ms(216)));
        drop(notify);
        assert_eq!(poll(4, 4), Playback::Live);
    }

    #[test]
    fn requires_a_stable_split_and_bounded_surface() {
        let a = WindowId::new(1, 1);
        let b = WindowId::new(1, 2);
        let rect = |x, w| CGRect::new(CGPoint::new(x, 0.), CGSize::new(w, 600.));
        let left = rect(0., 500.);
        let right = rect(510., 400.);
        let pair = [(a, left, rect(0., 300.)), (b, right, rect(310., 600.))];
        assert_eq!(split_bounds(pair), Some(rect(0., 910.)));
        assert!(split_bounds([(a, left, rect(0., f64::NAN)), (b, right, left)]).is_none());
        assert!(split_bounds([(a, left, right), (b, right, left)]).is_none());
        assert!(split_bounds([(a, left, rect(0., 300.)), (b, right, rect(310., 650.))]).is_none());
        assert!(
            split_bounds([
                (a, left, rect(0., 300.)),
                (b, rect(510., 20000.), rect(310., 20200.))
            ])
            .is_none()
        );
    }
}
