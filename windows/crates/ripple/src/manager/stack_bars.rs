//! Stack tab bar overlays: renders one Poimandres tab bar per multi-window stack container on
//! each active display and focuses the chosen window when a tab is clicked or hovered.

use ripple_core::layout_engine::{LayoutEvent, LayoutKind};
use ripple_core::window::{NativeId, WindowId};
use ripple_win32::stack_bar::{StackBar, StackBarSpec, StackTab};
use ripple_win32::window;

use super::Manager;

/// Short display label for a stacked window tab: its title, or its executable name as fallback.
fn tab_label(window_id: WindowId, native: NativeId) -> String {
    if let Some(title) = window::title_of(native) {
        let trimmed = title.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Some(report) = window::report(native)
        && let Some(exe) = report.info.exe.as_deref()
    {
        return exe.strip_suffix(".exe").unwrap_or(exe).to_owned();
    }
    format!("window {}", window_id.idx)
}

impl Manager {
    /// Synchronizes all floating stack tab bars with the current layout on every active display.
    pub(super) fn update_stack_bars(&mut self) {
        let settings = &self.config.settings.ui.stack_line;
        if self.dry_run || !settings.enabled || self.overview.is_some() {
            self.hide_stack_bars();
            return;
        }
        let select_on_hover = settings.hover.selects_on_hover();
        let base_reserve = settings.reserve();
        let gaps = self.config.settings.layout.gaps.scaled_for_displays(
            self.displays.iter().map(|display| (display.device.as_str(), display.scale)),
        );

        let mut specs = Vec::new();
        for display in &self.displays {
            if self.inactive.contains(&display.space)
                || self.engine.active_workspace_for_space_has_fullscreen(display.space)
            {
                continue;
            }
            let has_native_fullscreen = self.fullscreen.iter().any(|&native| {
                self.by_native
                    .get(&native)
                    .and_then(|id| self.windows.get(id))
                    .is_some_and(|managed| managed.space == display.space)
            });
            if has_native_fullscreen {
                continue;
            }
            let reserve = base_reserve.scaled(display.scale);
            let groups = self.engine.collect_group_containers(
                display.space,
                display.work_area,
                &gaps.effective_for_display(Some(&display.device)),
                reserve,
            );
            for group in groups {
                if group.window_ids.len() < 2 {
                    continue;
                }
                let horizontal = matches!(group.container_kind, LayoutKind::HorizontalStack);
                let frame = reserve.bar(group.frame, horizontal);
                if frame.is_empty() {
                    continue;
                }
                let mut tabs = Vec::with_capacity(group.window_ids.len());
                for (index, &wid) in group.window_ids.iter().enumerate() {
                    let Some(managed) = self.windows.get(&wid) else {
                        continue;
                    };
                    tabs.push(StackTab {
                        native: managed.native,
                        label: tab_label(wid, managed.native),
                        selected: index == group.selected_index,
                    });
                }
                if tabs.len() >= 2 {
                    specs.push(StackBarSpec {
                        frame,
                        horizontal,
                        scale: display.scale,
                        select_on_hover,
                        tabs,
                    });
                }
            }
        }

        let shown = specs.len();
        for (index, spec) in specs.into_iter().enumerate() {
            if index >= self.stack_bars.len() {
                let Some(bar) = StackBar::new() else {
                    break;
                };
                self.stack_bars.push(bar);
            }
            if let Some(bar) = self.stack_bars.get_mut(index) {
                bar.show(spec);
            }
        }
        // Hide any extra pooled bars that are no longer needed.
        for bar in self.stack_bars.iter_mut().skip(shown) {
            bar.hide();
        }
    }

    /// Hides every floating stack tab bar.
    pub(super) fn hide_stack_bars(&mut self) {
        for bar in &mut self.stack_bars {
            bar.hide();
        }
    }

    /// Focuses and raises the window represented by a clicked/hovered stack tab.
    pub(super) fn select_stack_tab(&mut self, native: NativeId) -> bool {
        let Some(&id) = self.by_native.get(&native) else {
            return false;
        };
        let Some(managed) = self.windows.get(&id) else {
            return false;
        };
        let space = managed.space;
        let _ = self.engine.handle_event(&mut self.store, LayoutEvent::WindowFocused(space, id));
        if !self.dry_run {
            window::focus(native);
        }
        self.last_active_space = Some(space);
        self.relayout();
        self.paint_borders();
        self.publish_changes();
        true
    }
}
