//! A clock that ticks once per frame, for motion. A thread waits on the compositor clock, which
//! ticks with the displays' refresh, and signals the event loop, but only while something is
//! moving and only once the loop has handled the last tick: a busy loop gets one tick when it's
//! free, not a backlog.
//!
//! While the displays are off or the PC is locked, Windows reports the compositor clock as
//! occluded and it returns at once; the clock then sleeps one frame of the motion's own rate
//! instead. (`DwmFlush` is no substitute: it waits for the next composition, and an idle desktop
//! composes as rarely as 15 times a second.)

use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Graphics::DirectComposition::DCompositionWaitForCompositorClock;

use crate::events::Signaller;

/// How long the compositor clock may take to tick before the clock gives up on it, in
/// milliseconds: a few frames even at 30 Hz.
const COMPOSITOR_TIMEOUT_MS: u32 = 100;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Schedule {
    #[default]
    Paused,
    Frames,
    Once(Instant),
    Stop,
}

#[derive(Debug, Default)]
struct State {
    schedule: Schedule,
    pending: Option<Instant>,
}

#[derive(Debug, Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn update(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        change(&mut state);
        self.changed.notify_one();
    }
}

/// The frame clock. It's paused until [`FrameClock::run`], and stops when dropped.
#[derive(Debug)]
pub struct FrameClock {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl FrameClock {
    /// Starts the clock's thread, which sends `code` through `signaller` on each frame while
    /// running, or every `fallback` when the compositor clock isn't ticking. `None` if the thread
    /// won't start.
    #[must_use]
    pub fn new(signaller: Signaller, code: u32, fallback: Duration) -> Option<Self> {
        let shared = Arc::new(Shared::default());
        let theirs = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("ripple-frames".to_owned())
            .spawn(move || tick(&theirs, signaller, code, fallback))
            .inspect_err(|error| tracing::warn!(%error, "no frame clock, so nothing animates"))
            .ok()?;
        Some(Self { shared, thread: Some(thread) })
    }

    /// Starts continuous ticks, interrupting any delayed wake.
    pub fn run(&self) { self.shared.update(|s| s.schedule = Schedule::Frames); }

    /// Stops continuous ticks and cancels any scheduled wake.
    pub fn pause(&self) { self.shared.update(|s| s.schedule = Schedule::Paused); }

    /// Schedules the earliest idle check without interrupting continuous animation.
    pub fn wake_at(&self, deadline: Instant) {
        self.shared.update(|s| match s.schedule {
            Schedule::Paused => s.schedule = Schedule::Once(deadline),
            Schedule::Once(old) => s.schedule = Schedule::Once(old.min(deadline)),
            Schedule::Stop | Schedule::Frames => {}
        });
    }

    /// Acknowledges the last tick. No second message can be posted before this.
    pub fn ticked(&self) { self.shared.update(|s| s.pending = None); }

    /// Acknowledges and schedules in one critical section. Returns the time spent in the
    /// Windows message queue, measured up to the start of this frame's handler.
    pub fn finish_frame(
        &self,
        started: Instant,
        continuous: bool,
        next_check: Option<Instant>,
    ) -> Option<Duration> {
        let mut delay = None;
        self.shared.update(|state| {
            delay = state.pending.take().map(|sent| started.saturating_duration_since(sent));
            state.schedule = if continuous {
                Schedule::Frames
            } else {
                next_check.map_or(Schedule::Paused, Schedule::Once)
            };
        });
        delay
    }
}

impl Drop for FrameClock {
    fn drop(&mut self) {
        self.shared.update(|s| s.schedule = Schedule::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn tick(shared: &Shared, signaller: Signaller, code: u32, fallback: Duration) {
    let mut state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        match state.schedule {
            Schedule::Stop => return,
            Schedule::Paused => {
                state = shared.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
                continue;
            }
            Schedule::Once(deadline) => {
                if state.pending.is_some() {
                    state = shared.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
                    continue;
                }
                if let Some(wait) = deadline.checked_duration_since(Instant::now()) {
                    state = shared
                        .changed
                        .wait_timeout(state, wait)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                    continue;
                }
                state.schedule = Schedule::Paused;
            }
            Schedule::Frames => {
                drop(state);
                let started = Instant::now();
                // SAFETY: no handles to wait on besides the compositor clock.
                let ticked =
                    unsafe { DCompositionWaitForCompositorClock(None, COMPOSITOR_TIMEOUT_MS) };
                state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
                if ticked != 0 {
                    // A pause, shutdown or new deadline must interrupt fallback sleep too.
                    state = shared
                        .changed
                        .wait_timeout_while(
                            state,
                            fallback.saturating_sub(started.elapsed()),
                            |s| s.schedule == Schedule::Frames,
                        )
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
                if state.schedule != Schedule::Frames || state.pending.is_some() {
                    continue;
                }
            }
        }
        state.pending = Some(Instant::now());
        if !signaller.signal(code) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;
    use crate::events::{self, Event, Flow};

    #[test]
    fn idle_deadline_fires_once_and_can_be_replaced_or_cancelled() {
        let (tx, rx) = mpsc::channel();
        let (ready, started) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let signaller = Signaller::for_this_thread();
            let clock = FrameClock::new(signaller, 7, Duration::from_millis(10)).unwrap();
            let now = Instant::now();
            let due = now + Duration::from_millis(55);
            clock.wake_at(now + Duration::from_secs(30));
            clock.wake_at(due);
            clock.wake_at(now + Duration::from_secs(20));
            ready.send((signaller, due)).unwrap();
            events::run(|event| {
                if event == Event::Signal(0) {
                    return Flow::Quit;
                }
                if event == Event::Signal(7) {
                    let now = Instant::now();
                    assert!(clock.finish_frame(now, false, None).is_some());
                    tx.send(now).unwrap();
                }
                if event == Event::Signal(8) {
                    clock.wake_at(Instant::now() + Duration::from_millis(50));
                    clock.pause();
                }
                Flow::Continue
            });
        });
        let (signaller, due) = started.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(2)).unwrap() >= due);
        assert!(rx.recv_timeout(Duration::from_millis(90)).is_err());
        assert!(signaller.signal(8));
        assert!(rx.recv_timeout(Duration::from_millis(130)).is_err());
        assert!(signaller.signal(0));
        worker.join().unwrap();
    }

    #[test]
    fn ticks_once_per_frame_while_running_and_never_piles_up() {
        let (sender, received) = mpsc::channel();
        let (ready, started) = mpsc::channel();
        let looping = std::thread::spawn(move || {
            let signaller = Signaller::for_this_thread();
            let fallback = Duration::from_secs_f64(1.0 / 120.0);
            let clock = FrameClock::new(signaller, 7, fallback).unwrap();
            let _ = ready.send(signaller);
            let mut ticks = 0_u32;
            clock.run();
            events::run(|event| match event {
                Event::Signal(7) => {
                    ticks += 1;
                    let _ = sender.send((ticks, Instant::now()));
                    if ticks == 3 {
                        // A slow handler: frames pass, but no ticks queue up behind it.
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    if ticks == 10 {
                        clock.pause();
                    }
                    clock.ticked();
                    Flow::Continue
                }
                Event::Signal(0) => Flow::Quit,
                Event::Shown(_)
                | Event::Hidden(_)
                | Event::Destroyed(_)
                | Event::Focused(_)
                | Event::Minimized(_)
                | Event::Restored(_)
                | Event::MoveSizeStarted(_)
                | Event::MoveSizeEnded(_)
                | Event::Overview(_)
                | Event::Cloaked(_)
                | Event::Uncloaked(_)
                | Event::TitleChanged(_)
                | Event::Moved(_)
                | Event::Hotkey(_)
                | Event::DisplaysChanged
                | Event::PointerOver(_)
                | Event::PointerMoved(_, _)
                | Event::StackTabSelected(_)
                | Event::Signal(_) => Flow::Continue,
            });
        });
        let signaller = started.recv_timeout(Duration::from_secs(5)).unwrap();
        let ticks: Vec<(u32, Instant)> = (1..=10)
            .map(|_| received.recv_timeout(Duration::from_secs(5)).unwrap())
            .collect();
        assert_eq!(
            ticks.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
            (1..=10).collect::<Vec<_>>()
        );
        let at = |n: usize| ticks.get(n - 1).unwrap().1;
        // Six frames after the stall take six frame times, 25 ms even at 240 Hz, not a burst.
        assert!(
            at(10) - at(4) >= Duration::from_millis(20),
            "{:?}",
            at(10) - at(4)
        );
        // Paused, ticking stops. One tick may already have been on its way.
        let late = std::iter::from_fn(|| received.recv_timeout(Duration::from_millis(300)).ok());
        assert!(late.count() <= 1);
        assert!(signaller.signal(0));
        looping.join().unwrap();
    }
}
