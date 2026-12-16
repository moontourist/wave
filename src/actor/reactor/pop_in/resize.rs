//! Optional two-tile compositor experiment. All capture and layer work stays
//! on the worker. The presenter never waits for it or parks a real window.
use std::sync::atomic::{AtomicBool, Ordering};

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
fn split_bounds([(_, a, x), (_, b, y)]: [Tile; 2]) -> Option<CGRect> {
    if [a, b, x, y].iter().any(|r| r.size.width < 1. || r.size.height < 1.) {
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

impl Resize {
    pub(in crate::actor::reactor) fn prepare(
        tiles: [Tile; 2],
        easing: AnimationEasing,
    ) -> Option<Self> {
        if cfg!(test) {
            return None;
        }
        let bounds = split_bounds(tiles)?;
        if BUSY.swap(true, Ordering::AcqRel) {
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
            .ok()?;
        Some(Self { ready, commands })
    }

    /// Missing the first refresh selects the live path for the entire move.
    pub(in crate::actor::reactor) fn start(&self, remaining: Duration) -> bool {
        self.ready.try_recv().is_ok() && self.commands.try_send(Command::Start(remaining)).is_ok()
    }

    pub(in crate::actor::reactor) fn running(&self) -> bool {
        matches!(
            self.ready.try_recv(),
            Err(crossbeam_channel::TryRecvError::Empty)
        )
    }

    pub(in crate::actor::reactor) fn land(self) { let _ = self.commands.try_send(Command::Land); }
}

fn run(
    tiles: [Tile; 2],
    bounds: CGRect,
    easing: AnimationEasing,
    ready: Sender<()>,
    rx: Receiver<Command>,
) -> Option<()> {
    if !CGPreflightScreenCaptureAccess() {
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
        let id = WindowServerId::from(wid);
        let info = window_server::get_window(id)?;
        if info.pid != wid.pid || !info.frame.same_as(from) || info.layer != 0 {
            return None;
        }
        let picture = Picture::take(id, CLOSE_CAPTURE_OPTIONS, from.size)?;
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
    let window = CgsWindow::new_compositor(bounds, 0.).ok()?;
    window.disable_shadow();
    let surface = WindowSurface::new(window.id(), local, &root).ok()?;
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
    overlay.window.order_above(None).ok()?;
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
    fn missing_or_failed_capture_keeps_live_frames_eligible() {
        let (notify, ready) = bounded(1);
        let (commands, rx) = bounded(2);
        let overlay = Resize { ready, commands };
        let duration = Duration::from_millis(220);
        assert!(!overlay.start(duration));
        assert!(rx.try_recv().is_err());
        notify.send(()).unwrap();
        assert!(overlay.start(duration));
        assert!(overlay.running());
        assert!(matches!(rx.try_recv().unwrap(),Command::Start(d) if d == duration));
        drop(notify);
        assert!(!overlay.running());
        drop(overlay);
        assert!(rx.recv().is_err());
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
