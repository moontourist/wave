//! Platform-free state and schema-driven editing for ripple's settings window.
//!
//! Each section reads its fields from [`ConfigSchema`] metadata, turns labels into lowercase plain
//! words, tracks unsaved changes, and validates edits against [`ConfigDocument`] before saving.

use crate::common::config::{
    BorderSettings, CapsLockSettings, Config, ConfigDocument, ConfigField, ConfigSchema,
    ConfigSource, DragDropSettings, FieldKind, FieldValue, InnerGaps, LayoutSettings,
    MasterStackSettings, MissionControlSettings, OuterGaps, ScrollingLayoutSettings, Settings,
    StackSettings, VirtualWorkspaceSettings,
};

/// A sidebar category in the settings window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SectionId {
    /// Motion, focus behavior, caps lock, and gaps.
    General,
    /// Default layout mode and per-layout tuning.
    Layouts,
    /// Virtual workspace behavior.
    Workspaces,
    /// Focused and unfocused window borders.
    Borders,
    /// Workspace overview settings.
    Overview,
    /// Drag-and-drop tiling settings.
    DragDrop,
}

impl SectionId {
    /// Every section in sidebar order, with its lowercase title.
    pub const ALL: &'static [(Self, &'static str)] = &[
        (Self::General, "general"),
        (Self::Layouts, "layouts"),
        (Self::Workspaces, "workspaces"),
        (Self::Borders, "borders"),
        (Self::Overview, "overview"),
        (Self::DragDrop, "drag & drop"),
    ];

    /// The zero-based index of this section in [`Self::ALL`].
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::General => 0,
            Self::Layouts => 1,
            Self::Workspaces => 2,
            Self::Borders => 3,
            Self::Overview => 4,
            Self::DragDrop => 5,
        }
    }

    /// The lowercase section title.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Layouts => "layouts",
            Self::Workspaces => "workspaces",
            Self::Borders => "borders",
            Self::Overview => "overview",
            Self::DragDrop => "drag & drop",
        }
    }
}

/// The editable value and control type of one setting row.
#[derive(Clone, Debug, PartialEq)]
pub enum RowControl {
    /// A `[ ]` / `[x]` boolean toggle.
    Bool(bool),
    /// Bracketed choices (`[a] [b] [c]`) with one selected index.
    Choice {
        /// Selected choice index.
        selected: usize,
        /// Lowercase choice labels.
        options: Vec<String>,
    },
    /// A numeric value adjusted with `[-]` / `[+]`.
    Number {
        /// Current numeric value (in schema units).
        value: f64,
        /// Whether only integers are accepted.
        integer: bool,
        /// Optional unit suffix (such as `"pt"`, `"s"`, `"%"`).
        unit: &'static str,
        /// Small step size.
        step: f64,
    },
    /// A short editable string (for example `#5de4c7` or `system`).
    Text(String),
}

/// One row displayed in the settings pane.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingRow {
    /// Lowercase group box heading this row belongs to.
    pub group: String,
    /// Lowercase setting label.
    pub title: String,
    /// Plain help text from the field's doc comment.
    pub help: String,
    /// Whether the setting is active given its parent toggle.
    pub enabled: bool,
    /// The current control and value.
    pub control: RowControl,
}

/// Tone for the bottom status bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusKind {
    /// Neutral hint or help message.
    Info,
    /// Saved or reloaded successfully.
    Ok,
    /// Validation or I/O error.
    Error,
}

/// Status bar text and severity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusMessage {
    /// Severity for color token selection.
    pub kind: StatusKind,
    /// Lowercase plain message.
    pub text: String,
}

/// Internal binding between a displayed row and its accessor inside [`ConfigSource`].
enum FieldBinding {
    Settings(&'static ConfigField<Settings>),
    CapsLock(&'static ConfigField<CapsLockSettings>),
    InnerGaps(&'static ConfigField<InnerGaps>),
    OuterGaps(&'static ConfigField<OuterGaps>),
    Layout(&'static ConfigField<LayoutSettings>),
    Scrolling(&'static ConfigField<ScrollingLayoutSettings>),
    MasterStack(&'static ConfigField<MasterStackSettings>),
    Stack(&'static ConfigField<StackSettings>),
    Workspaces(&'static ConfigField<VirtualWorkspaceSettings>),
    Borders(&'static ConfigField<BorderSettings>),
    Overview(&'static ConfigField<MissionControlSettings>),
    DragDrop(&'static ConfigField<DragDropSettings>),
}

/// Chooses a sensible increment step for a numeric schema field.
fn number_step(key: &str, integer: bool, unit: &str, scale: f64) -> f64 {
    if integer {
        return 1.0;
    }
    if key.contains("duration") || unit == "s" {
        return 0.05;
    }
    if key.contains("fraction") || key.contains("ratio") || key.contains("width") && scale > 1.0 {
        return 0.05;
    }
    if key.contains("fps") {
        return 10.0;
    }
    0.5
}

/// Builds a [`SettingRow`] from a typed [`ConfigField`] and its value.
fn build_row<T: ConfigSchema>(
    group_override: &str,
    field: &'static ConfigField<T>,
    target: &T,
) -> Option<SettingRow> {
    let read = field.read?;
    let value = read(target);
    let enabled = field.enabled.is_none_or(|check| check(target));
    let control = match (field.kind, value) {
        (FieldKind::Bool, FieldValue::Bool(flag)) => RowControl::Bool(flag),
        (FieldKind::Choice(choices), FieldValue::Choice(selected)) => RowControl::Choice {
            selected,
            options: choices.iter().map(|(label, _)| label.to_lowercase()).collect(),
        },
        (FieldKind::Number { integer }, FieldValue::Number(number)) => RowControl::Number {
            value: number,
            integer,
            unit: field.unit,
            step: number_step(field.key, integer, field.unit, field.scale),
        },
        (FieldKind::Text, FieldValue::Text(text)) => RowControl::Text(text),
        (
            FieldKind::Custom
            | FieldKind::Bool
            | FieldKind::Choice(_)
            | FieldKind::Number { .. }
            | FieldKind::Text,
            _,
        ) => {
            return None;
        }
    };
    let group = if group_override.is_empty() {
        field.group.to_lowercase()
    } else {
        group_override.to_owned()
    };
    let help = field.help.lines().next().unwrap_or("").trim().to_owned();
    Some(SettingRow {
        group,
        title: field.title.to_lowercase(),
        help,
        enabled,
        control,
    })
}

/// Collects every editable (non-custom) schema field from `T`.
fn push_schema<T: ConfigSchema>(
    out: &mut Vec<(String, FieldBinding)>,
    group: &str,
    wrap: fn(&'static ConfigField<T>) -> FieldBinding,
) {
    for field in T::fields() {
        if field.read.is_some() && field.write.is_some() && !matches!(field.kind, FieldKind::Custom)
        {
            out.push((group.to_owned(), wrap(field)));
        }
    }
}

/// Returns the ordered list of field bindings for `section`.
fn bindings_for(section: SectionId) -> Vec<(String, FieldBinding)> {
    let mut list = Vec::new();
    match section {
        SectionId::General => {
            push_schema(&mut list, "motion & focus", FieldBinding::Settings);
            push_schema(&mut list, "caps lock", FieldBinding::CapsLock);
            push_schema(&mut list, "inner gaps", FieldBinding::InnerGaps);
            push_schema(&mut list, "outer gaps", FieldBinding::OuterGaps);
        }
        SectionId::Layouts => {
            push_schema(&mut list, "layout", FieldBinding::Layout);
            push_schema(&mut list, "scrolling", FieldBinding::Scrolling);
            push_schema(&mut list, "master-stack", FieldBinding::MasterStack);
            push_schema(&mut list, "stack", FieldBinding::Stack);
        }
        SectionId::Workspaces => {
            push_schema(&mut list, "workspaces", FieldBinding::Workspaces);
        }
        SectionId::Borders => {
            push_schema(&mut list, "borders", FieldBinding::Borders);
        }
        SectionId::Overview => {
            push_schema(&mut list, "overview", FieldBinding::Overview);
        }
        SectionId::DragDrop => {
            push_schema(&mut list, "drag & drop", FieldBinding::DragDrop);
        }
    }
    list
}

/// Formats a numeric value concisely without noisy floating-point tails.
#[must_use]
pub fn format_number(value: f64, integer: bool, unit: &str) -> String {
    let number = if integer {
        format!("{value:.0}")
    } else {
        let rounded = (value * 100.0).round() / 100.0;
        let text = format!("{rounded:.2}");
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    };
    if unit.is_empty() {
        number
    } else {
        format!("{number} {unit}")
    }
}

/// The editable settings window state.
#[derive(Clone)]
pub struct SettingsModel {
    source: ConfigSource,
    baseline: ConfigSource,
    section: SectionId,
    focused_row: usize,
    status: StatusMessage,
}

impl std::fmt::Debug for SettingsModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SettingsModel")
            .field("section", &self.section)
            .field("focused_row", &self.focused_row)
            .field("dirty", &self.is_dirty())
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

impl SettingsModel {
    /// Creates a model initialized from `source`.
    #[must_use]
    pub fn new(source: ConfigSource) -> Self {
        Self {
            baseline: source.clone(),
            source,
            section: SectionId::General,
            focused_row: 0,
            status: StatusMessage {
                kind: StatusKind::Info,
                text: "click a setting or use arrows, space and ctrl+s to save".to_owned(),
            },
        }
    }

    /// The active sidebar section.
    #[must_use]
    pub const fn section(&self) -> SectionId { self.section }

    /// Index of the focused row in the active section.
    #[must_use]
    pub const fn focused_row(&self) -> usize { self.focused_row }

    /// Current status message.
    #[must_use]
    pub fn status(&self) -> &StatusMessage { &self.status }

    /// Sets the status bar message explicitly.
    pub fn set_status(&mut self, kind: StatusKind, text: impl Into<String>) {
        self.status = StatusMessage { kind, text: text.into() };
    }

    /// The current edited [`ConfigSource`].
    #[must_use]
    pub fn source(&self) -> &ConfigSource { &self.source }

    /// Whether the user has unsaved edits.
    #[must_use]
    pub fn is_dirty(&self) -> bool { self.source != self.baseline }

    /// Replaces both current and saved state (for example after reload).
    pub fn reset(&mut self, source: ConfigSource, message: impl Into<String>) {
        self.baseline = source.clone();
        self.source = source;
        self.status = StatusMessage {
            kind: StatusKind::Ok,
            text: message.into(),
        };
        self.clamp_focus();
    }

    /// Marks the current state as saved.
    pub fn mark_saved(&mut self, message: impl Into<String>) {
        self.baseline = self.source.clone();
        self.status = StatusMessage {
            kind: StatusKind::Ok,
            text: message.into(),
        };
    }

    /// Switches to `section` and focuses its first row.
    pub fn select_section(&mut self, section: SectionId) {
        if self.section != section {
            self.section = section;
            self.focused_row = 0;
            self.update_help_status();
        }
    }

    /// Focuses `index` (clamped to the active section's rows).
    pub fn focus_row(&mut self, index: usize) {
        self.focused_row = index;
        self.clamp_focus();
        self.update_help_status();
    }

    /// Moves focus by `delta` rows within the active section.
    pub fn move_focus(&mut self, delta: isize) {
        let count = self.rows().len();
        if count == 0 {
            self.focused_row = 0;
            return;
        }
        let next = self.focused_row.saturating_add_signed(delta).min(count.saturating_sub(1));
        self.focused_row = next;
        self.update_help_status();
    }

    /// Returns the rows displayed in the active section.
    #[must_use]
    pub fn rows(&self) -> Vec<SettingRow> {
        bindings_for(self.section)
            .into_iter()
            .filter_map(|(group, binding)| self.row_for(&group, &binding))
            .collect()
    }

    /// Activates `index`: flips a boolean toggle or advances a bracketed choice.
    pub fn activate_row(&mut self, index: usize) {
        self.focused_row = index;
        let rows = self.rows();
        let Some(row) = rows.get(index) else {
            return;
        };
        if !row.enabled {
            return;
        }
        match &row.control {
            RowControl::Bool(flag) => self.write_row(index, FieldValue::Bool(!flag)),
            RowControl::Choice { selected, options } if !options.is_empty() => {
                self.write_row(index, FieldValue::Choice((selected + 1) % options.len()));
            }
            RowControl::Choice { .. } | RowControl::Number { .. } | RowControl::Text(_) => {}
        }
    }

    /// Selects a specific choice index on a [`RowControl::Choice`] row.
    pub fn set_choice(&mut self, index: usize, choice: usize) {
        self.focused_row = index;
        let rows = self.rows();
        let Some(row) = rows.get(index) else {
            return;
        };
        if !row.enabled {
            return;
        }
        if let RowControl::Choice { options, .. } = &row.control
            && choice < options.len()
        {
            self.write_row(index, FieldValue::Choice(choice));
        }
    }

    /// Steps a numeric, choice, or boolean row by `delta` (`-1` or `+1`); `coarse` uses 5x step
    /// for numbers.
    pub fn step_row(&mut self, index: usize, delta: isize, coarse: bool) {
        self.focused_row = index;
        let rows = self.rows();
        let Some(row) = rows.get(index) else {
            return;
        };
        if !row.enabled {
            return;
        }
        match &row.control {
            RowControl::Bool(flag) => self.write_row(index, FieldValue::Bool(!flag)),
            RowControl::Choice { selected, options } if !options.is_empty() => {
                let len = options.len();
                let next = if delta >= 0 {
                    (selected + 1) % len
                } else {
                    (selected + len - 1) % len
                };
                self.write_row(index, FieldValue::Choice(next));
            }
            RowControl::Number { value, integer, step, .. } => {
                let multiplier = if coarse { 5.0 } else { 1.0 };
                let dir = if delta >= 0 { 1.0 } else { -1.0 };
                let mut next = value + dir * step * multiplier;
                if *integer {
                    next = next.round();
                } else {
                    next = (next * 1000.0).round() / 1000.0;
                }
                if next < 0.0 {
                    next = 0.0;
                }
                self.write_row(index, FieldValue::Number(next));
            }
            RowControl::Choice { .. } | RowControl::Text(_) => {}
        }
    }

    /// Appends a printable character to the focused row if it is a [`RowControl::Text`] field.
    pub fn edit_text_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        let index = self.focused_row;
        let rows = self.rows();
        let Some(row) = rows.get(index) else {
            return;
        };
        if !row.enabled {
            return;
        }
        if let RowControl::Text(mut text) = row.control.clone() {
            text.push(ch);
            self.write_row(index, FieldValue::Text(text));
        }
    }

    /// Deletes the last character of the focused row if it is a [`RowControl::Text`] field.
    pub fn backspace_text(&mut self) {
        let index = self.focused_row;
        let rows = self.rows();
        let Some(row) = rows.get(index) else {
            return;
        };
        if !row.enabled {
            return;
        }
        if let RowControl::Text(mut text) = row.control.clone() {
            text.pop();
            self.write_row(index, FieldValue::Text(text));
        }
    }

    /// Patches and validates the edits into `document`.
    ///
    /// # Errors
    ///
    /// Returns a human-readable validation or TOML error if the edited source is invalid.
    pub fn apply_to_document(&mut self, document: &mut ConfigDocument) -> Result<Config, String> {
        let edited = self.source.clone();
        match document.update(|current| *current = edited) {
            Ok(config) => {
                self.mark_saved("saved");
                Ok(config)
            }
            Err(error) => {
                let message = format!("{error:#}");
                self.set_status(StatusKind::Error, message.clone());
                Err(message)
            }
        }
    }

    fn clamp_focus(&mut self) {
        let count = self.rows().len();
        if count == 0 {
            self.focused_row = 0;
        } else if self.focused_row >= count {
            self.focused_row = count - 1;
        }
    }

    fn update_help_status(&mut self) {
        if let Some(row) = self.rows().get(self.focused_row)
            && !row.help.is_empty()
        {
            self.status = StatusMessage {
                kind: StatusKind::Info,
                text: row.help.clone(),
            };
        }
    }

    fn row_for(&self, group: &str, binding: &FieldBinding) -> Option<SettingRow> {
        match binding {
            FieldBinding::Settings(field) => build_row(group, field, &self.source.settings),
            FieldBinding::CapsLock(field) => {
                build_row(group, field, &self.source.settings.caps_lock)
            }
            FieldBinding::InnerGaps(field) => {
                build_row(group, field, &self.source.settings.layout.gaps.inner)
            }
            FieldBinding::OuterGaps(field) => {
                build_row(group, field, &self.source.settings.layout.gaps.outer)
            }
            FieldBinding::Layout(field) => build_row(group, field, &self.source.settings.layout),
            FieldBinding::Scrolling(field) => {
                build_row(group, field, &self.source.settings.layout.scrolling)
            }
            FieldBinding::MasterStack(field) => {
                build_row(group, field, &self.source.settings.layout.master_stack)
            }
            FieldBinding::Stack(field) => {
                build_row(group, field, &self.source.settings.layout.stack)
            }
            FieldBinding::Workspaces(field) => {
                build_row(group, field, &self.source.virtual_workspaces)
            }
            FieldBinding::Borders(field) => {
                build_row(group, field, &self.source.settings.ui.borders)
            }
            FieldBinding::Overview(field) => {
                build_row(group, field, &self.source.settings.ui.mission_control)
            }
            FieldBinding::DragDrop(field) => {
                build_row(group, field, &self.source.settings.drag_drop)
            }
        }
    }

    fn write_row(&mut self, index: usize, value: FieldValue) {
        let bindings = bindings_for(self.section);
        let Some((_, binding)) = bindings.get(index) else {
            return;
        };
        let result = match binding {
            FieldBinding::Settings(field) => {
                field.write.map_or(Ok(()), |write| write(&mut self.source.settings, value))
            }
            FieldBinding::CapsLock(field) => field
                .write
                .map_or(Ok(()), |write| write(&mut self.source.settings.caps_lock, value)),
            FieldBinding::InnerGaps(field) => field.write.map_or(Ok(()), |write| {
                write(&mut self.source.settings.layout.gaps.inner, value)
            }),
            FieldBinding::OuterGaps(field) => field.write.map_or(Ok(()), |write| {
                write(&mut self.source.settings.layout.gaps.outer, value)
            }),
            FieldBinding::Layout(field) => field
                .write
                .map_or(Ok(()), |write| write(&mut self.source.settings.layout, value)),
            FieldBinding::Scrolling(field) => field.write.map_or(Ok(()), |write| {
                write(&mut self.source.settings.layout.scrolling, value)
            }),
            FieldBinding::MasterStack(field) => field.write.map_or(Ok(()), |write| {
                write(&mut self.source.settings.layout.master_stack, value)
            }),
            FieldBinding::Stack(field) => field.write.map_or(Ok(()), |write| {
                write(&mut self.source.settings.layout.stack, value)
            }),
            FieldBinding::Workspaces(field) => field
                .write
                .map_or(Ok(()), |write| write(&mut self.source.virtual_workspaces, value)),
            FieldBinding::Borders(field) => field.write.map_or(Ok(()), |write| {
                write(&mut self.source.settings.ui.borders, value)
            }),
            FieldBinding::Overview(field) => field.write.map_or(Ok(()), |write| {
                write(&mut self.source.settings.ui.mission_control, value)
            }),
            FieldBinding::DragDrop(field) => field
                .write
                .map_or(Ok(()), |write| write(&mut self.source.settings.drag_drop, value)),
        };
        match result {
            Ok(()) => self.update_help_status(),
            Err(error) => self.set_status(StatusKind::Error, error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_source() -> ConfigSource { ConfigDocument::default().source().unwrap() }

    #[test]
    fn every_section_exposes_schema_rows_in_lowercase() {
        let mut model = SettingsModel::new(default_source());
        for &(section, _) in SectionId::ALL {
            model.select_section(section);
            let rows = model.rows();
            assert!(!rows.is_empty(), "section {section:?} should have rows");
            for row in rows {
                assert_eq!(row.title, row.title.to_lowercase());
                assert_eq!(row.group, row.group.to_lowercase());
            }
        }
    }

    #[test]
    fn toggling_stepping_and_applying_updates_the_config_document() {
        let mut document = ConfigDocument::default();
        let mut model = SettingsModel::new(document.source().unwrap());
        assert!(!model.is_dirty());

        // Borders are enabled by default in ripple.default.toml.
        model.select_section(SectionId::Borders);
        assert!(model.source().settings.ui.borders.enabled);

        // Step width up by 0.5 pt while enabled.
        let before_width = model.source().settings.ui.borders.width;
        model.step_row(1, 1, false);
        assert!((model.source().settings.ui.borders.width - (before_width + 0.5)).abs() < 1e-6);
        assert!(model.is_dirty());

        // Toggling enabled off disables dependent child rows (such as width).
        model.activate_row(0);
        assert!(!model.source().settings.ui.borders.enabled);
        assert!(!model.rows()[1].enabled);

        // Save into ConfigDocument and verify clean validation & persistence.
        let config = model.apply_to_document(&mut document).unwrap();
        assert!(!model.is_dirty());
        assert!(!config.settings.ui.borders.enabled);
        assert!((config.settings.ui.borders.width - (before_width + 0.5)).abs() < 1e-6);
    }

    #[test]
    fn invalid_border_color_fails_document_validation_cleanly() {
        let mut document = ConfigDocument::default();
        let mut model = SettingsModel::new(document.source().unwrap());
        model.select_section(SectionId::Borders);
        assert!(model.source().settings.ui.borders.enabled);
        model.focus_row(3); // active_color
        model.edit_text_char('!');
        assert!(model.apply_to_document(&mut document).is_err());
        assert_eq!(model.status().kind, StatusKind::Error);
        assert!(model.is_dirty());
    }

    #[test]
    fn format_number_trims_trailing_zeros_and_appends_unit() {
        assert_eq!(format_number(12.0, true, "pt"), "12 pt");
        assert_eq!(format_number(0.25, false, "s"), "0.25 s");
        assert_eq!(format_number(2.0, false, "pt"), "2 pt");
        assert_eq!(format_number(60.0, false, ""), "60");
    }
}
