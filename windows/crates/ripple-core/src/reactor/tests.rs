use ripple_protocol::{
    Direction, DisplaySelector, ReactorCommand, RestoreScope, RestoreSource, RippleEvent,
    WindowClaimFlags, WorkspaceSelector,
};

use super::platform::{BorderStyle, FakePlatform};
use super::{Reactor, ReactorEvent, ReactorFlow};
use crate::commands::{ExecCmd, WmCmd, WmCommand};
use crate::common::config::{Config, ConfigDocument, HorizontalMouseWarp};
use crate::geometry::{Point, Rect, Size};
use crate::layout_engine::LayoutCommand;
use crate::model::reactor::Command;
use crate::model::window_store::ClaimOwner;
use crate::window::NativeId;

fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect { Rect::new(Point::new(x, y), Size::new(w, h)) }

fn load_config(toml: &str) -> Config { ConfigDocument::load(toml).unwrap().1 }

#[test]
fn workspace_layouts_match_full_query_and_filter_by_command_index() {
    let mut platform = FakePlatform::single_display();
    let mut reactor = Reactor::new(Config::default());
    reactor.start(&mut platform);
    let space = reactor.displays()[0].space;
    let engine = reactor.engine();
    let full =
        crate::query::workspaces(engine, reactor.window_store(), space, None, None, |_| None);
    let brief = crate::query::workspace_layouts(engine, space, None);
    assert!(brief.len() > 1);
    assert_eq!(brief.len(), full.len());
    assert_eq!(brief.iter().filter(|w| w.is_active).count(), 1);
    for (row, expected) in brief.iter().zip(full) {
        assert_eq!(row.id, expected.id);
        assert_eq!(row.index, expected.index);
        assert_eq!(row.name, expected.name);
        assert_eq!(row.layout_mode, expected.layout_mode);
        assert_eq!(row.is_active, expected.is_active);
        let one = crate::query::workspace_layouts(engine, space, Some(row.index));
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].id, row.id);
    }
    assert_eq!(
        crate::query::workspace_layouts(engine, space, Some(usize::MAX)).len(),
        0
    );
}

// Opt in with cargo test --release -p ripple-core workspace_query_cost -- --ignored --nocapture
// Keep wall-clock comparisons out of CI. No real windows, pipe traffic or rendering here.
#[test]
#[ignore = "release-mode workspace query microbenchmark"]
#[expect(
    clippy::print_stdout,
    reason = "report opt-in timing samples to the benchmark runner"
)]
fn workspace_query_cost() {
    use std::hint::black_box;
    use std::time::Instant;

    fn sample<T>(mut query: impl FnMut() -> T) -> u128 {
        let start = Instant::now();
        for _ in 0..1_000 {
            black_box(query());
        }
        start.elapsed().as_nanos() / 1_000
    }

    for count in [0, 8, 32] {
        let mut platform = FakePlatform::single_display();
        for id in 1..=count {
            platform.add_window(id, id, "editor.exe", "File", rect(10.0, 10.0, 500.0, 400.0));
        }
        let mut reactor = Reactor::new(Config::default());
        reactor.start(&mut platform);
        let space = reactor.displays()[0].space;
        let engine = reactor.engine();
        let full = || {
            crate::query::workspaces(engine, reactor.window_store(), space, None, None, |id| {
                reactor.window_data(&platform, id)
            })
        };
        let brief = || crate::query::workspace_layouts(engine, space, None);
        let windows: usize = full().iter().map(|w| w.window_count).sum();
        assert_eq!(windows, usize::try_from(count).unwrap());
        assert_eq!(full().len(), brief().len());
        let mut previous = Vec::new();
        let mut current = Vec::new();
        for _ in 0..11 {
            previous.push(sample(full));
            current.push(sample(brief));
        }
        previous.sort_unstable();
        current.sort_unstable();
        println!(
            "{windows} windows: full {} ns, metadata {} ns (median batch mean)",
            previous[5], current[5]
        );
    }
}

#[test]
fn tiles_two_windows_side_by_side_and_updates_focus_borders() {
    let mut platform = FakePlatform::single_display();
    platform.accent_color = Some((0x5d, 0xe4, 0xc7));
    let w1 = platform.add_window(1, 100, "editor.exe", "Editor", rect(10.0, 10.0, 500.0, 400.0));
    let w2 = platform.add_window(2, 101, "term.exe", "Terminal", rect(20.0, 20.0, 500.0, 400.0));
    platform.foreground = Some(w1);

    let mut reactor = Reactor::new(Config::default());
    reactor.start(&mut platform);

    let f1 = platform.frame_of(w1).unwrap();
    let f2 = platform.frame_of(w2).unwrap();
    assert!(f1.size.width > 800.0 && f2.size.width > 800.0);
    assert!(
        (f1.origin.x - f2.origin.x).abs() > 500.0,
        "two tiled windows should sit side by side: f1={f1:?}, f2={f2:?}"
    );
    assert!(
        platform
            .record
            .border_writes
            .iter()
            .any(|&(n, b)| n == w1 && b == BorderStyle::Color(0x5d, 0xe4, 0xc7)),
        "focused window takes the system accent color"
    );
}

#[test]
fn stubborn_window_clamping_its_size_is_not_rewritten_repeatedly() {
    let mut platform = FakePlatform::single_display();
    let w1 = platform.add_window(1, 10, "calc.exe", "Calculator", rect(0.0, 0.0, 400.0, 400.0));
    platform.windows.get_mut(&w1).unwrap().clamp_min = Some(Size::new(1950.0, 1080.0));

    let mut reactor = Reactor::new(Config::default());
    reactor.start(&mut platform);
    let writes_after_start = platform.record.frame_writes.len();
    assert_eq!(writes_after_start, 1);

    // An unrelated focus/title event must not spam set_frame again for the same unchanged target.
    reactor.handle(&mut platform, ReactorEvent::WindowTitleChanged(w1));
    assert_eq!(platform.record.frame_writes.len(), writes_after_start);
}

#[test]
fn monitor_disconnect_rehomes_windows_and_reconnect_restores_space_identity() {
    let mut platform = FakePlatform::dual_displays();
    let w_left = platform.add_window(1, 10, "a.exe", "Left", rect(100.0, 100.0, 600.0, 500.0));
    let w_right = platform.add_window(2, 11, "b.exe", "Right", rect(2100.0, 100.0, 600.0, 500.0));

    let mut reactor = Reactor::new(Config::default());
    reactor.start(&mut platform);

    let left_space = reactor.space_of_window(w_left).unwrap();
    let right_space = reactor.space_of_window(w_right).unwrap();
    assert_ne!(left_space, right_space);

    // Disconnect DISPLAY2; Windows moves w_right onto DISPLAY1.
    platform.displays.retain(|d| d.device != r"\\.\DISPLAY2");
    platform.windows.get_mut(&w_right).unwrap().report.info.frame = rect(50.0, 50.0, 600.0, 500.0);
    reactor.handle(&mut platform, ReactorEvent::DisplaysChanged);
    assert_eq!(reactor.space_of_window(w_right), Some(left_space));

    // Reconnect DISPLAY2: it regains its original SpaceId.
    platform.add_display(
        r"\\.\DISPLAY2",
        rect(1920.0, 0.0, 1920.0, 1080.0),
        1.25,
        144.0,
        false,
    );
    reactor.handle(&mut platform, ReactorEvent::DisplaysChanged);
    let reconnected =
        reactor.displays().iter().find(|d| d.device == r"\\.\DISPLAY2").unwrap().space;
    assert_eq!(reconnected, right_space);
}

#[test]
fn global_workspaces_seed_across_displays_and_honor_display_rules() {
    let config = load_config(
        r#"
        [settings]
        [keys]
        [virtual_workspaces]
        mode = "global"
        default_workspace_count = 4
        [[virtual_workspaces.workspace_rules]]
        workspace = 0
        display = ["right"]
        "#,
    );
    let mut platform = FakePlatform::dual_displays();
    let mut reactor = Reactor::new(config);
    reactor.start(&mut platform);

    let left = reactor.displays()[0].space;
    let right = reactor.displays()[1].space;
    let active_left = reactor.engine().workspaces().active_workspace(left).unwrap();
    let active_right = reactor.engine().workspaces().active_workspace(right).unwrap();
    assert_ne!(active_left, active_right);

    // Workspace 0 was pinned to the right display by workspace_rules.
    let right_workspaces = reactor.workspaces_data(&platform, right);
    assert!(right_workspaces.iter().any(|ws| ws.index == 0));
}

#[test]
fn taskbar_focus_unparks_hidden_window_unless_blacklisted() {
    let config = load_config(
        r#"
        [settings]
        auto_focus_blacklist = ["popup.exe"]
        [keys]
        "#,
    );
    let mut platform = FakePlatform::single_display();
    let w_app = platform.add_window(1, 10, "browser.exe", "Docs", rect(0.0, 0.0, 800.0, 600.0));
    let w_blk = platform.add_window(2, 11, "popup.exe", "Popup", rect(100.0, 0.0, 800.0, 600.0));
    platform.foreground = Some(w_app);

    let mut reactor = Reactor::new(config);
    reactor.start(&mut platform);
    let space = reactor.displays()[0].space;
    let ws0 = reactor.engine().workspaces().active_workspace(space).unwrap();

    // Switch to workspace 1; both windows are now on hidden workspace 0.
    reactor.run_command(
        &mut platform,
        WmCommand::Wm(WmCmd::SwitchToWorkspace(WorkspaceSelector::Index(1))),
    );
    assert_ne!(reactor.engine().workspaces().active_workspace(space), Some(ws0));

    // Focusing a blacklisted app must NOT switch workspaces.
    platform.foreground = Some(w_blk);
    reactor.handle(&mut platform, ReactorEvent::WindowFocused(w_blk));
    assert_ne!(reactor.engine().workspaces().active_workspace(space), Some(ws0));

    assert_eq!(reactor.engine().focused_window(), None);
    // Focusing a normal app (as from taskbar / Alt+Tab) switches back to workspace 0.
    platform.foreground = Some(w_app);
    reactor.handle(&mut platform, ReactorEvent::WindowFocused(w_app));
    assert_eq!(reactor.engine().workspaces().active_workspace(space), Some(ws0));
}

#[test]
fn cursor_on_empty_second_display_directs_workspace_commands_to_that_display() {
    let mut platform = FakePlatform::dual_displays();
    let w_left = platform.add_window(1, 10, "a.exe", "Left", rect(10.0, 10.0, 600.0, 500.0));
    platform.foreground = None;
    // Cursor sits on the empty right display.
    platform.cursor = Some(Point::new(2500.0, 500.0));

    let mut reactor = Reactor::new(Config::default());
    reactor.start(&mut platform);
    let left = reactor.space_of_window(w_left).unwrap();
    let right = reactor.displays()[1].space;
    let left_before = reactor.engine().workspaces().active_workspace(left).unwrap();
    let right_before = reactor.engine().workspaces().active_workspace(right).unwrap();

    reactor.run_command(
        &mut platform,
        WmCommand::Wm(WmCmd::SwitchToWorkspace(WorkspaceSelector::Index(1))),
    );
    assert_eq!(
        reactor.engine().workspaces().active_workspace(left),
        Some(left_before)
    );
    assert_ne!(
        reactor.engine().workspaces().active_workspace(right),
        Some(right_before)
    );
}

#[test]
fn multi_monitor_commands_move_windows_workspaces_focus_and_cursor() {
    let mut platform = FakePlatform::dual_displays();
    let w1 = platform.add_window(1, 10, "a.exe", "One", rect(10.0, 10.0, 600.0, 500.0));
    platform.foreground = Some(w1);

    let mut reactor = Reactor::new(Config::default());
    reactor.start(&mut platform);
    let left = reactor.displays()[0].space;
    let right = reactor.displays()[1].space;
    assert_eq!(reactor.space_of_window(w1), Some(left));

    // Move window to the right display.
    reactor.run_command(
        &mut platform,
        WmCommand::ReactorCommand(Command::Reactor(ReactorCommand::MoveWindowToDisplay {
            selector: DisplaySelector::Direction(Direction::Right),
            window_id: None,
        })),
    );
    assert_eq!(reactor.space_of_window(w1), Some(right));
    assert!(platform.frame_of(w1).unwrap().origin.x >= 1920.0);

    // Wrap workspace back to the left display using wrap_around = true.
    reactor.run_command(
        &mut platform,
        WmCommand::ReactorCommand(Command::Reactor(ReactorCommand::MoveWorkspaceToDisplay {
            selector: DisplaySelector::Direction(Direction::Right),
            wrap_around: true,
        })),
    );
    assert_eq!(reactor.space_of_window(w1), Some(left));

    // MoveMouseToDisplay moves cursor to right display's center.
    reactor.run_command(
        &mut platform,
        WmCommand::ReactorCommand(Command::Reactor(ReactorCommand::MoveMouseToDisplay(
            DisplaySelector::Index(1),
        ))),
    );
    assert_eq!(platform.cursor, Some(Point::new(2880.0, 540.0)));
}

#[test]
fn cross_monitor_drag_moves_window_to_cursor_display() {
    let mut platform = FakePlatform::dual_displays();
    let w1 = platform.add_window(1, 10, "a.exe", "One", rect(10.0, 10.0, 800.0, 600.0));
    let mut reactor = Reactor::new(Config::default());
    reactor.start(&mut platform);
    let right = reactor.displays()[1].space;

    reactor.handle(&mut platform, ReactorEvent::MoveSizeStarted(w1));
    // User drags window across onto the right display (same size, moved origin, cursor on right).
    let start = platform.frame_of(w1).unwrap();
    platform.windows.get_mut(&w1).unwrap().report.info.frame =
        Rect::new(Point::new(2000.0, 100.0), start.size);
    platform.cursor = Some(Point::new(2400.0, 300.0));
    reactor.handle(&mut platform, ReactorEvent::MoveSizeEnded(w1));

    assert_eq!(reactor.space_of_window(w1), Some(right));
}

#[test]
fn window_claims_exclude_windows_suppress_ffm_and_release_on_disconnect() {
    let mut config = Config::default();
    config.settings.focus_follows_mouse = true;

    let mut platform = FakePlatform::single_display();
    let w1 = platform.add_window(1, 10, "a.exe", "One", rect(0.0, 0.0, 600.0, 500.0));
    let w2 = platform.add_window(2, 11, "b.exe", "Two", rect(700.0, 0.0, 600.0, 500.0));
    platform.foreground = Some(w1);

    let mut reactor = Reactor::new(config);
    reactor.start(&mut platform);

    let id1: ripple_protocol::WindowId = reactor.window_id_for(w1).unwrap().into();
    let owner_a = ClaimOwner(1);
    let owner_b = ClaimOwner(2);

    // Unsupported flag bits are rejected.
    let bad_flags = WindowClaimFlags::from_bits_retain(0x8000_0000);
    assert!(reactor.claim_window(&mut platform, owner_a, id1, bad_flags).is_err());

    // Claiming succeeds, excludes w1, and blocks owner_b.
    reactor
        .claim_window(
            &mut platform,
            owner_a,
            id1,
            WindowClaimFlags::SUPPRESS_FOCUS_FOLLOWS_MOUSE,
        )
        .unwrap();
    assert!(reactor.is_claimed(w1));
    assert!(reactor.window_id_for(w1).is_none());
    assert!(
        reactor
            .claim_window(&mut platform, owner_b, id1, WindowClaimFlags::empty())
            .is_err()
    );
    assert!(reactor.release_window(&mut platform, owner_b, id1).is_err());

    // While claimed w1 has focus, pointer_over(w2) must NOT steal focus.
    platform.clear_record();
    platform.foreground = Some(w1);
    reactor.handle(&mut platform, ReactorEvent::PointerOver(w2));
    assert_eq!(platform.record.focuses.len(), 0);

    // Re-claiming by same owner updates flags idempotently.
    reactor
        .claim_window(&mut platform, owner_a, id1, WindowClaimFlags::empty())
        .unwrap();

    // Disconnecting owner_a releases the claim and re-admits w1.
    reactor.release_claims_for(&mut platform, owner_a);
    assert!(!reactor.is_claimed(w1));
    assert!(reactor.window_id_for(w1).is_some());

    // Releasing an unclaimed window is idempotent.
    reactor.release_window(&mut platform, owner_a, id1).unwrap();
}

#[test]
fn transient_focus_guard_blocks_focus_follows_mouse_over_dialogs() {
    let mut config = Config::default();
    config.settings.focus_follows_mouse = true;

    let mut platform = FakePlatform::single_display();
    let w1 = platform.add_window(1, 10, "a.exe", "Main", rect(0.0, 0.0, 600.0, 500.0));
    let dialog = platform.add_window(2, 10, "a.exe", "Open", rect(200.0, 200.0, 400.0, 300.0));
    let dialog_win = platform.windows.get_mut(&dialog).unwrap();
    dialog_win.report.manageable = false;
    dialog_win.report.info.is_standard = false;
    dialog_win.report.info.class = Some("#32770".to_owned());

    let mut reactor = Reactor::new(config);
    reactor.start(&mut platform);
    assert!(reactor.transients().is_active_transient(dialog));

    platform.clear_record();
    platform.foreground = Some(dialog);
    reactor.handle(&mut platform, ReactorEvent::PointerOver(w1));
    assert_eq!(
        platform.record.focuses.len(),
        0,
        "FFM must not steal focus from a dialog"
    );
}

#[test]
fn stacked_display_horizontal_warp_moves_cursor_between_displays() {
    let mut config = Config::default();
    config.settings.horizontal_mouse_warp = Some(HorizontalMouseWarp::TopToBottom);

    let mut platform = FakePlatform::default();
    platform.add_display("top", rect(0.0, -1080.0, 1920.0, 1080.0), 1.0, 60.0, false);
    platform.add_display("bottom", rect(0.0, 0.0, 1920.0, 1080.0), 1.0, 60.0, true);

    let mut reactor = Reactor::new(config);
    reactor.start(&mut platform);

    reactor.handle(
        &mut platform,
        ReactorEvent::PointerMoved(Point::new(1920.0, -540.0)),
    );
    assert_eq!(platform.cursor, Some(Point::new(4.0, 540.0)));
}

#[test]
fn fullscreen_windows_are_left_alone_until_they_leave_fullscreen() {
    let mut platform = FakePlatform::single_display();
    let game = platform.add_window(1, 50, "game.exe", "Game", rect(0.0, 0.0, 1920.0, 1080.0));
    platform.windows.get_mut(&game).unwrap().report.fullscreen = true;

    let mut reactor = Reactor::new(Config::default());
    reactor.start(&mut platform);
    assert!(reactor.window_id_for(game).is_none());

    // Game exits fullscreen and notifies move: now managed and tiled.
    platform.windows.get_mut(&game).unwrap().report.fullscreen = false;
    reactor.handle(&mut platform, ReactorEvent::WindowMoved(game));
    assert!(reactor.window_id_for(game).is_some());
}

#[test]
fn binding_modes_switch_emit_events_and_fallback_on_config_reload() {
    let config = load_config(
        r#"
        [settings]
        [keys]
        "Hyper + R" = { binding_mode = "resize" }
        [binding_modes.resize]
        "Escape" = { binding_mode = "default" }
        "#,
    );
    let mut platform = FakePlatform::single_display();
    let mut reactor = Reactor::new(config);
    reactor.start(&mut platform);
    let _ = reactor.drain_events();

    reactor.run_command(
        &mut platform,
        WmCommand::Wm(WmCmd::BindingMode("resize".to_owned())),
    );
    assert_eq!(reactor.binding_mode(), "resize");
    assert!(
        reactor.drain_events().contains(&RippleEvent::BindingModeChanged {
            mode: "resize".to_owned(),
            previous_mode: "default".to_owned(),
        })
    );

    // Unknown mode is ignored.
    reactor.run_command(
        &mut platform,
        WmCommand::Wm(WmCmd::BindingMode("bogus".to_owned())),
    );
    assert_eq!(reactor.binding_mode(), "resize");

    // Reloading a config without `resize` falls back to `default`.
    reactor.reload_config(&mut platform, Config::default()).unwrap();
    assert_eq!(reactor.binding_mode(), "default");
}

#[test]
fn save_and_restore_layout_and_platform_actions_work_headlessly() {
    let mut platform = FakePlatform::single_display();
    let w1 = platform.add_window(1, 10, "a.exe", "One", rect(0.0, 0.0, 600.0, 500.0));
    platform.foreground = Some(w1);

    let mut reactor = Reactor::new(Config::default());
    reactor.start(&mut platform);

    let dir = tempfile::tempdir().unwrap();
    let snapshot = dir.path().join("layout.ron");
    reactor.run_command(
        &mut platform,
        WmCommand::ReactorCommand(Command::Reactor(ReactorCommand::SaveLayout {
            path: snapshot.clone(),
        })),
    );
    assert!(snapshot.exists());

    reactor.run_command(
        &mut platform,
        WmCommand::ReactorCommand(Command::Reactor(ReactorCommand::RestoreLayout {
            path: snapshot,
            scope: RestoreScope::Space,
            source: RestoreSource::SavedActiveSpace,
        })),
    );
    reactor.run_command(
        &mut platform,
        WmCommand::ReactorCommand(Command::Reactor(ReactorCommand::OpenSettings)),
    );
    reactor.run_command(
        &mut platform,
        WmCommand::Wm(WmCmd::Exec(ExecCmd::String("wt.exe".to_owned()))),
    );
    reactor.run_command(&mut platform, WmCommand::Wm(WmCmd::CloseWindow));
    reactor.run_command(
        &mut platform,
        WmCommand::ReactorCommand(Command::Layout(LayoutCommand::ToggleStack)),
    );

    assert_eq!(platform.record.settings_opens, 1);
    assert_eq!(platform.record.execs.len(), 1);
    assert_eq!(platform.record.closes, vec![NativeId::new(1)]);
    assert_eq!(
        reactor.run_command(
            &mut platform,
            WmCommand::ReactorCommand(Command::Reactor(ReactorCommand::SaveAndExit)),
        ),
        ReactorFlow::Quit
    );
}

#[test]
fn floating_windows_keep_user_dragged_position_and_toggle_back_into_tiling() {
    let mut platform = FakePlatform::single_display();
    let w1 = platform.add_window(1, 10, "a.exe", "One", rect(10.0, 10.0, 600.0, 500.0));
    let w2 = platform.add_window(2, 11, "b.exe", "Two", rect(20.0, 20.0, 600.0, 500.0));
    platform.foreground = Some(w1);

    let mut reactor = Reactor::new(Config::default());
    reactor.start(&mut platform);

    // Float w1; w2 expands to occupy the workspace while w1 stays floating.
    reactor.run_command(
        &mut platform,
        WmCommand::ReactorCommand(Command::Layout(LayoutCommand::ToggleWindowFloating)),
    );
    let id1 = reactor.window_id_for(w1).unwrap();
    assert!(reactor.engine().is_window_floating(id1));
    assert!(platform.frame_of(w2).unwrap().size.width > 1800.0);

    // Dragging the floating window stores its new position instead of snapping back.
    reactor.handle(&mut platform, ReactorEvent::MoveSizeStarted(w1));
    let moved = rect(320.0, 220.0, 640.0, 480.0);
    platform.windows.get_mut(&w1).unwrap().report.info.frame = moved;
    reactor.handle(&mut platform, ReactorEvent::MoveSizeEnded(w1));
    assert_eq!(platform.frame_of(w1), Some(moved));

    // Toggling float off re-tiles w1 alongside w2.
    reactor.run_command(
        &mut platform,
        WmCommand::ReactorCommand(Command::Layout(LayoutCommand::ToggleWindowFloating)),
    );
    assert!(!reactor.engine().is_window_floating(id1));
    assert!(platform.frame_of(w2).unwrap().size.width < 1200.0);
}

#[test]
fn workspace_navigation_move_window_and_space_activation_toggle() {
    let mut platform = FakePlatform::single_display();
    let w1 = platform.add_window(1, 10, "a.exe", "One", rect(0.0, 0.0, 600.0, 500.0));
    let w2 = platform.add_window(2, 11, "b.exe", "Two", rect(10.0, 0.0, 600.0, 500.0));
    platform.foreground = Some(w1);

    let mut reactor = Reactor::new(Config::default());
    reactor.start(&mut platform);
    let space = reactor.displays()[0].space;
    let initial_ws = reactor.engine().workspaces().active_workspace(space).unwrap();

    // Move w1 to workspace 1: w1 parks to the hide corner, w2 stays tiled on initial_ws.
    reactor.run_command(
        &mut platform,
        WmCommand::Wm(WmCmd::MoveWindowToWorkspace(WorkspaceSelector::Index(1))),
    );
    assert_eq!(
        reactor.engine().workspaces().active_workspace(space),
        Some(initial_ws)
    );
    assert!(platform.frame_of(w1).unwrap().origin.x > 1800.0);
    assert!(platform.frame_of(w2).unwrap().origin.x < 100.0);

    // Switch next/last and verify visibility.
    reactor.run_command(&mut platform, WmCommand::Wm(WmCmd::NextWorkspace));
    let ws1 = reactor.engine().workspaces().active_workspace(space).unwrap();
    assert_ne!(ws1, initial_ws);
    assert!(platform.frame_of(w1).unwrap().origin.x < 100.0);
    assert!(platform.frame_of(w2).unwrap().origin.x > 1800.0);

    reactor.run_command(&mut platform, WmCommand::Wm(WmCmd::SwitchToLastWorkspace));
    assert_eq!(
        reactor.engine().workspaces().active_workspace(space),
        Some(initial_ws)
    );

    // FocusWindow on w1 (which lives on ws1) automatically switches to ws1 and focuses w1.
    let proto_id1: ripple_protocol::WindowId = reactor.window_id_for(w1).unwrap().into();
    reactor.run_command(
        &mut platform,
        WmCommand::ReactorCommand(Command::Reactor(ReactorCommand::FocusWindow {
            window_id: proto_id1,
            native_id: None,
        })),
    );
    assert_eq!(reactor.engine().workspaces().active_workspace(space), Some(ws1));
    assert_eq!(platform.foreground, Some(w1));

    // ToggleSpaceActivated pauses tiling on this space until toggled again.
    reactor.run_command(&mut platform, WmCommand::Wm(WmCmd::ToggleSpaceActivated));
    let w3 = platform.add_window(3, 12, "c.exe", "Three", rect(50.0, 50.0, 400.0, 300.0));
    reactor.handle(&mut platform, ReactorEvent::WindowShown(w3));
    assert_eq!(platform.frame_of(w3), Some(rect(50.0, 50.0, 400.0, 300.0)));

    reactor.run_command(&mut platform, WmCommand::Wm(WmCmd::ToggleSpaceActivated));
    assert!(platform.frame_of(w3).unwrap().size.width > 800.0);
}

#[test]
fn window_destroy_minimize_restore_and_queries_stay_consistent() {
    let mut platform = FakePlatform::dual_displays();
    let w1 = platform.add_window(1, 10, "a.exe", "One", rect(10.0, 10.0, 600.0, 500.0));
    let w2 = platform.add_window(2, 11, "b.exe", "Two", rect(20.0, 10.0, 600.0, 500.0));
    platform.foreground = Some(w1);

    let mut reactor = Reactor::new(Config::default());
    reactor.start(&mut platform);

    // Minimize w1 -> removed from tiling, w2 takes full width and receives fallback focus.
    platform.windows.get_mut(&w1).unwrap().report.info.is_minimized = true;
    reactor.handle(&mut platform, ReactorEvent::WindowMinimized(w1));
    assert!(reactor.window_id_for(w1).is_none());
    assert!(platform.frame_of(w2).unwrap().size.width > 1800.0);
    assert_eq!(platform.foreground, Some(w2));

    // Restore w1 -> re-admitted and tiled again.
    platform.windows.get_mut(&w1).unwrap().report.info.is_minimized = false;
    reactor.handle(&mut platform, ReactorEvent::WindowRestored(w1));
    assert!(reactor.window_id_for(w1).is_some());
    assert!(platform.frame_of(w2).unwrap().size.width < 1200.0);

    // Destroy w1 -> permanently released and queries reflect 1 managed window & 2 displays.
    platform.windows.remove(&w1);
    reactor.handle(&mut platform, ReactorEvent::WindowDestroyed(w1));
    assert!(reactor.window_id_for(w1).is_none());
    assert_eq!(reactor.windows_data(&platform, None).len(), 1);
    assert_eq!(reactor.displays_data(&platform).len(), 2);

    // FocusDisplay onto empty right display warps cursor there without crashing.
    reactor.run_command(
        &mut platform,
        WmCommand::ReactorCommand(Command::Reactor(ReactorCommand::FocusDisplay(
            DisplaySelector::Index(1),
        ))),
    );
    assert_eq!(platform.cursor, Some(Point::new(2880.0, 540.0)));
}

#[test]
fn mouse_follows_focus_centers_cursor_on_directional_focus() {
    let mut config = Config::default();
    config.settings.mouse_follows_focus = true;

    let mut platform = FakePlatform::single_display();
    let w1 = platform.add_window(1, 10, "a.exe", "Left", rect(10.0, 10.0, 600.0, 500.0));
    let w2 = platform.add_window(2, 11, "b.exe", "Right", rect(700.0, 10.0, 600.0, 500.0));
    platform.foreground = Some(w1);

    let mut reactor = Reactor::new(config);
    reactor.start(&mut platform);

    reactor.run_command(
        &mut platform,
        WmCommand::ReactorCommand(Command::Layout(LayoutCommand::MoveFocus(Direction::Right))),
    );
    assert_eq!(platform.foreground, Some(w2));
    let f2 = platform.frame_of(w2).unwrap();
    let center = Point::new(
        f2.origin.x + f2.size.width / 2.0,
        f2.origin.y + f2.size.height / 2.0,
    );
    assert_eq!(platform.cursor, Some(center));
}

#[test]
fn transaction_manager_records_and_clears_inflight_targets() {
    use super::transaction::TransactionManager;
    use crate::model::tx_store::TransactionId;

    let mgr = TransactionManager::default();
    let id = NativeId::new(42);
    let target = rect(100.0, 200.0, 800.0, 600.0);

    let tx = mgr.record_write(id, target);
    assert_eq!(mgr.last_txid(id), tx);
    assert_eq!(mgr.target_frame(id), Some(target));

    // Updating to a newer transaction supersedes the previous one.
    let target2 = rect(50.0, 50.0, 900.0, 700.0);
    let tx2 = mgr.record_write(id, target2);
    assert_ne!(tx, tx2);
    assert_ne!(tx2, TransactionId::default());

    // Stale clear does not erase the newer target.
    mgr.clear_target_if_current(id, tx);
    assert_eq!(mgr.target_frame(id), Some(target2));

    // Current clear removes the target while keeping the last txid.
    mgr.clear_target_if_current(id, tx2);
    assert_eq!(mgr.target_frame(id), None);
    assert_eq!(mgr.last_txid(id), tx2);

    mgr.remove_for_window(id);
    assert_eq!(mgr.target_frame(id), None);
}

#[test]
fn empty_workspace_keeps_the_command_on_the_original_display() {
    let mut platform = FakePlatform::dual_displays();
    let win = platform.add_window(1, 10, "test.exe", "Left", rect(0., 0., 500., 500.));
    platform.foreground = Some(win);
    platform.cursor = Some(Point::new(2500., 100.));
    let mut reactor = Reactor::new(Config::default());
    reactor.start(&mut platform);
    let left = reactor.space_of_window(win).unwrap();
    for round in 0..4 {
        reactor.run_command(
            &mut platform,
            WmCommand::Wm(WmCmd::SwitchToWorkspace(WorkspaceSelector::Index(1))),
        );
        assert_eq!(reactor.active_space(&platform), Some(left));
        assert_eq!(reactor.engine().focused_window(), None);
        assert!(platform.frame_of(win).unwrap().origin.y >= 1079.);
        let back = if round % 2 == 0 {
            WmCmd::SwitchToLastWorkspace
        } else {
            WmCmd::SwitchToWorkspace(WorkspaceSelector::Index(0))
        };
        reactor.run_command(&mut platform, WmCommand::Wm(back));
        assert_eq!(reactor.engine().workspaces().active_workspace_idx(left), Some(0));
        assert!(platform.frame_of(win).unwrap().origin.x < 100.);
        assert_eq!(reactor.engine().focused_window(), reactor.window_id_for(win));
    }
}

#[test]
fn delayed_focus_cannot_reverse_a_workspace_command() {
    let mut platform = FakePlatform::single_display();
    let a = platform.add_window(1, 10, "a.exe", "A", rect(0., 0., 500., 500.));
    let b = platform.add_window(2, 11, "b.exe", "B", rect(20., 0., 500., 500.));
    platform.foreground = Some(a);
    let mut reactor = Reactor::new(Config::default());
    reactor.start(&mut platform);
    let space = reactor.space_of_window(a).unwrap();
    reactor.run_command(
        &mut platform,
        WmCommand::Wm(WmCmd::MoveWindowToWorkspace(WorkspaceSelector::Index(1))),
    );
    assert_eq!(platform.foreground, Some(b));
    reactor.handle(&mut platform, ReactorEvent::WindowFocused(a));
    assert_eq!(
        reactor.engine().workspaces().active_workspace_idx(space),
        Some(0)
    );
    assert_eq!(reactor.engine().focused_window(), reactor.window_id_for(b));
    platform.foreground = Some(a);
    reactor.handle(&mut platform, ReactorEvent::WindowFocused(a));
    assert_eq!(
        reactor.engine().workspaces().active_workspace_idx(space),
        Some(1)
    );
}

#[test]
fn return_from_populated_workspace_while_native_activation_is_delayed() {
    let mut platform = FakePlatform::dual_displays();
    let a = platform.add_window(1, 10, "a.exe", "A", rect(0., 0., 500., 500.));
    let b = platform.add_window(2, 11, "b.exe", "B", rect(20., 0., 500., 500.));
    platform.foreground = Some(a);
    let mut reactor = Reactor::new(Config::default());
    reactor.start(&mut platform);
    let left = reactor.space_of_window(a).unwrap();
    reactor.run_command(
        &mut platform,
        WmCommand::Wm(WmCmd::MoveWindowToWorkspace(WorkspaceSelector::Index(1))),
    );
    for round in 0..4 {
        reactor.run_command(
            &mut platform,
            WmCommand::Wm(WmCmd::SwitchToWorkspace(WorkspaceSelector::Index(1))),
        );
        assert_eq!(reactor.engine().focused_window(), reactor.window_id_for(a));
        // The destination is visible before Windows confirms activation.
        platform.foreground = Some(b);
        platform.cursor = Some(Point::new(2500., 100.));
        let back = if round % 2 == 0 {
            WmCmd::SwitchToLastWorkspace
        } else {
            WmCmd::SwitchToWorkspace(WorkspaceSelector::Index(0))
        };
        reactor.run_command(&mut platform, WmCommand::Wm(back));
        assert_eq!(reactor.engine().workspaces().active_workspace_idx(left), Some(0));
        assert_eq!(reactor.engine().focused_window(), reactor.window_id_for(b));
        assert!(platform.frame_of(a).unwrap().origin.y >= 1079.);
        assert!(platform.frame_of(b).unwrap().origin.y < 100.);
    }
}

#[test]
fn numbered_workspace_shortcuts_match_overview_and_restore_the_original_window() {
    let config = Config::default();
    let binding = |chord: &str| {
        let key = chord.parse::<crate::hotkey::Hotkey>().unwrap();
        config
            .keys
            .iter()
            .find(|(k, _)| *k == key)
            .unwrap_or_else(|| panic!("missing {chord}"))
            .1
            .clone()
    };
    for populated in [false, true] {
        let mut platform = FakePlatform::dual_displays();
        let original = platform.add_window(1, 10, "a.exe", "A", rect(0., 0., 500., 500.));
        let other = platform.add_window(2, 11, "b.exe", "B", rect(2000., 0., 500., 500.));
        let moved =
            populated.then(|| platform.add_window(3, 12, "c.exe", "C", rect(0., 0., 500., 500.)));
        platform.foreground = moved.or(Some(original));
        let mut reactor = Reactor::new(config.clone());
        reactor.start(&mut platform);
        let left = reactor.space_of_window(original).unwrap();
        let right = reactor.space_of_window(other).unwrap();
        assert_ne!(left, right);
        let other_frame = platform.frame_of(other);
        if populated {
            reactor.run_command(&mut platform, binding("Hyper + Shift + 2"));
        }
        let initial = platform.frame_of(original);
        for number in [1, 2, 1, 3, 4, 0] {
            platform.cursor = Some(Point::new(2500., 100.));
            reactor.run_command(&mut platform, binding(&format!("Hyper + {number}")));
            let workspaces = reactor.engine().workspaces();
            assert_eq!(
                workspaces.active_workspace_idx(left),
                Some(u64::saturating_sub(number, 1)),
                "Caps Lock + {number}"
            );
            assert_eq!(workspaces.active_workspace_idx(right), Some(0));
            assert_eq!(platform.frame_of(other), other_frame);
            if number <= 1 {
                assert_eq!(platform.frame_of(original), initial);
                assert_eq!(
                    reactor.engine().focused_window(),
                    reactor.window_id_for(original)
                );
            } else {
                assert!(platform.frame_of(original).unwrap().origin.y >= 1079.);
                if number == 2
                    && let Some(dest) = moved
                {
                    assert_eq!(reactor.engine().focused_window(), reactor.window_id_for(dest));
                    assert!(platform.frame_of(dest).unwrap().origin.y < 100.);
                }
            }
        }
    }
}

#[test]
fn restored_layout_still_unparks_windows_on_return() {
    let mut platform = FakePlatform::dual_displays();
    let left = platform.add_window(1, 10, "a.exe", "Left", rect(0., 0., 600., 500.));
    let right = platform.add_window(2, 11, "b.exe", "Right", rect(2000., 0., 600., 500.));
    platform.foreground = Some(right);
    let mut reactor = Reactor::new(Config::default());
    reactor.start(&mut platform);
    let left_frame = platform.frame_of(left);
    let right_frame = platform.frame_of(right);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("displays.ron");
    let command = |cmd| WmCommand::ReactorCommand(Command::Reactor(cmd));
    // Move a window after saving to prove restore actually reattaches it to the saved tile.
    reactor.run_command(
        &mut platform,
        command(ReactorCommand::SaveLayout { path: path.clone() }),
    );
    assert!(path.exists());
    reactor.run_command(
        &mut platform,
        WmCommand::Wm(WmCmd::MoveWindowToWorkspace(WorkspaceSelector::Index(1))),
    );
    assert_ne!(platform.frame_of(right), right_frame);
    reactor.run_command(
        &mut platform,
        command(ReactorCommand::RestoreLayout {
            path,
            scope: RestoreScope::Displays,
            source: RestoreSource::SavedActiveSpace,
        }),
    );
    assert_eq!(platform.frame_of(right), right_frame);
    platform.foreground = Some(right);
    for index in [1, 0] {
        reactor.run_command(
            &mut platform,
            WmCommand::Wm(WmCmd::SwitchToWorkspace(WorkspaceSelector::Index(index))),
        );
        assert_eq!(platform.frame_of(left), left_frame);
        if index == 1 {
            assert_ne!(platform.frame_of(right), right_frame);
        }
    }
    assert_eq!(platform.frame_of(right), right_frame);
    assert_eq!(reactor.engine().focused_window(), reactor.window_id_for(right));
    assert_eq!(reactor.store.tracked_window_count(), 2);
    reactor.handle(&mut platform, ReactorEvent::WindowDestroyed(right));
    assert_eq!(reactor.store.tracked_window_count(), 1);
}
