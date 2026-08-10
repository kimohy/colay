//! Terminal dashboard for orchestrator status.

pub mod chat;
pub(crate) mod terminal_text;

use std::io::{self, Write};
use std::time::Duration;

use crossterm::cursor::{Hide, Show};
use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers,
};
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use crossterm::{Command, execute};
use ratatui::Frame;
use ratatui::Terminal;
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, Paragraph, Wrap};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::chat::AdministrationIntent;
use crate::terminal_text::{contains_unsafe_terminal_text, escape_terminal_text};

/// Stable UI input model whose action authorities are validated before a cloned
/// presentation projection is escaped for terminal rendering.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct DashboardSnapshot {
    pub task: TaskPanel,
    pub providers: Vec<ProviderRow>,
    pub routing: RoutingPanel,
    pub handover: HandoverPanel,
    pub verification: VerificationPanel,
    pub controls: ControlContext,
    /// Every provider present in configuration, including disabled providers.
    /// Control pickers deliberately use this list instead of inferring a default
    /// from usage or routing rows.
    #[serde(default)]
    pub provider_controls: Vec<ProviderControlOption>,
    /// Provider-specific drafts. Values from one quota scope are never silently
    /// reused for a different provider.
    #[serde(default)]
    pub usage_override_drafts: Vec<UsageOverrideDraft>,
    /// Effective provider/profile mappings with preset/customized classification.
    #[serde(default)]
    pub model_profiles: Vec<ModelProfileRow>,
}

impl DashboardSnapshot {
    /// Escapes display-only values while leaving validated action authorities
    /// byte-identical for any returned [`ControlAction`].
    pub fn sanitize_terminal_text(&mut self) {
        sanitize_dashboard_field(&mut self.task.objective);
        sanitize_dashboard_field(&mut self.task.state);
        sanitize_dashboard_field(&mut self.task.difficulty);
        sanitize_dashboard_fields(&mut self.task.risks);
        sanitize_dashboard_field(&mut self.task.phase);
        for provider in &mut self.providers {
            sanitize_dashboard_field(&mut provider.provider);
            sanitize_dashboard_field(&mut provider.usage);
            sanitize_dashboard_field(&mut provider.reset);
            sanitize_dashboard_field(&mut provider.source);
            sanitize_dashboard_field(&mut provider.confidence);
            sanitize_dashboard_field(&mut provider.health);
        }
        sanitize_dashboard_field(&mut self.routing.selected);
        sanitize_dashboard_field(&mut self.routing.profile);
        sanitize_dashboard_field(&mut self.routing.effort);
        sanitize_dashboard_fields(&mut self.routing.rationale);
        sanitize_dashboard_fields(&mut self.routing.alternatives);
        sanitize_dashboard_field(&mut self.handover.previous_provider);
        sanitize_dashboard_field(&mut self.handover.next_provider);
        sanitize_dashboard_field(&mut self.handover.reason);
        sanitize_dashboard_field(&mut self.handover.checkpoint);
        sanitize_dashboard_fields(&mut self.verification.tests);
        sanitize_dashboard_fields(&mut self.verification.failures);
        sanitize_dashboard_optional_field(&mut self.controls.manual_provider);
        sanitize_dashboard_optional_field(&mut self.controls.handover_target);
        if let Some(usage) = &mut self.controls.usage_override {
            sanitize_dashboard_field(&mut usage.provider);
            sanitize_dashboard_field(&mut usage.entered_by);
        }
        for profile in &mut self.model_profiles {
            sanitize_dashboard_field(&mut profile.description);
        }
    }

    fn validate_terminal_authorities(&self) -> Result<(), TuiError> {
        if !self.task.id.is_empty() {
            validate_dashboard_authority(&self.task.id, "task id")?;
        }
        for provider in &self.provider_controls {
            validate_dashboard_authority(&provider.provider, "provider control identity")?;
        }
        for usage in &self.usage_override_drafts {
            validate_dashboard_authority(&usage.provider, "usage provider identity")?;
            validate_dashboard_authority(&usage.entered_by, "usage audit identity")?;
        }
        for profile in &self.model_profiles {
            validate_dashboard_authority(&profile.provider, "model profile provider")?;
            validate_dashboard_authority(&profile.profile, "model profile name")?;
            validate_dashboard_authority(&profile.model, "model profile model")?;
            validate_dashboard_authority(&profile.effort, "model profile effort")?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct ModelProfileRow {
    pub provider: String,
    pub profile: String,
    pub model: String,
    pub effort: String,
    pub description: String,
    pub customized: bool,
}

/// A configured provider and its current administrative enablement state.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ProviderControlOption {
    pub provider: String,
    pub enabled: bool,
}

/// Control values supplied by the caller.
///
/// The optional selection fields are retained for serialized snapshot compatibility,
/// but interactive provider actions require a fresh explicit picker selection.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct ControlContext {
    pub automatic_routing_enabled: bool,
    pub manual_provider: Option<String>,
    pub handover_target: Option<String>,
    pub usage_override: Option<UsageOverrideDraft>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct UsageOverrideDraft {
    pub provider: String,
    pub used: Option<f64>,
    pub limit: Option<f64>,
    pub remaining: Option<f64>,
    pub entered_by: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct TaskPanel {
    pub id: String,
    pub objective: String,
    pub state: String,
    pub difficulty: String,
    pub risks: Vec<String>,
    pub phase: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct ProviderRow {
    pub provider: String,
    pub usage: String,
    pub reset: String,
    pub source: String,
    pub confidence: String,
    pub health: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct RoutingPanel {
    pub selected: String,
    pub profile: String,
    pub effort: String,
    pub rationale: Vec<String>,
    pub alternatives: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct HandoverPanel {
    pub previous_provider: String,
    pub next_provider: String,
    pub reason: String,
    pub checkpoint: String,
    pub count: u32,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct VerificationPanel {
    pub changed_files: usize,
    pub tests: Vec<String>,
    pub failures: Vec<String>,
    pub approval_required: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ControlAction {
    SetAutomaticRouting {
        enabled: bool,
    },
    SelectProvider {
        task_id: String,
        provider: String,
    },
    SetProviderEnabled {
        provider: String,
        enabled: bool,
    },
    Pause {
        task_id: String,
    },
    Resume {
        task_id: String,
    },
    Cancel {
        task_id: String,
    },
    Handover {
        task_id: String,
        to_provider: String,
    },
    UsageOverride {
        provider: String,
        used: Option<f64>,
        limit: Option<f64>,
        remaining: Option<f64>,
        entered_by: String,
    },
    SetModelProfile {
        provider: String,
        profile: String,
        model: String,
        effort: String,
    },
    ResetModelProfile {
        provider: String,
        profile: String,
    },
    Quit,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LegacyTuiExit {
    Action(ControlAction),
    ReturnToWorkspace,
    ExitClient,
}

#[derive(Debug, Error)]
pub enum TuiError {
    #[error("terminal I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("control input is incomplete or invalid: {0}")]
    InvalidControlInput(String),
    #[error("workspace driver failed: {0}")]
    Driver(String),
}

trait TerminalControl {
    fn enable_raw_mode(&mut self) -> Result<(), io::Error>;
    fn disable_raw_mode(&mut self) -> Result<(), io::Error>;
    fn enter_alternate_screen(&mut self) -> Result<(), io::Error>;
    fn leave_alternate_screen(&mut self) -> Result<(), io::Error>;
    fn enable_bracketed_paste(&mut self) -> Result<(), io::Error>;
    fn disable_bracketed_paste(&mut self) -> Result<(), io::Error>;
    fn restore_output_modes_for_cleanup(&mut self) -> Result<(), io::Error>;
    fn show_cursor_after_cleanup(&mut self) -> Result<(), io::Error>;
}

struct CrosstermTerminalControl {
    stdout: io::Stdout,
}

impl CrosstermTerminalControl {
    fn new() -> Self {
        Self {
            stdout: io::stdout(),
        }
    }
}

fn write_ansi_cursor_command(
    output: &mut impl Write,
    command: impl Command,
) -> Result<(), io::Error> {
    let mut ansi = String::new();
    command
        .write_ansi(&mut ansi)
        .map_err(|_| io::Error::other("failed to render ANSI cursor command"))?;
    output.write_all(ansi.as_bytes())?;
    output.flush()
}

fn write_ansi_output_mode_cleanup(output: &mut impl Write) -> Result<(), io::Error> {
    let mut ansi = String::new();
    Hide.write_ansi(&mut ansi)
        .map_err(|_| io::Error::other("failed to render ANSI output-mode cleanup"))?;
    DisableBracketedPaste
        .write_ansi(&mut ansi)
        .map_err(|_| io::Error::other("failed to render ANSI output-mode cleanup"))?;
    LeaveAlternateScreen
        .write_ansi(&mut ansi)
        .map_err(|_| io::Error::other("failed to render ANSI output-mode cleanup"))?;
    output.write_all(ansi.as_bytes())?;
    output.flush()
}

impl TerminalControl for CrosstermTerminalControl {
    fn enable_raw_mode(&mut self) -> Result<(), io::Error> {
        enable_raw_mode()
    }

    fn disable_raw_mode(&mut self) -> Result<(), io::Error> {
        disable_raw_mode()
    }

    fn enter_alternate_screen(&mut self) -> Result<(), io::Error> {
        execute!(self.stdout, EnterAlternateScreen)
    }

    fn leave_alternate_screen(&mut self) -> Result<(), io::Error> {
        execute!(self.stdout, LeaveAlternateScreen)
    }

    fn enable_bracketed_paste(&mut self) -> Result<(), io::Error> {
        execute!(self.stdout, EnableBracketedPaste)
    }

    fn disable_bracketed_paste(&mut self) -> Result<(), io::Error> {
        execute!(self.stdout, DisableBracketedPaste)
    }

    fn restore_output_modes_for_cleanup(&mut self) -> Result<(), io::Error> {
        // A session that enabled bracketed paste already proved that its
        // terminal accepts ANSI control sequences. Emit Hide, DisablePaste,
        // and LeaveAlternateScreen under one stdout lock and one flushed
        // write_all call so no other application write can interleave with
        // the cleanup batch. Windows ConPTY may canonicalize these mode
        // transitions when it serializes its output; external QA therefore
        // verifies the terminal state at LeaveAlternateScreen in addition to
        // this source-level atomicity contract.
        let mut stdout = self.stdout.lock();
        write_ansi_output_mode_cleanup(&mut stdout)
    }

    fn show_cursor_after_cleanup(&mut self) -> Result<(), io::Error> {
        let mut stdout = self.stdout.lock();
        write_ansi_cursor_command(&mut stdout, Show)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CleanupCursorState {
    NotHiddenByCleanup,
    HideAttempted,
}

struct TerminalGuard<C: TerminalControl> {
    control: C,
    raw_mode_enabled: bool,
    alternate_screen_entered: bool,
    bracketed_paste_enabled: bool,
    cleanup_cursor_state: CleanupCursorState,
}

impl<C: TerminalControl> TerminalGuard<C> {
    fn enter(control: C) -> Result<Self, io::Error> {
        let mut guard = Self {
            control,
            raw_mode_enabled: false,
            alternate_screen_entered: false,
            bracketed_paste_enabled: false,
            cleanup_cursor_state: CleanupCursorState::NotHiddenByCleanup,
        };
        guard.raw_mode_enabled = true;
        if let Err(error) = guard.control.enable_raw_mode() {
            let _ = guard.restore();
            return Err(error);
        }
        guard.alternate_screen_entered = true;
        if let Err(error) = guard.control.enter_alternate_screen() {
            let _ = guard.restore();
            return Err(error);
        }
        guard.bracketed_paste_enabled = true;
        if let Err(error) = guard.control.enable_bracketed_paste() {
            let _ = guard.restore();
            return Err(error);
        }
        Ok(guard)
    }

    fn restore(&mut self) -> Result<(), io::Error> {
        let mut first_error = None;
        if self.bracketed_paste_enabled {
            match self.control.disable_bracketed_paste() {
                Ok(()) => self.bracketed_paste_enabled = false,
                Err(error) => first_error = Some(error),
            }
        }
        if self.alternate_screen_entered {
            match self.control.leave_alternate_screen() {
                Ok(()) => self.alternate_screen_entered = false,
                Err(error) if first_error.is_none() => first_error = Some(error),
                Err(_) => {}
            }
        }
        if self.raw_mode_enabled {
            match self.control.disable_raw_mode() {
                Ok(()) => self.raw_mode_enabled = false,
                Err(error) if first_error.is_none() => first_error = Some(error),
                Err(_) => {}
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    fn is_restored(&self) -> bool {
        !self.raw_mode_enabled && !self.alternate_screen_entered && !self.bracketed_paste_enabled
    }

    fn restore_output_modes_for_cleanup(&mut self) -> Result<(), io::Error> {
        debug_assert!(self.bracketed_paste_enabled && self.alternate_screen_entered);
        // Treat an error as possibly apply-then-error. Keep both mode flags set
        // so the ordinary restore path conservatively retries each inverse,
        // and keep the cursor attempt so Drop eventually tries to show it.
        self.cleanup_cursor_state = CleanupCursorState::HideAttempted;
        self.control.restore_output_modes_for_cleanup()?;
        self.bracketed_paste_enabled = false;
        self.alternate_screen_entered = false;
        Ok(())
    }

    fn show_cursor_after_cleanup(&mut self) -> Result<(), io::Error> {
        if !self.is_restored()
            || self.cleanup_cursor_state == CleanupCursorState::NotHiddenByCleanup
        {
            return Ok(());
        }
        self.control.show_cursor_after_cleanup()?;
        self.cleanup_cursor_state = CleanupCursorState::NotHiddenByCleanup;
        Ok(())
    }
}

impl<C: TerminalControl> Drop for TerminalGuard<C> {
    fn drop(&mut self) {
        let _ = self.restore();
        let _ = self.show_cursor_after_cleanup();
    }
}

fn finish_with_terminal_restore<T, C: TerminalControl>(
    result: Result<T, TuiError>,
    guard: &mut TerminalGuard<C>,
) -> Result<T, TuiError> {
    match result {
        Ok(value) => {
            guard.restore()?;
            Ok(value)
        }
        Err(error) => {
            let _ = guard.restore();
            Err(error)
        }
    }
}

fn run_terminal_session<T, B, C, F>(
    mut terminal: Terminal<B>,
    control: C,
    operation: F,
) -> Result<T, TuiError>
where
    B: Backend,
    C: TerminalControl,
    F: FnOnce(&mut Terminal<B>) -> Result<T, TuiError>,
{
    // `guard` must be declared after `terminal` so it remains the first
    // fallback during unwinding. Normal, error, and unwind paths explicitly
    // hide the cursor before restoring modes and show it only afterwards.
    let mut guard = TerminalGuard::enter(control)?;
    let operation_result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| operation(&mut terminal)));
    let result = match operation_result {
        Ok(result) => result,
        Err(payload) => {
            let _ = guard.restore_output_modes_for_cleanup();
            let _ = guard.restore();
            let _ = guard.show_cursor_after_cleanup();
            std::panic::resume_unwind(payload)
        }
    };
    let result = match (result, guard.restore_output_modes_for_cleanup()) {
        (Err(error), _) => Err(error),
        (Ok(value), Ok(())) => Ok(value),
        (Ok(_), Err(error)) => Err(TuiError::Io(error)),
    };
    let result = finish_with_terminal_restore(result, &mut guard);
    if !guard.is_restored() {
        return result;
    }
    match (result, guard.show_cursor_after_cleanup()) {
        (Err(error), _) => Err(error),
        (Ok(value), Ok(())) => Ok(value),
        (Ok(_), Err(error)) => Err(TuiError::Io(error)),
    }
}

/// Runs a read-mostly dashboard and returns the first requested control action.
///
/// # Errors
///
/// Returns [`TuiError::Io`] when terminal setup, drawing, or event input fails, and
/// [`TuiError::InvalidControlInput`] when a requested action has no complete payload.
pub fn run(snapshot: &DashboardSnapshot) -> Result<ControlAction, TuiError> {
    run_with_intent(snapshot, AdministrationIntent::Dashboard).map(compatibility_action)
}

fn compatibility_action(exit: LegacyTuiExit) -> ControlAction {
    match exit {
        LegacyTuiExit::Action(action) => action,
        LegacyTuiExit::ReturnToWorkspace | LegacyTuiExit::ExitClient => ControlAction::Quit,
    }
}

/// Runs the legacy administration dashboard for an explicit chat intent.
///
/// # Errors
///
/// Returns [`TuiError::Io`] when terminal setup, drawing, or event input fails, and
/// [`TuiError::InvalidControlInput`] when a requested action has no complete payload.
pub fn run_with_intent(
    snapshot: &DashboardSnapshot,
    intent: AdministrationIntent,
) -> Result<LegacyTuiExit, TuiError> {
    let presentation = presentation_dashboard_snapshot(snapshot)?;
    let backend = CrosstermBackend::new(io::stdout());
    let terminal = Terminal::new(backend)?;
    run_terminal_session(terminal, CrosstermTerminalControl::new(), |terminal| {
        run_with_intent_terminal(&presentation, intent, terminal)
    })
}

fn presentation_dashboard_snapshot(
    source: &DashboardSnapshot,
) -> Result<DashboardSnapshot, TuiError> {
    source.validate_terminal_authorities()?;
    let mut presentation = source.clone();
    presentation.sanitize_terminal_text();
    Ok(presentation)
}

fn run_with_intent_terminal<B: Backend>(
    snapshot: &DashboardSnapshot,
    intent: AdministrationIntent,
    terminal: &mut Terminal<B>,
) -> Result<LegacyTuiExit, TuiError> {
    terminal.clear()?;

    let mut state = InteractionState::for_intent(intent, snapshot);
    let mut events = CrosstermLegacyEventSource;
    run_legacy_loop(snapshot, &mut state, terminal, &mut events)
}

trait LegacyEventSource {
    fn poll(&mut self, timeout: Duration) -> io::Result<bool>;
    fn read(&mut self) -> io::Result<Event>;
}

struct CrosstermLegacyEventSource;

impl LegacyEventSource for CrosstermLegacyEventSource {
    fn poll(&mut self, timeout: Duration) -> io::Result<bool> {
        event::poll(timeout)
    }

    fn read(&mut self) -> io::Result<Event> {
        event::read()
    }
}

fn run_legacy_loop<B, E>(
    snapshot: &DashboardSnapshot,
    state: &mut InteractionState,
    terminal: &mut Terminal<B>,
    events: &mut E,
) -> Result<LegacyTuiExit, TuiError>
where
    B: Backend,
    E: LegacyEventSource,
{
    let mut area = terminal_area(terminal)?;
    let mut dirty = true;
    loop {
        if dirty {
            terminal.draw(|frame| render_interactive(frame, snapshot, state))?;
            dirty = false;
        }
        if !events.poll(Duration::from_millis(250))? {
            continue;
        }
        match events.read()? {
            Event::Resize(width, height) => {
                area = Rect::new(0, 0, width, height);
                terminal.resize(area)?;
                dirty = true;
            }
            Event::Key(key) => {
                let previous_state = state.clone();
                if let Some(exit) = legacy_action_for_key(key, snapshot, state, area)? {
                    return Ok(exit);
                }
                dirty |= *state != previous_state;
            }
            Event::FocusGained | Event::FocusLost | Event::Mouse(_) | Event::Paste(_) => {}
        }
    }
}

fn terminal_area<B: Backend>(terminal: &Terminal<B>) -> Result<Rect, io::Error> {
    let size = terminal.size()?;
    Ok(Rect::new(0, 0, size.width, size.height))
}

fn legacy_action_for_key(
    key: KeyEvent,
    snapshot: &DashboardSnapshot,
    state: &mut InteractionState,
    area: Rect,
) -> Result<Option<LegacyTuiExit>, TuiError> {
    let is_ctrl_c = key.kind == KeyEventKind::Press
        && key.modifiers.contains(KeyModifiers::CONTROL)
        && !key.modifiers.contains(KeyModifiers::ALT)
        && matches!(key.code, KeyCode::Char('c' | 'C'));
    if is_ctrl_c {
        return Ok(Some(LegacyTuiExit::ExitClient));
    }
    if key.kind != KeyEventKind::Press {
        return Ok(None);
    }
    if state.cancel_confirmation.is_some() {
        let would_confirm = key.code == KeyCode::Char('y') && key.modifiers.is_empty();
        let exact_selection_is_current = state
            .cancel_confirmation
            .as_deref()
            .is_some_and(|task_id| selected_task_id(snapshot) == Some(task_id));
        if would_confirm && !exact_selection_is_current {
            reject_task_scoped_control(state, true);
            return Ok(None);
        }
        return Ok(cancel_confirmation_action(key, state, area).map(LegacyTuiExit::Action));
    }
    if !key.modifiers.is_empty() {
        return Ok(None);
    }
    if state.is_base() && matches!(key.code, KeyCode::Char('q') | KeyCode::Esc) {
        return Ok(Some(LegacyTuiExit::ReturnToWorkspace));
    }
    if state.is_base() && key.code == KeyCode::Char('c') {
        if let Some(task_id) = selected_task_id(snapshot) {
            state.cancel_confirmation = Some(task_id.to_owned());
            state.feedback = None;
        } else {
            reject_task_scoped_control(state, false);
        }
        return Ok(None);
    }
    action_for_key(key.code, snapshot, state).map(|action| action.map(LegacyTuiExit::Action))
}

fn cancel_confirmation_action(
    key: KeyEvent,
    state: &mut InteractionState,
    area: Rect,
) -> Option<ControlAction> {
    match key.code {
        KeyCode::Char('y')
            if key.modifiers.is_empty()
                && state
                    .cancel_confirmation
                    .as_deref()
                    .is_some_and(|task_id| legacy_cancel_confirmation_ready(task_id, area)) =>
        {
            state
                .cancel_confirmation
                .take()
                .map(|task_id| ControlAction::Cancel { task_id })
        }
        KeyCode::Char('n') | KeyCode::Esc if key.modifiers.is_empty() => {
            state.cancel_confirmation = None;
            state.feedback = Some("task cancellation closed without requesting it".to_owned());
            None
        }
        _ => None,
    }
}

fn action_for_key(
    code: KeyCode,
    snapshot: &DashboardSnapshot,
    state: &mut InteractionState,
) -> Result<Option<ControlAction>, TuiError> {
    if state.profile_reset_confirmation.is_some() {
        return Ok(profile_reset_confirmation_action(code, state));
    }
    if state.profile_editor.is_some() {
        return Ok(profile_editor_action(code, state));
    }
    if state.profile_list.is_some() {
        return profile_list_action(code, snapshot, state);
    }
    if state.usage_editor.is_some() {
        return Ok(usage_editor_action(code, state));
    }
    if state.picker.is_some() {
        return picker_action(code, snapshot, state);
    }
    if is_task_bound_dashboard_key(code) && selected_task_id(snapshot).is_none() {
        reject_task_scoped_control(state, false);
        return Ok(None);
    }
    let action = match code {
        KeyCode::Char('a') => Some(ControlAction::SetAutomaticRouting {
            enabled: !snapshot.controls.automatic_routing_enabled,
        }),
        KeyCode::Char('m') => {
            open_task_bound_picker(state, PickerPurpose::ManualProvider, snapshot);
            None
        }
        KeyCode::Char('e') => {
            open_picker(state, PickerPurpose::ToggleEnabled, snapshot);
            None
        }
        KeyCode::Char('p') => Some(ControlAction::Pause {
            task_id: required_task_id(snapshot)?,
        }),
        KeyCode::Char('r') => Some(ControlAction::Resume {
            task_id: required_task_id(snapshot)?,
        }),
        KeyCode::Char('c') => Some(ControlAction::Cancel {
            task_id: required_task_id(snapshot)?,
        }),
        KeyCode::Char('h') => {
            open_task_bound_picker(state, PickerPurpose::Handover, snapshot);
            None
        }
        KeyCode::Char('u') => {
            open_picker(state, PickerPurpose::UsageOverride, snapshot);
            None
        }
        KeyCode::Char('f') => {
            if snapshot.model_profiles.is_empty() {
                state.feedback = Some("no configured model profiles".to_owned());
            } else {
                state.profile_list = Some(ProfileListState::default());
                state.feedback = Some("select a provider profile explicitly".to_owned());
            }
            None
        }
        KeyCode::Char('q') | KeyCode::Esc => Some(ControlAction::Quit),
        _ => None,
    };
    Ok(action)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PickerPurpose {
    ManualProvider,
    ToggleEnabled,
    Handover,
    UsageOverride,
}

impl PickerPurpose {
    const fn requires_exact_task(self) -> bool {
        matches!(self, Self::ManualProvider | Self::Handover)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PickerState {
    purpose: PickerPurpose,
    selected: Option<usize>,
    exact_task_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum UsageEditorField {
    #[default]
    Used,
    Limit,
    Remaining,
    Confirm,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UsageEditorState {
    provider: String,
    used: String,
    limit: String,
    remaining: String,
    entered_by: String,
    field: UsageEditorField,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ProfileListState {
    selected: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ProfileEditorField {
    #[default]
    Model,
    Effort,
    Confirm,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProfileEditorState {
    provider: String,
    profile: String,
    model: String,
    effort: String,
    field: ProfileEditorField,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProfileResetConfirmation {
    provider: String,
    profile: String,
}

impl UsageEditorState {
    fn from_draft(draft: &UsageOverrideDraft) -> Self {
        Self {
            provider: draft.provider.clone(),
            used: display_optional_number(draft.used),
            limit: display_optional_number(draft.limit),
            remaining: display_optional_number(draft.remaining),
            entered_by: draft.entered_by.clone(),
            field: UsageEditorField::default(),
        }
    }

    fn selected_value_mut(&mut self) -> Option<&mut String> {
        match self.field {
            UsageEditorField::Used => Some(&mut self.used),
            UsageEditorField::Limit => Some(&mut self.limit),
            UsageEditorField::Remaining => Some(&mut self.remaining),
            UsageEditorField::Confirm => None,
        }
    }

    fn draft(&self) -> Result<UsageOverrideDraft, TuiError> {
        Ok(UsageOverrideDraft {
            provider: self.provider.clone(),
            used: parse_optional_number(&self.used, "used")?,
            limit: parse_optional_number(&self.limit, "limit")?,
            remaining: parse_optional_number(&self.remaining, "remaining")?,
            entered_by: self.entered_by.clone(),
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct InteractionState {
    picker: Option<PickerState>,
    usage_editor: Option<UsageEditorState>,
    profile_list: Option<ProfileListState>,
    profile_editor: Option<ProfileEditorState>,
    profile_reset_confirmation: Option<ProfileResetConfirmation>,
    cancel_confirmation: Option<String>,
    feedback: Option<String>,
}

impl InteractionState {
    fn for_intent(intent: AdministrationIntent, snapshot: &DashboardSnapshot) -> Self {
        let mut state = Self::default();
        match intent {
            AdministrationIntent::Dashboard => {}
            AdministrationIntent::Handover => {
                open_task_bound_picker(&mut state, PickerPurpose::Handover, snapshot);
            }
            AdministrationIntent::Provider => {
                open_task_bound_picker(&mut state, PickerPurpose::ManualProvider, snapshot);
            }
        }
        state
    }

    fn is_base(&self) -> bool {
        self.picker.is_none()
            && self.usage_editor.is_none()
            && self.profile_list.is_none()
            && self.profile_editor.is_none()
            && self.profile_reset_confirmation.is_none()
            && self.cancel_confirmation.is_none()
    }
}

fn profile_list_action(
    code: KeyCode,
    snapshot: &DashboardSnapshot,
    state: &mut InteractionState,
) -> Result<Option<ControlAction>, TuiError> {
    let Some(list) = state.profile_list.as_mut() else {
        return Ok(None);
    };
    match code {
        KeyCode::Esc => {
            state.profile_list = None;
            state.feedback = None;
        }
        KeyCode::Down | KeyCode::Char('j') => {
            list.selected = Some(next_index(
                list.selected,
                snapshot.model_profiles.len(),
                true,
            ));
        }
        KeyCode::Up | KeyCode::Char('k') => {
            list.selected = Some(next_index(
                list.selected,
                snapshot.model_profiles.len(),
                false,
            ));
        }
        KeyCode::Char(digit) if digit.is_ascii_digit() && digit != '0' => {
            let index = usize::try_from(digit.to_digit(10).unwrap_or_default())
                .unwrap_or_default()
                .saturating_sub(1);
            if index < snapshot.model_profiles.len() {
                list.selected = Some(index);
            }
        }
        KeyCode::Enter => {
            let Some(index) = list.selected else {
                state.feedback = Some("choose a profile before editing".to_owned());
                return Ok(None);
            };
            let row = snapshot
                .model_profiles
                .get(index)
                .ok_or_else(|| invalid_control("selected model profile is no longer available"))?;
            state.profile_editor = Some(ProfileEditorState {
                provider: row.provider.clone(),
                profile: row.profile.clone(),
                model: row.model.clone(),
                effort: row.effort.clone(),
                field: ProfileEditorField::default(),
            });
            state.feedback = Some("edit Model/Effort, then confirm".to_owned());
        }
        KeyCode::Delete => {
            let Some(index) = list.selected else {
                state.feedback = Some("choose a profile before resetting".to_owned());
                return Ok(None);
            };
            let row = snapshot
                .model_profiles
                .get(index)
                .ok_or_else(|| invalid_control("selected model profile is no longer available"))?;
            if row.customized {
                state.profile_reset_confirmation = Some(ProfileResetConfirmation {
                    provider: row.provider.clone(),
                    profile: row.profile.clone(),
                });
                state.feedback = Some("Reset override? y/N".to_owned());
            } else {
                state.feedback =
                    Some("selected profile already uses the built-in preset".to_owned());
            }
        }
        _ => {}
    }
    Ok(None)
}

fn profile_reset_confirmation_action(
    code: KeyCode,
    state: &mut InteractionState,
) -> Option<ControlAction> {
    match code {
        KeyCode::Char('y' | 'Y') => {
            let target = state.profile_reset_confirmation.take()?;
            state.profile_list = None;
            state.feedback = None;
            Some(ControlAction::ResetModelProfile {
                provider: target.provider,
                profile: target.profile,
            })
        }
        KeyCode::Char('n' | 'N') | KeyCode::Esc | KeyCode::Enter => {
            state.profile_reset_confirmation = None;
            state.feedback = Some("profile reset cancelled".to_owned());
            None
        }
        _ => None,
    }
}

fn profile_editor_action(code: KeyCode, state: &mut InteractionState) -> Option<ControlAction> {
    let mut submitted = None;
    let editor = state.profile_editor.as_mut()?;
    match code {
        KeyCode::Esc => {
            state.profile_editor = None;
            state.feedback = Some("profile edit cancelled".to_owned());
        }
        KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
            editor.field = next_profile_field(editor.field, true);
        }
        KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
            editor.field = next_profile_field(editor.field, false);
        }
        KeyCode::Left | KeyCode::Right | KeyCode::Char(' ')
            if editor.field == ProfileEditorField::Effort =>
        {
            editor.effort = cycle_effort(&editor.effort, code != KeyCode::Left).to_owned();
        }
        KeyCode::Backspace if editor.field == ProfileEditorField::Model => {
            editor.model.pop();
        }
        KeyCode::Delete if editor.field == ProfileEditorField::Model => {
            editor.model.clear();
        }
        KeyCode::Home | KeyCode::End if editor.field == ProfileEditorField::Model => {}
        KeyCode::Char(character)
            if editor.field == ProfileEditorField::Model
                && !character.is_control()
                && editor.model.len() + character.len_utf8() <= 256 =>
        {
            editor.model.push(character);
        }
        KeyCode::Enter if editor.field == ProfileEditorField::Confirm => {
            for (value, field) in [
                (editor.provider.as_str(), "model profile provider"),
                (editor.profile.as_str(), "model profile name"),
                (editor.model.as_str(), "model"),
                (editor.effort.as_str(), "effort"),
            ] {
                if let Some(issue) = dashboard_authority_issue(value, field) {
                    state.feedback = Some(issue);
                    return None;
                }
            }
            if !matches!(editor.effort.as_str(), "low" | "medium" | "high") {
                state.feedback = Some("effort must be low, medium, or high".to_owned());
                return None;
            }
            submitted = Some(ControlAction::SetModelProfile {
                provider: editor.provider.clone(),
                profile: editor.profile.clone(),
                model: editor.model.clone(),
                effort: editor.effort.clone(),
            });
        }
        KeyCode::Enter => {
            editor.field = next_profile_field(editor.field, true);
        }
        _ => {}
    }
    if submitted.is_some() {
        state.profile_editor = None;
        state.profile_list = None;
        state.feedback = None;
    }
    submitted
}

const fn next_profile_field(field: ProfileEditorField, forward: bool) -> ProfileEditorField {
    match (field, forward) {
        (ProfileEditorField::Model, true) | (ProfileEditorField::Confirm, false) => {
            ProfileEditorField::Effort
        }
        (ProfileEditorField::Effort, true) | (ProfileEditorField::Model, false) => {
            ProfileEditorField::Confirm
        }
        (ProfileEditorField::Confirm, true) | (ProfileEditorField::Effort, false) => {
            ProfileEditorField::Model
        }
    }
}

fn cycle_effort(current: &str, forward: bool) -> &'static str {
    match (current, forward) {
        ("medium", true) | ("low", false) => "high",
        ("high", true) | ("medium", false) => "low",
        (_, _) => "medium",
    }
}

fn open_picker(state: &mut InteractionState, purpose: PickerPurpose, snapshot: &DashboardSnapshot) {
    let candidates = picker_candidates(snapshot, purpose);
    if candidates.is_empty() {
        state.feedback = Some("no eligible configured provider".to_owned());
    } else {
        state.picker = Some(PickerState {
            purpose,
            selected: None,
            exact_task_id: if purpose.requires_exact_task() {
                selected_task_id(snapshot).map(str::to_owned)
            } else {
                None
            },
        });
        state.feedback = Some("select a provider explicitly, then press Enter".to_owned());
    }
}

fn open_task_bound_picker(
    state: &mut InteractionState,
    purpose: PickerPurpose,
    snapshot: &DashboardSnapshot,
) {
    debug_assert!(purpose.requires_exact_task());
    if selected_task_id(snapshot).is_none() {
        reject_task_scoped_control(state, true);
    } else {
        open_picker(state, purpose, snapshot);
    }
}

fn picker_action(
    code: KeyCode,
    snapshot: &DashboardSnapshot,
    state: &mut InteractionState,
) -> Result<Option<ControlAction>, TuiError> {
    let unsafe_confirmation = code == KeyCode::Enter
        && state.picker.as_ref().is_some_and(|picker| {
            picker.purpose.requires_exact_task()
                && picker
                    .exact_task_id
                    .as_deref()
                    .is_none_or(|task_id| selected_task_id(snapshot) != Some(task_id))
        });
    if unsafe_confirmation {
        reject_task_scoped_control(state, true);
        return Ok(None);
    }
    let Some(picker) = state.picker.as_mut() else {
        return Ok(None);
    };
    let candidates = picker_candidates(snapshot, picker.purpose);
    match code {
        KeyCode::Esc => {
            state.picker = None;
            state.feedback = None;
        }
        KeyCode::Down | KeyCode::Char('j') => {
            picker.selected = Some(next_index(picker.selected, candidates.len(), true));
        }
        KeyCode::Up | KeyCode::Char('k') => {
            picker.selected = Some(next_index(picker.selected, candidates.len(), false));
        }
        KeyCode::Char(digit) if digit.is_ascii_digit() && digit != '0' => {
            let index = usize::try_from(digit.to_digit(10).unwrap_or_default())
                .unwrap_or_default()
                .saturating_sub(1);
            if index < candidates.len() {
                picker.selected = Some(index);
            }
        }
        KeyCode::Enter => {
            let Some(index) = picker.selected else {
                state.feedback = Some("choose a provider before confirming".to_owned());
                return Ok(None);
            };
            let provider = candidates
                .get(index)
                .ok_or_else(|| invalid_control("selected provider is no longer available"))?
                .clone();
            let purpose = picker.purpose;
            state.picker = None;
            state.feedback = None;
            if purpose == PickerPurpose::UsageOverride {
                open_usage_editor(snapshot, state, &provider)?;
                return Ok(None);
            }
            return action_for_provider(snapshot, purpose, &provider).map(Some);
        }
        KeyCode::Char('q') => return Ok(Some(ControlAction::Quit)),
        _ => {}
    }
    Ok(None)
}

fn open_usage_editor(
    snapshot: &DashboardSnapshot,
    state: &mut InteractionState,
    provider: &str,
) -> Result<(), TuiError> {
    let draft = snapshot
        .usage_override_drafts
        .iter()
        .find(|draft| draft.provider == provider)
        .ok_or_else(|| invalid_control("usage override values have not been entered"))?;
    state.usage_editor = Some(UsageEditorState::from_draft(draft));
    state.feedback =
        Some("edit values; Delete clears a field; select Confirm and press Enter".to_owned());
    Ok(())
}

fn usage_editor_action(code: KeyCode, state: &mut InteractionState) -> Option<ControlAction> {
    let editor = state.usage_editor.as_mut()?;
    match code {
        KeyCode::Esc => {
            state.usage_editor = None;
            state.feedback = None;
        }
        KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
            editor.field = next_usage_field(editor.field, true);
        }
        KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
            editor.field = next_usage_field(editor.field, false);
        }
        KeyCode::Delete => {
            if let Some(value) = editor.selected_value_mut() {
                value.clear();
            }
        }
        KeyCode::Backspace => {
            if let Some(value) = editor.selected_value_mut() {
                value.pop();
            }
        }
        KeyCode::Char(character) if is_number_character(character) => {
            if let Some(value) = editor.selected_value_mut()
                && value.len() < 64
            {
                value.push(character);
            }
        }
        KeyCode::Enter if editor.field == UsageEditorField::Confirm => {
            let result = editor
                .draft()
                .and_then(|draft| usage_override_from_draft(&draft));
            match result {
                Ok(action) => {
                    state.usage_editor = None;
                    state.feedback = None;
                    return Some(action);
                }
                Err(error) => {
                    state.feedback = Some(error.to_string());
                }
            }
        }
        KeyCode::Enter => {
            editor.field = next_usage_field(editor.field, true);
        }
        KeyCode::Char('q') => return Some(ControlAction::Quit),
        _ => {}
    }
    None
}

fn next_usage_field(field: UsageEditorField, forward: bool) -> UsageEditorField {
    match (field, forward) {
        (UsageEditorField::Used, true) | (UsageEditorField::Remaining, false) => {
            UsageEditorField::Limit
        }
        (UsageEditorField::Limit, true) | (UsageEditorField::Confirm, false) => {
            UsageEditorField::Remaining
        }
        (UsageEditorField::Remaining, true) | (UsageEditorField::Used, false) => {
            UsageEditorField::Confirm
        }
        (UsageEditorField::Confirm, true) | (UsageEditorField::Limit, false) => {
            UsageEditorField::Used
        }
    }
}

fn is_number_character(character: char) -> bool {
    character.is_ascii_digit() || matches!(character, '.' | 'e' | 'E' | '+' | '-')
}

fn display_optional_number(value: Option<f64>) -> String {
    value.map_or_else(String::new, |value| value.to_string())
}

fn parse_optional_number(value: &str, field: &str) -> Result<Option<f64>, TuiError> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    value
        .parse::<f64>()
        .map(Some)
        .map_err(|_| invalid_control(format!("usage override {field} is not a valid number")))
}

fn next_index(current: Option<usize>, len: usize, forward: bool) -> usize {
    match (current, forward) {
        (None, true) => 0,
        (None | Some(0), false) => len.saturating_sub(1),
        (Some(index), true) => (index + 1) % len,
        (Some(index), false) => index - 1,
    }
}

fn picker_candidates(snapshot: &DashboardSnapshot, purpose: PickerPurpose) -> Vec<String> {
    snapshot
        .provider_controls
        .iter()
        .filter(|option| match purpose {
            PickerPurpose::ManualProvider | PickerPurpose::Handover => option.enabled,
            PickerPurpose::ToggleEnabled => true,
            PickerPurpose::UsageOverride => snapshot
                .usage_override_drafts
                .iter()
                .any(|draft| draft.provider == option.provider),
        })
        .map(|option| option.provider.clone())
        .collect()
}

fn action_for_provider(
    snapshot: &DashboardSnapshot,
    purpose: PickerPurpose,
    provider: &str,
) -> Result<ControlAction, TuiError> {
    match purpose {
        PickerPurpose::ManualProvider => Ok(ControlAction::SelectProvider {
            task_id: required_task_id(snapshot)?,
            provider: exact_authority(provider, "provider identity")?,
        }),
        PickerPurpose::ToggleEnabled => {
            let option = snapshot
                .provider_controls
                .iter()
                .find(|option| option.provider == provider)
                .ok_or_else(|| invalid_control("provider is not configured"))?;
            Ok(ControlAction::SetProviderEnabled {
                provider: exact_authority(provider, "provider identity")?,
                enabled: !option.enabled,
            })
        }
        PickerPurpose::Handover => Ok(ControlAction::Handover {
            task_id: required_task_id(snapshot)?,
            to_provider: exact_authority(provider, "provider identity")?,
        }),
        PickerPurpose::UsageOverride => Err(invalid_control(
            "usage override must be confirmed through the value editor",
        )),
    }
}

fn required_task_id(snapshot: &DashboardSnapshot) -> Result<String, TuiError> {
    exact_authority(&snapshot.task.id, "task id")
}

fn selected_task_id(snapshot: &DashboardSnapshot) -> Option<&str> {
    (!snapshot.task.id.is_empty()).then_some(snapshot.task.id.as_str())
}

const TASK_SCOPED_CONTROLS_UNAVAILABLE: &str =
    "task-scoped controls unavailable without an exact selected task";

fn reject_task_scoped_control(state: &mut InteractionState, reset_unsafe_state: bool) {
    if reset_unsafe_state {
        state.picker = None;
        state.cancel_confirmation = None;
    }
    state.feedback = Some(TASK_SCOPED_CONTROLS_UNAVAILABLE.to_owned());
}

const fn is_task_bound_dashboard_key(code: KeyCode) -> bool {
    matches!(code, KeyCode::Char('m' | 'p' | 'r' | 'c' | 'h'))
}

fn exact_authority(value: &str, field: &str) -> Result<String, TuiError> {
    validate_dashboard_authority(value, field)?;
    Ok(value.to_owned())
}

fn usage_override_from_draft(draft: &UsageOverrideDraft) -> Result<ControlAction, TuiError> {
    if draft.used.is_none() && draft.remaining.is_none() {
        return Err(invalid_control("usage override requires used or remaining"));
    }
    for (name, value) in [
        ("used", draft.used),
        ("limit", draft.limit),
        ("remaining", draft.remaining),
    ] {
        if value.is_some_and(|value| !value.is_finite() || value < 0.0) {
            return Err(invalid_control(format!(
                "usage override {name} must be finite and non-negative"
            )));
        }
    }
    if draft.limit.is_some_and(|limit| limit <= 0.0) {
        return Err(invalid_control(
            "usage override limit must be greater than zero",
        ));
    }
    if let Some(limit) = draft.limit
        && (draft.used.is_some_and(|used| used > limit)
            || draft.remaining.is_some_and(|remaining| remaining > limit))
    {
        return Err(invalid_control(
            "usage override used/remaining cannot exceed limit",
        ));
    }
    if let (Some(used), Some(limit), Some(remaining)) = (draft.used, draft.limit, draft.remaining)
        && (used + remaining - limit).abs() > f64::EPSILON * limit.max(1.0)
    {
        return Err(invalid_control(
            "usage override used plus remaining must equal limit",
        ));
    }
    Ok(ControlAction::UsageOverride {
        provider: exact_authority(&draft.provider, "usage provider")?,
        used: draft.used,
        limit: draft.limit,
        remaining: draft.remaining,
        entered_by: exact_authority(&draft.entered_by, "usage audit identity")?,
    })
}

fn invalid_control(message: impl Into<String>) -> TuiError {
    TuiError::InvalidControlInput(message.into())
}

fn validate_dashboard_authority(value: &str, field: &str) -> Result<(), TuiError> {
    if let Some(issue) = dashboard_authority_issue(value, field) {
        return Err(invalid_control(issue));
    }
    Ok(())
}

fn dashboard_authority_issue(value: &str, field: &str) -> Option<String> {
    if value.trim().is_empty() {
        Some(format!("{field} must not be blank"))
    } else if value.trim() != value {
        Some(format!("{field} contains surrounding whitespace"))
    } else if contains_unsafe_terminal_text(value) {
        Some(format!("{field} contains unsafe terminal text"))
    } else {
        None
    }
}

fn sanitize_dashboard_field(value: &mut String) {
    if let std::borrow::Cow::Owned(escaped) = escape_terminal_text(value) {
        *value = escaped;
    }
}

fn sanitize_dashboard_optional_field(value: &mut Option<String>) {
    if let Some(value) = value {
        sanitize_dashboard_field(value);
    }
}

fn sanitize_dashboard_fields(values: &mut [String]) {
    for value in values {
        sanitize_dashboard_field(value);
    }
}

fn render(frame: &mut Frame<'_>, snapshot: &DashboardSnapshot) {
    let has_selected_task = !snapshot.task.id.trim().is_empty();
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage(28),
            Constraint::Percentage(32),
            Constraint::Percentage(32),
            Constraint::Length(2),
        ])
        .split(frame.area());

    let top = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
        .split(rows[0]);
    render_task(frame, top[0], &snapshot.task);
    render_providers(frame, top[1], &snapshot.providers);

    let middle = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(rows[1]);
    if has_selected_task {
        render_routing(frame, middle[0], &snapshot.routing);
        render_handover(frame, middle[1], &snapshot.handover);
        render_verification(frame, rows[2], &snapshot.verification);
    } else {
        render_unselected_task_scope(frame, middle[0], " Routing ");
        render_unselected_task_scope(frame, middle[1], " Handover ");
        render_unselected_task_scope(frame, rows[2], " Verification ");
    }

    let help = Line::from(vec![
        Span::styled(
            "a",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(":auto  "),
        Span::styled("m", Style::default().fg(Color::Cyan)),
        Span::raw(":provider  "),
        Span::styled("e", Style::default().fg(Color::Cyan)),
        Span::raw(":enable/disable  "),
        Span::styled("p/r", Style::default().fg(Color::Cyan)),
        Span::raw(":pause/resume  "),
        Span::styled("h", Style::default().fg(Color::Cyan)),
        Span::raw(":handover  "),
        Span::styled("u", Style::default().fg(Color::Cyan)),
        Span::raw(":usage override  "),
        Span::styled("f", Style::default().fg(Color::Cyan)),
        Span::raw(":profiles  "),
        Span::styled("c/q", Style::default().fg(Color::Cyan)),
        Span::raw(":cancel/quit"),
    ]);
    frame.render_widget(Paragraph::new(help), rows[3]);
}

fn render_interactive(
    frame: &mut Frame<'_>,
    snapshot: &DashboardSnapshot,
    state: &InteractionState,
) {
    render(frame, snapshot);
    if let Some(task_id) = &state.cancel_confirmation {
        render_cancel_confirmation(frame, task_id);
    } else if let Some(confirmation) = &state.profile_reset_confirmation {
        render_profile_reset_confirmation(frame, confirmation, state.feedback.as_deref());
    } else if let Some(editor) = &state.profile_editor {
        render_profile_editor(frame, editor, state.feedback.as_deref());
    } else if let Some(list) = &state.profile_list {
        render_profile_list(frame, snapshot, list, state.feedback.as_deref());
    } else if let Some(editor) = &state.usage_editor {
        render_usage_editor(frame, editor, state.feedback.as_deref());
    } else if let Some(picker) = &state.picker {
        render_picker(frame, snapshot, picker, state.feedback.as_deref());
    } else if let Some(feedback) = &state.feedback {
        let area = legacy_feedback_area(frame.area());
        frame.render_widget(
            Paragraph::new(feedback.as_str())
                .style(Style::default().fg(Color::Yellow))
                .block(panel(" Control ")),
            area,
        );
    }
}

fn legacy_feedback_area(frame_area: Rect) -> Rect {
    let horizontal_margin = (frame_area.width / 2).min(2);
    let width = frame_area
        .width
        .saturating_sub(horizontal_margin.saturating_mul(2))
        .min(60);
    let height = frame_area.height.min(3);
    Rect::new(
        frame_area.x.saturating_add(horizontal_margin),
        frame_area.bottom().saturating_sub(height),
        width,
        height,
    )
    .intersection(frame_area)
}

fn legacy_cancel_action_document(task_id: &str) -> Vec<Line<'static>> {
    vec![
        Line::from(format!("Task ID: {task_id}")),
        Line::from("Request cancellation at the next safe checkpoint?"),
        Line::from("[READY] y: cancel exact task  n/Esc: close"),
    ]
}

fn legacy_cancel_modal(area: Rect) -> Rect {
    centered_rect(area.width.min(72), 7, area)
}

fn legacy_cancel_confirmation_ready(task_id: &str, area: Rect) -> bool {
    let modal = legacy_cancel_modal(area);
    let content = panel(" Confirm task cancellation ").inner(modal);
    if content.width == 0 || content.height == 0 {
        return false;
    }
    let visual_lines = Paragraph::new(legacy_cancel_action_document(task_id))
        .wrap(Wrap { trim: true })
        .line_count(content.width);
    visual_lines > 0 && visual_lines <= usize::from(content.height)
}

fn render_cancel_confirmation(frame: &mut Frame<'_>, task_id: &str) {
    let area = legacy_cancel_modal(frame.area());
    let lines = if legacy_cancel_confirmation_ready(task_id, frame.area()) {
        legacy_cancel_action_document(task_id)
    } else {
        vec![
            Line::from("[LOCKED]"),
            Line::from("resize to review exact task ID"),
            Line::from("n/Esc: close without cancelling"),
        ]
    };
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines)
            .block(panel(" Confirm task cancellation "))
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn render_profile_list(
    frame: &mut Frame<'_>,
    snapshot: &DashboardSnapshot,
    list: &ProfileListState,
    feedback: Option<&str>,
) {
    let width = frame.area().width.min(68);
    let height = u16::try_from(snapshot.model_profiles.len())
        .unwrap_or(u16::MAX)
        .saturating_add(9)
        .min(frame.area().height);
    let area = centered_rect(width, height, frame.area());
    let mut lines = vec![Line::from(
        "  Provider Profile  Model                        Effort Source",
    )];
    lines.extend(
        snapshot
            .model_profiles
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let marker = if list.selected == Some(index) {
                    ">"
                } else {
                    " "
                };
                let source = if row.customized { "custom" } else { "preset" };
                Line::from(format!(
                    "{marker} {:<7} {:<8} {:<28} {:<6} [{source}]",
                    row.provider, row.profile, row.model, row.effort,
                ))
            }),
    );
    lines.push(Line::from("economy: fast and cost-efficient simple work"));
    lines.push(Line::from("standard: everyday development work"));
    lines.push(Line::from(
        "premium: complex work requiring the highest quality",
    ));
    lines.push(Line::from(feedback.unwrap_or(
        "Up/Down or number: select  Enter: edit  Delete: reset  Esc: close",
    )));
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines)
            .block(panel(" Model profiles "))
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn render_profile_editor(
    frame: &mut Frame<'_>,
    editor: &ProfileEditorState,
    feedback: Option<&str>,
) {
    let area = centered_rect(frame.area().width.min(68), 9, frame.area());
    let presented_model = escape_terminal_text(&editor.model);
    let presented_effort = escape_terminal_text(&editor.effort);
    let lines = vec![
        Line::from(format!("{}.{}", editor.provider, editor.profile)),
        Line::from(format!(
            "{} Model: {}",
            if editor.field == ProfileEditorField::Model {
                ">"
            } else {
                " "
            },
            presented_model,
        )),
        Line::from(format!(
            "{} Effort: {}",
            if editor.field == ProfileEditorField::Effort {
                ">"
            } else {
                " "
            },
            presented_effort,
        )),
        Line::from(format!(
            "{} Confirm override",
            if editor.field == ProfileEditorField::Confirm {
                ">"
            } else {
                " "
            },
        )),
        Line::from("Up/Down: field  Left/Right/Space: effort"),
        Line::from(feedback.unwrap_or("Type model; Enter advances/submits; Esc cancels")),
    ];
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines)
            .block(panel(" Model profile editor "))
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn render_profile_reset_confirmation(
    frame: &mut Frame<'_>,
    confirmation: &ProfileResetConfirmation,
    feedback: Option<&str>,
) {
    let area = centered_rect(frame.area().width.min(52), 6, frame.area());
    let lines = vec![
        Line::from(format!(
            "{}.{}",
            confirmation.provider, confirmation.profile
        )),
        Line::from(feedback.unwrap_or("Reset override? y/N")),
        Line::from("y: reset  n/Esc: cancel"),
    ];
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines).block(panel(" Confirm profile reset ")),
        area,
    );
}

fn render_usage_editor(frame: &mut Frame<'_>, editor: &UsageEditorState, feedback: Option<&str>) {
    let area = centered_rect(frame.area().width.min(72), 11, frame.area());
    let rows = [
        (UsageEditorField::Used, "Used", editor.used.as_str()),
        (UsageEditorField::Limit, "Limit", editor.limit.as_str()),
        (
            UsageEditorField::Remaining,
            "Remaining",
            editor.remaining.as_str(),
        ),
    ];
    let mut lines = vec![Line::from(format!("Provider: {}", editor.provider))];
    lines.extend(rows.into_iter().map(|(field, label, value)| {
        let marker = if editor.field == field { ">" } else { " " };
        let value = if value.is_empty() { "<unset>" } else { value };
        Line::from(format!("{marker} {label}: {value}"))
    }));
    lines.push(Line::from(format!(
        "{} Confirm override",
        if editor.field == UsageEditorField::Confirm {
            ">"
        } else {
            " "
        }
    )));
    lines.push(Line::from(
        "Up/Down: field  type: edit  Backspace: erase  Delete: unset",
    ));
    lines.push(Line::from(feedback.unwrap_or(
        "Enter advances; Enter on Confirm submits; Esc cancels",
    )));
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines)
            .block(panel(" Usage override editor "))
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn render_picker(
    frame: &mut Frame<'_>,
    snapshot: &DashboardSnapshot,
    picker: &PickerState,
    feedback: Option<&str>,
) {
    let candidates = picker_candidates(snapshot, picker.purpose);
    let width = frame.area().width.min(64);
    let height = u16::try_from(candidates.len())
        .unwrap_or(u16::MAX)
        .saturating_add(5)
        .min(frame.area().height);
    let area = centered_rect(width, height, frame.area());
    let title = match picker.purpose {
        PickerPurpose::ManualProvider => " Select worker provider ",
        PickerPurpose::ToggleEnabled => " Enable / disable provider ",
        PickerPurpose::Handover => " Select handover target ",
        PickerPurpose::UsageOverride => " Select usage override provider ",
    };
    let mut lines = candidates
        .iter()
        .enumerate()
        .map(|(index, provider)| {
            let marker = if picker.selected == Some(index) {
                ">"
            } else {
                " "
            };
            let enabled = snapshot
                .provider_controls
                .iter()
                .find(|option| option.provider == *provider)
                .is_some_and(|option| option.enabled);
            Line::from(format!(
                "{marker} {}. {provider} [{}]",
                index + 1,
                if enabled { "enabled" } else { "disabled" }
            ))
        })
        .collect::<Vec<_>>();
    lines.push(Line::from(feedback.unwrap_or(
        "Up/Down or number selects; Enter confirms; Esc cancels",
    )));
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines)
            .block(panel(title))
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width.min(area.width),
        height.min(area.height),
    )
}

fn panel(title: &'static str) -> Block<'static> {
    Block::default().title(title).borders(Borders::ALL)
}

fn render_task(frame: &mut Frame<'_>, area: Rect, task: &TaskPanel) {
    if task.id.trim().is_empty() {
        frame.render_widget(
            Paragraph::new("No task selected; task-scoped controls are unavailable")
                .block(panel(" Task "))
                .wrap(Wrap { trim: true }),
            area,
        );
        return;
    }
    let text = vec![
        Line::from(format!("ID: {}", task.id)),
        Line::from(format!("State: {} / {}", task.state, task.phase)),
        Line::from(format!("Difficulty: {}", task.difficulty)),
        Line::from(format!("Risks: {}", task.risks.join(", "))),
        Line::from(task.objective.clone()),
    ];
    frame.render_widget(
        Paragraph::new(text)
            .block(panel(" Task "))
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn render_unselected_task_scope(frame: &mut Frame<'_>, area: Rect, title: &'static str) {
    frame.render_widget(
        Paragraph::new("No task selected; task-scoped data is hidden")
            .block(panel(title))
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn render_providers(frame: &mut Frame<'_>, area: Rect, providers: &[ProviderRow]) {
    let items = providers.iter().map(|provider| {
        ListItem::new(format!(
            "{} | {} | reset {} | {} / {} | {}",
            provider.provider,
            provider.usage,
            provider.reset,
            provider.source,
            provider.confidence,
            provider.health
        ))
    });
    frame.render_widget(List::new(items).block(panel(" Providers ")), area);
}

fn render_routing(frame: &mut Frame<'_>, area: Rect, routing: &RoutingPanel) {
    let mut lines = vec![
        Line::from(format!("Selected: {}", routing.selected)),
        Line::from(format!(
            "Profile: {} / effort {}",
            routing.profile, routing.effort
        )),
    ];
    lines.extend(
        routing
            .rationale
            .iter()
            .map(|line| Line::from(format!("- {line}"))),
    );
    if !routing.alternatives.is_empty() {
        lines.push(Line::from(format!(
            "Alternatives: {}",
            routing.alternatives.join(", ")
        )));
    }
    frame.render_widget(
        Paragraph::new(lines)
            .block(panel(" Routing "))
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn render_handover(frame: &mut Frame<'_>, area: Rect, handover: &HandoverPanel) {
    let lines = vec![
        Line::from(format!(
            "{} -> {}",
            handover.previous_provider, handover.next_provider
        )),
        Line::from(format!("Reason: {}", handover.reason)),
        Line::from(format!("Checkpoint: {}", handover.checkpoint)),
        Line::from(format!("Count: {}", handover.count)),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .block(panel(" Handover "))
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn render_verification(frame: &mut Frame<'_>, area: Rect, verification: &VerificationPanel) {
    let mut lines = vec![
        Line::from(format!("Changed files: {}", verification.changed_files)),
        Line::from(format!(
            "Approval required: {}",
            verification.approval_required
        )),
    ];
    lines.extend(
        verification
            .tests
            .iter()
            .map(|test| Line::from(format!("PASS {test}"))),
    );
    lines.extend(
        verification
            .failures
            .iter()
            .map(|failure| Line::from(format!("FAIL {failure}"))),
    );
    frame.render_widget(
        Paragraph::new(lines)
            .block(panel(" Verification "))
            .wrap(Wrap { trim: true }),
        area,
    );
}

/// Renders a validated, sanitized presentation copy to any backend without
/// entering raw mode. The raw renderer is intentionally not public:
///
/// ```compile_fail
/// use orchestrator_tui::render;
/// ```
///
/// # Errors
///
/// Returns an I/O error when the terminal backend cannot draw the frame.
pub fn draw_once<B: Backend>(
    terminal: &mut Terminal<B>,
    snapshot: &DashboardSnapshot,
) -> Result<(), io::Error> {
    let presentation = presentation_dashboard_snapshot(snapshot)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error.to_string()))?;
    terminal
        .draw(|frame| render(frame, &presentation))
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex},
    };

    use super::*;
    use ratatui::{
        TerminalOptions, Viewport,
        backend::{CrosstermBackend, TestBackend, WindowSize},
        buffer::Cell,
        layout::{Position, Size},
    };

    fn key(code: KeyCode) -> crossterm::event::KeyEvent {
        crossterm::event::KeyEvent::new(code, crossterm::event::KeyModifiers::NONE)
    }

    const fn area(width: u16, height: u16) -> Rect {
        Rect::new(0, 0, width, height)
    }

    const HOSTILE_DISPLAY: &str = "\u{d55c}\u{ae00}\u{1f642}\u{1b}]52;c;secret\u{7}\u{9b}[31m\u{202e}\u{202d}\u{2066}\u{2067}\u{2068}\u{2069}\u{206a}\u{206b}\u{206c}\u{206d}\u{206e}\u{206f}\u{2028}\u{2029}\u{200b}\u{2060}\u{feff}\u{e0001}";
    const ESCAPED_DISPLAY: &str = "\u{d55c}\u{ae00}\u{1f642}[U+001B]]52;c;secret[U+0007][U+009B][31m[U+202E][U+202D][U+2066][U+2067][U+2068][U+2069][U+206A][U+206B][U+206C][U+206D][U+206E][U+206F][U+2028][U+2029][U+200B][U+2060][U+FEFF][U+E0001]";

    fn required<T>(value: Option<T>, field: &str) -> Result<T, io::Error> {
        value.ok_or_else(|| io::Error::other(format!("test fixture is missing {field}")))
    }

    fn complete_dashboard(display: &str) -> DashboardSnapshot {
        DashboardSnapshot {
            task: TaskPanel {
                id: "task-safe".to_owned(),
                objective: display.to_owned(),
                state: display.to_owned(),
                difficulty: display.to_owned(),
                risks: vec![display.to_owned()],
                phase: display.to_owned(),
            },
            providers: vec![ProviderRow {
                provider: display.to_owned(),
                usage: display.to_owned(),
                reset: display.to_owned(),
                source: display.to_owned(),
                confidence: display.to_owned(),
                health: display.to_owned(),
            }],
            routing: RoutingPanel {
                selected: display.to_owned(),
                profile: display.to_owned(),
                effort: display.to_owned(),
                rationale: vec![display.to_owned()],
                alternatives: vec![display.to_owned()],
            },
            handover: HandoverPanel {
                previous_provider: display.to_owned(),
                next_provider: display.to_owned(),
                reason: display.to_owned(),
                checkpoint: display.to_owned(),
                count: 1,
            },
            verification: VerificationPanel {
                changed_files: 1,
                tests: vec![display.to_owned()],
                failures: vec![display.to_owned()],
                approval_required: true,
            },
            controls: ControlContext {
                automatic_routing_enabled: false,
                manual_provider: Some(display.to_owned()),
                handover_target: Some(display.to_owned()),
                usage_override: Some(UsageOverrideDraft {
                    provider: display.to_owned(),
                    used: Some(1.0),
                    limit: Some(2.0),
                    remaining: Some(1.0),
                    entered_by: display.to_owned(),
                }),
            },
            provider_controls: vec![ProviderControlOption {
                provider: "provider-safe".to_owned(),
                enabled: true,
            }],
            usage_override_drafts: vec![UsageOverrideDraft {
                provider: "provider-safe".to_owned(),
                used: Some(1.0),
                limit: Some(2.0),
                remaining: Some(1.0),
                entered_by: "operator-safe".to_owned(),
            }],
            model_profiles: vec![ModelProfileRow {
                provider: "provider-safe".to_owned(),
                profile: "profile-safe".to_owned(),
                model: "model-safe".to_owned(),
                effort: "medium".to_owned(),
                description: display.to_owned(),
                customized: true,
            }],
        }
    }

    struct LegacyScriptedEvents {
        steps: VecDeque<Option<Event>>,
        ready: Option<Event>,
    }

    impl LegacyScriptedEvents {
        fn new(steps: impl IntoIterator<Item = Option<Event>>) -> Self {
            Self {
                steps: steps.into_iter().collect(),
                ready: None,
            }
        }
    }

    impl LegacyEventSource for LegacyScriptedEvents {
        fn poll(&mut self, _timeout: Duration) -> io::Result<bool> {
            let step = self
                .steps
                .pop_front()
                .ok_or_else(|| io::Error::other("legacy event script exhausted"))?;
            self.ready = step;
            Ok(self.ready.is_some())
        }

        fn read(&mut self) -> io::Result<Event> {
            self.ready
                .take()
                .ok_or_else(|| io::Error::other("legacy event was not ready"))
        }
    }

    struct LegacyCountingBackend {
        inner: TestBackend,
        frames: Arc<Mutex<usize>>,
    }

    impl LegacyCountingBackend {
        fn new(width: u16, height: u16, frames: Arc<Mutex<usize>>) -> Self {
            Self {
                inner: TestBackend::new(width, height),
                frames,
            }
        }
    }

    impl Backend for LegacyCountingBackend {
        fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
        where
            I: Iterator<Item = (u16, u16, &'a Cell)>,
        {
            self.inner.draw(content)
        }

        fn hide_cursor(&mut self) -> io::Result<()> {
            self.inner.hide_cursor()
        }

        fn show_cursor(&mut self) -> io::Result<()> {
            self.inner.show_cursor()
        }

        fn get_cursor_position(&mut self) -> io::Result<Position> {
            self.inner.get_cursor_position()
        }

        fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
            self.inner.set_cursor_position(position)
        }

        fn clear(&mut self) -> io::Result<()> {
            self.inner.clear()
        }

        fn size(&self) -> io::Result<Size> {
            self.inner.size()
        }

        fn window_size(&mut self) -> io::Result<WindowSize> {
            self.inner.window_size()
        }

        fn flush(&mut self) -> io::Result<()> {
            *self
                .frames
                .lock()
                .map_err(|_| io::Error::other("legacy frame counter was poisoned"))? += 1;
            self.inner.flush()
        }
    }

    #[test]
    fn legacy_idle_and_ignored_events_do_not_draw() -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = DashboardSnapshot::default();
        let frames = Arc::new(Mutex::new(0));
        let mut terminal = Terminal::new(LegacyCountingBackend::new(120, 40, Arc::clone(&frames)))?;
        let mut events = LegacyScriptedEvents::new([
            None,
            None,
            Some(Event::FocusGained),
            Some(Event::Paste("ignored".to_owned())),
            Some(Event::Key(KeyEvent::new_with_kind(
                KeyCode::Char('m'),
                KeyModifiers::NONE,
                KeyEventKind::Release,
            ))),
            Some(Event::Key(KeyEvent::new(
                KeyCode::Char('c'),
                KeyModifiers::CONTROL,
            ))),
        ]);
        let mut state = InteractionState::default();

        assert_eq!(
            run_legacy_loop(&snapshot, &mut state, &mut terminal, &mut events,)?,
            LegacyTuiExit::ExitClient
        );
        assert_eq!(
            *frames
                .lock()
                .map_err(|_| io::Error::other("legacy frame counter was poisoned"))?,
            1
        );
        Ok(())
    }

    #[test]
    fn legacy_state_change_and_resize_each_draw_once() -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = DashboardSnapshot {
            task: TaskPanel {
                id: "task-1".to_owned(),
                ..TaskPanel::default()
            },
            ..DashboardSnapshot::default()
        };
        let frames = Arc::new(Mutex::new(0));
        let mut terminal = Terminal::new(LegacyCountingBackend::new(120, 40, Arc::clone(&frames)))?;
        let mut events = LegacyScriptedEvents::new([
            Some(Event::Key(key(KeyCode::Char('c')))),
            Some(Event::Resize(30, 6)),
            Some(Event::Key(key(KeyCode::Char('y')))),
            Some(Event::Key(KeyEvent::new(
                KeyCode::Char('c'),
                KeyModifiers::CONTROL,
            ))),
        ]);
        let mut state = InteractionState::default();

        assert_eq!(
            run_legacy_loop(&snapshot, &mut state, &mut terminal, &mut events,)?,
            LegacyTuiExit::ExitClient
        );
        assert_eq!(
            *frames
                .lock()
                .map_err(|_| io::Error::other("legacy frame counter was poisoned"))?,
            3
        );
        Ok(())
    }

    #[derive(Clone)]
    struct FakeTerminalControl {
        calls: Arc<Mutex<Vec<&'static str>>>,
        fail_operations: Vec<&'static str>,
        apply_then_error_operations: Vec<&'static str>,
    }

    impl FakeTerminalControl {
        fn record(&self, operation: &'static str) {
            if let Ok(mut calls) = self.calls.lock() {
                calls.push(operation);
            }
        }

        fn operation(&self, operation: &'static str) -> Result<(), io::Error> {
            self.record(operation);
            if self.fail_operations.contains(&operation) {
                Err(io::Error::other(format!("injected {operation} failure")))
            } else if self.apply_then_error_operations.contains(&operation) {
                Err(io::Error::other(format!(
                    "injected {operation} apply-then-error"
                )))
            } else {
                Ok(())
            }
        }
    }

    impl TerminalControl for FakeTerminalControl {
        fn enable_raw_mode(&mut self) -> Result<(), io::Error> {
            self.operation("enable_raw")
        }

        fn disable_raw_mode(&mut self) -> Result<(), io::Error> {
            self.operation("disable_raw")
        }

        fn enter_alternate_screen(&mut self) -> Result<(), io::Error> {
            self.operation("enter_alternate")
        }

        fn leave_alternate_screen(&mut self) -> Result<(), io::Error> {
            self.operation("leave_alternate")
        }

        fn enable_bracketed_paste(&mut self) -> Result<(), io::Error> {
            self.operation("enable_bracketed_paste")
        }

        fn disable_bracketed_paste(&mut self) -> Result<(), io::Error> {
            self.operation("disable_bracketed_paste")
        }

        fn restore_output_modes_for_cleanup(&mut self) -> Result<(), io::Error> {
            self.operation("control_restore_output_modes")
        }

        fn show_cursor_after_cleanup(&mut self) -> Result<(), io::Error> {
            self.operation("control_show_cursor")
        }
    }

    #[derive(Default)]
    struct FlushRecordingWriter {
        bytes: Vec<u8>,
        writes: usize,
        flushes: usize,
    }

    impl std::io::Write for FlushRecordingWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.writes += 1;
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flushes += 1;
            Ok(())
        }
    }

    #[test]
    fn cleanup_output_batch_and_final_cursor_emit_exact_flushed_ansi_in_order()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut writer = FlushRecordingWriter::default();

        write_ansi_output_mode_cleanup(&mut writer)?;
        write_ansi_cursor_command(&mut writer, Show)?;

        assert_eq!(writer.bytes, b"\x1b[?25l\x1b[?2004l\x1b[?1049l\x1b[?25h");
        assert_eq!(writer.writes, 2);
        assert_eq!(writer.flushes, 2);
        Ok(())
    }

    struct RestoreOrderBackend {
        inner: TestBackend,
        calls: Arc<Mutex<Vec<&'static str>>>,
    }

    impl RestoreOrderBackend {
        fn new(calls: Arc<Mutex<Vec<&'static str>>>) -> Self {
            Self {
                inner: TestBackend::new(80, 24),
                calls,
            }
        }

        fn record(&self, operation: &'static str) {
            if let Ok(mut calls) = self.calls.lock() {
                calls.push(operation);
            }
        }
    }

    impl Backend for RestoreOrderBackend {
        fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
        where
            I: Iterator<Item = (u16, u16, &'a Cell)>,
        {
            self.inner.draw(content)
        }

        fn hide_cursor(&mut self) -> io::Result<()> {
            self.record("backend_hide_cursor");
            self.inner.hide_cursor()
        }

        fn show_cursor(&mut self) -> io::Result<()> {
            self.record("backend_show_cursor");
            self.inner.show_cursor()
        }

        fn get_cursor_position(&mut self) -> io::Result<Position> {
            self.inner.get_cursor_position()
        }

        fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
            self.inner.set_cursor_position(position)
        }

        fn clear(&mut self) -> io::Result<()> {
            self.inner.clear()
        }

        fn size(&self) -> io::Result<Size> {
            self.inner.size()
        }

        fn window_size(&mut self) -> io::Result<WindowSize> {
            self.inner.window_size()
        }

        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }

    #[test]
    fn terminal_session_serializes_cleanup_cursor_around_mode_restore()
    -> Result<(), Box<dyn std::error::Error>> {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let terminal = Terminal::new(RestoreOrderBackend::new(Arc::clone(&calls)))?;

        run_terminal_session(
            terminal,
            FakeTerminalControl {
                calls: Arc::clone(&calls),
                fail_operations: Vec::new(),
                apply_then_error_operations: Vec::new(),
            },
            |terminal| {
                terminal.draw(|_| {})?;
                terminal.show_cursor()?;
                Ok(())
            },
        )?;

        assert_eq!(
            calls
                .lock()
                .map_err(|_| io::Error::other("terminal restore call log was poisoned"))?
                .as_slice(),
            [
                "enable_raw",
                "enter_alternate",
                "enable_bracketed_paste",
                "backend_hide_cursor",
                "backend_show_cursor",
                "control_restore_output_modes",
                "disable_raw",
                "control_show_cursor",
            ]
        );
        Ok(())
    }

    #[test]
    fn terminal_session_preserves_body_error_while_restoring_cleanup_cursor()
    -> Result<(), Box<dyn std::error::Error>> {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let terminal = Terminal::new(TestBackend::new(80, 24))?;

        let Err(error) = run_terminal_session(
            terminal,
            FakeTerminalControl {
                calls: Arc::clone(&calls),
                fail_operations: Vec::new(),
                apply_then_error_operations: Vec::new(),
            },
            |_| -> Result<(), TuiError> { Err(TuiError::Driver("body failed".to_owned())) },
        ) else {
            return Err(io::Error::other("terminal session unexpectedly succeeded").into());
        };

        assert_eq!(error.to_string(), "workspace driver failed: body failed");
        assert_eq!(
            calls
                .lock()
                .map_err(|_| io::Error::other("terminal restore call log was poisoned"))?
                .as_slice(),
            [
                "enable_raw",
                "enter_alternate",
                "enable_bracketed_paste",
                "control_restore_output_modes",
                "disable_raw",
                "control_show_cursor",
            ]
        );
        Ok(())
    }

    #[test]
    fn terminal_session_restores_cleanup_cursor_before_resuming_panic()
    -> Result<(), Box<dyn std::error::Error>> {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let terminal = Terminal::new(TestBackend::new(80, 24))?;

        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _: Result<(), TuiError> = run_terminal_session(
                terminal,
                FakeTerminalControl {
                    calls: Arc::clone(&calls),
                    fail_operations: Vec::new(),
                    apply_then_error_operations: Vec::new(),
                },
                |_| -> Result<(), TuiError> {
                    std::panic::resume_unwind(Box::new("injected terminal body panic"))
                },
            );
        }));

        assert!(panic.is_err());
        assert_eq!(
            calls
                .lock()
                .map_err(|_| io::Error::other("terminal restore call log was poisoned"))?
                .as_slice(),
            [
                "enable_raw",
                "enter_alternate",
                "enable_bracketed_paste",
                "control_restore_output_modes",
                "disable_raw",
                "control_show_cursor",
            ]
        );
        Ok(())
    }

    #[test]
    fn cleanup_output_batch_error_is_surfaced_after_conservative_mode_recovery()
    -> Result<(), Box<dyn std::error::Error>> {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let terminal = Terminal::new(TestBackend::new(80, 24))?;

        let Err(error) = run_terminal_session(
            terminal,
            FakeTerminalControl {
                calls: Arc::clone(&calls),
                fail_operations: vec!["control_restore_output_modes"],
                apply_then_error_operations: Vec::new(),
            },
            |_| Ok(()),
        ) else {
            return Err(io::Error::other("terminal session unexpectedly succeeded").into());
        };

        assert!(error.to_string().contains("control_restore_output_modes"));
        assert_eq!(
            calls
                .lock()
                .map_err(|_| io::Error::other("terminal restore call log was poisoned"))?
                .as_slice(),
            [
                "enable_raw",
                "enter_alternate",
                "enable_bracketed_paste",
                "control_restore_output_modes",
                "disable_bracketed_paste",
                "leave_alternate",
                "disable_raw",
                "control_show_cursor",
            ]
        );
        Ok(())
    }

    #[test]
    fn cleanup_show_error_is_surfaced_and_drop_retries_after_modes()
    -> Result<(), Box<dyn std::error::Error>> {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let terminal = Terminal::new(TestBackend::new(80, 24))?;

        let Err(error) = run_terminal_session(
            terminal,
            FakeTerminalControl {
                calls: Arc::clone(&calls),
                fail_operations: vec!["control_show_cursor"],
                apply_then_error_operations: Vec::new(),
            },
            |_| Ok(()),
        ) else {
            return Err(io::Error::other("terminal session unexpectedly succeeded").into());
        };

        assert!(error.to_string().contains("control_show_cursor"));
        assert_eq!(
            calls
                .lock()
                .map_err(|_| io::Error::other("terminal restore call log was poisoned"))?
                .as_slice(),
            [
                "enable_raw",
                "enter_alternate",
                "enable_bracketed_paste",
                "control_restore_output_modes",
                "disable_raw",
                "control_show_cursor",
                "control_show_cursor",
            ]
        );
        Ok(())
    }

    #[test]
    fn failed_fallback_mode_restore_never_shows_cleanup_cursor_early()
    -> Result<(), Box<dyn std::error::Error>> {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let terminal = Terminal::new(TestBackend::new(80, 24))?;

        let Err(error) = run_terminal_session(
            terminal,
            FakeTerminalControl {
                calls: Arc::clone(&calls),
                fail_operations: vec!["control_restore_output_modes", "leave_alternate"],
                apply_then_error_operations: Vec::new(),
            },
            |_| Ok(()),
        ) else {
            return Err(io::Error::other("terminal session unexpectedly succeeded").into());
        };

        assert!(error.to_string().contains("control_restore_output_modes"));
        assert_eq!(
            calls
                .lock()
                .map_err(|_| io::Error::other("terminal restore call log was poisoned"))?
                .as_slice(),
            [
                "enable_raw",
                "enter_alternate",
                "enable_bracketed_paste",
                "control_restore_output_modes",
                "disable_bracketed_paste",
                "leave_alternate",
                "disable_raw",
                "leave_alternate",
            ]
        );
        Ok(())
    }

    #[test]
    fn every_terminal_setup_failure_conservatively_unwinds_the_attempted_stage_in_reverse_order()
    -> Result<(), Box<dyn std::error::Error>> {
        for (failure, expected) in [
            ("enable_raw", vec!["enable_raw", "disable_raw"]),
            (
                "enter_alternate",
                vec![
                    "enable_raw",
                    "enter_alternate",
                    "leave_alternate",
                    "disable_raw",
                ],
            ),
            (
                "enable_bracketed_paste",
                vec![
                    "enable_raw",
                    "enter_alternate",
                    "enable_bracketed_paste",
                    "disable_bracketed_paste",
                    "leave_alternate",
                    "disable_raw",
                ],
            ),
        ] {
            for apply_then_error in [false, true] {
                let calls = Arc::new(Mutex::new(Vec::new()));
                let result = TerminalGuard::enter(FakeTerminalControl {
                    calls: Arc::clone(&calls),
                    fail_operations: (!apply_then_error).then_some(failure).into_iter().collect(),
                    apply_then_error_operations: apply_then_error
                        .then_some(failure)
                        .into_iter()
                        .collect(),
                });
                assert!(result.is_err());
                let recorded = calls
                    .lock()
                    .map_err(|_| io::Error::other("fake terminal call log was poisoned"))?
                    .clone();
                assert_eq!(
                    recorded, expected,
                    "setup failure at {failure}, apply_then_error={apply_then_error}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn setup_error_remains_primary_and_drop_retries_a_failed_conservative_inverse()
    -> Result<(), Box<dyn std::error::Error>> {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let Err(error) = TerminalGuard::enter(FakeTerminalControl {
            calls: Arc::clone(&calls),
            fail_operations: vec!["disable_bracketed_paste"],
            apply_then_error_operations: vec!["enable_bracketed_paste"],
        }) else {
            return Err(io::Error::other("setup unexpectedly succeeded").into());
        };

        assert!(error.to_string().contains("enable_bracketed_paste"));
        assert!(error.to_string().contains("apply-then-error"));
        assert_eq!(
            calls
                .lock()
                .map_err(|_| io::Error::other("fake terminal call log was poisoned"))?
                .as_slice(),
            [
                "enable_raw",
                "enter_alternate",
                "enable_bracketed_paste",
                "disable_bracketed_paste",
                "leave_alternate",
                "disable_raw",
                "disable_bracketed_paste",
            ]
        );
        Ok(())
    }

    #[test]
    fn explicit_terminal_restore_is_reverse_ordered_and_idempotent()
    -> Result<(), Box<dyn std::error::Error>> {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut guard = TerminalGuard::enter(FakeTerminalControl {
            calls: Arc::clone(&calls),
            fail_operations: Vec::new(),
            apply_then_error_operations: Vec::new(),
        })?;

        guard.restore()?;
        guard.restore()?;
        drop(guard);

        let recorded = calls
            .lock()
            .map_err(|_| io::Error::other("fake terminal call log was poisoned"))?
            .clone();
        assert_eq!(
            recorded,
            vec![
                "enable_raw",
                "enter_alternate",
                "enable_bracketed_paste",
                "disable_bracketed_paste",
                "leave_alternate",
                "disable_raw",
            ]
        );
        Ok(())
    }

    #[test]
    fn restore_continues_after_errors_and_drop_retries_only_failed_stages()
    -> Result<(), Box<dyn std::error::Error>> {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut guard = TerminalGuard::enter(FakeTerminalControl {
            calls: Arc::clone(&calls),
            fail_operations: vec!["disable_bracketed_paste", "leave_alternate"],
            apply_then_error_operations: Vec::new(),
        })?;

        let Err(error) = guard.restore() else {
            return Err(io::Error::other("cleanup unexpectedly succeeded").into());
        };
        assert!(error.to_string().contains("disable_bracketed_paste"));
        assert_eq!(
            calls
                .lock()
                .map_err(|_| io::Error::other("fake terminal call log was poisoned"))?
                .as_slice(),
            [
                "enable_raw",
                "enter_alternate",
                "enable_bracketed_paste",
                "disable_bracketed_paste",
                "leave_alternate",
                "disable_raw",
            ]
        );

        drop(guard);
        assert_eq!(
            calls
                .lock()
                .map_err(|_| io::Error::other("fake terminal call log was poisoned"))?
                .as_slice(),
            [
                "enable_raw",
                "enter_alternate",
                "enable_bracketed_paste",
                "disable_bracketed_paste",
                "leave_alternate",
                "disable_raw",
                "disable_bracketed_paste",
                "leave_alternate",
            ]
        );
        Ok(())
    }

    #[test]
    fn body_errors_win_while_normal_return_surfaces_restore_errors()
    -> Result<(), Box<dyn std::error::Error>> {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut guard = TerminalGuard::enter(FakeTerminalControl {
            calls,
            fail_operations: vec!["disable_bracketed_paste"],
            apply_then_error_operations: Vec::new(),
        })?;
        let Err(body_error) = finish_with_terminal_restore::<(), _>(
            Err(TuiError::Driver("body failed".to_owned())),
            &mut guard,
        ) else {
            return Err(io::Error::other("body error was lost").into());
        };
        assert_eq!(
            body_error.to_string(),
            "workspace driver failed: body failed"
        );

        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut guard = TerminalGuard::enter(FakeTerminalControl {
            calls,
            fail_operations: vec!["disable_bracketed_paste"],
            apply_then_error_operations: Vec::new(),
        })?;
        let Err(restore_error) = finish_with_terminal_restore(Ok(()), &mut guard) else {
            return Err(io::Error::other("restore error was not surfaced").into());
        };
        assert!(
            restore_error
                .to_string()
                .contains("disable_bracketed_paste")
        );
        Ok(())
    }

    #[test]
    fn handover_action_contains_task_and_target() -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = DashboardSnapshot {
            task: TaskPanel {
                id: "task-1".to_owned(),
                ..TaskPanel::default()
            },
            provider_controls: vec![ProviderControlOption {
                provider: "claude".to_owned(),
                enabled: true,
            }],
            ..DashboardSnapshot::default()
        };
        let mut state = InteractionState::default();
        assert_eq!(
            action_for_key(KeyCode::Char('h'), &snapshot, &mut state)?,
            None
        );
        assert_eq!(action_for_key(KeyCode::Enter, &snapshot, &mut state)?, None);
        assert_eq!(
            action_for_key(KeyCode::Char('1'), &snapshot, &mut state)?,
            None
        );
        assert_eq!(
            action_for_key(KeyCode::Enter, &snapshot, &mut state)?,
            Some(ControlAction::Handover {
                task_id: "task-1".to_owned(),
                to_provider: "claude".to_owned(),
            })
        );
        Ok(())
    }

    #[test]
    fn usage_override_editor_emits_only_edited_values_after_final_confirmation()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = DashboardSnapshot {
            provider_controls: vec![ProviderControlOption {
                provider: "codex".to_owned(),
                enabled: true,
            }],
            usage_override_drafts: vec![UsageOverrideDraft {
                provider: "codex".to_owned(),
                used: Some(25.0),
                limit: Some(100.0),
                remaining: Some(75.0),
                entered_by: "enterprise-admin".to_owned(),
            }],
            ..DashboardSnapshot::default()
        };
        let mut state = InteractionState::default();
        assert_eq!(
            action_for_key(KeyCode::Char('u'), &snapshot, &mut state)?,
            None
        );
        assert_eq!(action_for_key(KeyCode::Down, &snapshot, &mut state)?, None);
        assert_eq!(action_for_key(KeyCode::Enter, &snapshot, &mut state)?, None);
        assert!(state.picker.is_none());
        assert_eq!(
            state
                .usage_editor
                .as_ref()
                .map(|editor| editor.used.as_str()),
            Some("25")
        );

        assert_eq!(
            action_for_key(KeyCode::Delete, &snapshot, &mut state)?,
            None
        );
        assert_eq!(
            action_for_key(KeyCode::Char('4'), &snapshot, &mut state)?,
            None
        );
        assert_eq!(
            action_for_key(KeyCode::Char('0'), &snapshot, &mut state)?,
            None
        );
        assert_eq!(action_for_key(KeyCode::Down, &snapshot, &mut state)?, None);
        assert_eq!(action_for_key(KeyCode::Down, &snapshot, &mut state)?, None);
        assert_eq!(
            action_for_key(KeyCode::Delete, &snapshot, &mut state)?,
            None
        );
        assert_eq!(
            action_for_key(KeyCode::Char('6'), &snapshot, &mut state)?,
            None
        );
        assert_eq!(
            action_for_key(KeyCode::Char('0'), &snapshot, &mut state)?,
            None
        );
        assert_eq!(action_for_key(KeyCode::Down, &snapshot, &mut state)?, None);
        assert_eq!(
            action_for_key(KeyCode::Enter, &snapshot, &mut state)?,
            Some(ControlAction::UsageOverride {
                provider: "codex".to_owned(),
                used: Some(40.0),
                limit: Some(100.0),
                remaining: Some(60.0),
                entered_by: "enterprise-admin".to_owned(),
            })
        );
        assert!(state.usage_editor.is_none());
        Ok(())
    }

    #[test]
    fn usage_override_editor_keeps_invalid_input_open_and_escape_cancels()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = DashboardSnapshot {
            provider_controls: vec![ProviderControlOption {
                provider: "codex".to_owned(),
                enabled: true,
            }],
            usage_override_drafts: vec![UsageOverrideDraft {
                provider: "codex".to_owned(),
                used: None,
                limit: Some(100.0),
                remaining: None,
                entered_by: "enterprise-admin".to_owned(),
            }],
            ..DashboardSnapshot::default()
        };
        let mut state = InteractionState::default();
        action_for_key(KeyCode::Char('u'), &snapshot, &mut state)?;
        action_for_key(KeyCode::Char('1'), &snapshot, &mut state)?;
        action_for_key(KeyCode::Enter, &snapshot, &mut state)?;
        action_for_key(KeyCode::Up, &snapshot, &mut state)?;
        assert_eq!(action_for_key(KeyCode::Enter, &snapshot, &mut state)?, None);
        assert!(state.usage_editor.is_some());
        assert!(
            state
                .feedback
                .as_deref()
                .is_some_and(|message| message.contains("requires used or remaining"))
        );
        assert_eq!(action_for_key(KeyCode::Esc, &snapshot, &mut state)?, None);
        assert!(state.usage_editor.is_none());
        assert!(state.feedback.is_none());
        Ok(())
    }

    #[test]
    fn usage_override_editor_preserves_provider_specific_values_and_optional_limit()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = DashboardSnapshot {
            provider_controls: vec![
                ProviderControlOption {
                    provider: "codex".to_owned(),
                    enabled: true,
                },
                ProviderControlOption {
                    provider: "claude".to_owned(),
                    enabled: true,
                },
            ],
            usage_override_drafts: vec![
                UsageOverrideDraft {
                    provider: "codex".to_owned(),
                    used: Some(10.0),
                    limit: Some(100.0),
                    remaining: Some(90.0),
                    entered_by: "admin".to_owned(),
                },
                UsageOverrideDraft {
                    provider: "claude".to_owned(),
                    used: Some(7.0),
                    limit: Some(50.0),
                    remaining: Some(43.0),
                    entered_by: "admin".to_owned(),
                },
            ],
            ..DashboardSnapshot::default()
        };
        let mut state = InteractionState::default();
        action_for_key(KeyCode::Char('u'), &snapshot, &mut state)?;
        action_for_key(KeyCode::Char('2'), &snapshot, &mut state)?;
        action_for_key(KeyCode::Enter, &snapshot, &mut state)?;
        assert_eq!(
            state
                .usage_editor
                .as_ref()
                .map(|editor| (editor.provider.as_str(), editor.used.as_str())),
            Some(("claude", "7"))
        );
        action_for_key(KeyCode::Down, &snapshot, &mut state)?;
        action_for_key(KeyCode::Delete, &snapshot, &mut state)?;
        action_for_key(KeyCode::Down, &snapshot, &mut state)?;
        action_for_key(KeyCode::Down, &snapshot, &mut state)?;
        assert_eq!(
            action_for_key(KeyCode::Enter, &snapshot, &mut state)?,
            Some(ControlAction::UsageOverride {
                provider: "claude".to_owned(),
                used: Some(7.0),
                limit: None,
                remaining: Some(43.0),
                entered_by: "admin".to_owned(),
            })
        );
        Ok(())
    }

    #[test]
    fn usage_override_validation_rejects_non_finite_negative_and_inconsistent_values() {
        let invalid_values = [
            UsageOverrideDraft {
                provider: "codex".to_owned(),
                used: Some(f64::INFINITY),
                limit: None,
                remaining: None,
                entered_by: "admin".to_owned(),
            },
            UsageOverrideDraft {
                provider: "codex".to_owned(),
                used: Some(-1.0),
                limit: None,
                remaining: None,
                entered_by: "admin".to_owned(),
            },
            UsageOverrideDraft {
                provider: "codex".to_owned(),
                used: Some(80.0),
                limit: Some(100.0),
                remaining: Some(30.0),
                entered_by: "admin".to_owned(),
            },
        ];
        assert!(
            invalid_values
                .iter()
                .all(|draft| usage_override_from_draft(draft).is_err())
        );
    }

    #[test]
    fn provider_toggle_requires_explicit_selection() -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = DashboardSnapshot {
            provider_controls: vec![
                ProviderControlOption {
                    provider: "codex".to_owned(),
                    enabled: true,
                },
                ProviderControlOption {
                    provider: "claude".to_owned(),
                    enabled: false,
                },
            ],
            ..DashboardSnapshot::default()
        };
        let mut state = InteractionState::default();
        assert_eq!(
            action_for_key(KeyCode::Char('e'), &snapshot, &mut state)?,
            None
        );
        assert_eq!(action_for_key(KeyCode::Enter, &snapshot, &mut state)?, None);
        assert_eq!(
            action_for_key(KeyCode::Char('2'), &snapshot, &mut state)?,
            None
        );
        assert_eq!(
            action_for_key(KeyCode::Enter, &snapshot, &mut state)?,
            Some(ControlAction::SetProviderEnabled {
                provider: "claude".to_owned(),
                enabled: true,
            })
        );
        Ok(())
    }

    #[test]
    fn profile_editor_emits_validated_model_and_effort() -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = DashboardSnapshot {
            model_profiles: vec![ModelProfileRow {
                provider: "claude".to_owned(),
                profile: "premium".to_owned(),
                model: "claude-fable-5".to_owned(),
                effort: "high".to_owned(),
                description: "complex work requiring the highest quality".to_owned(),
                customized: false,
            }],
            ..DashboardSnapshot::default()
        };
        let mut state = InteractionState::default();
        action_for_key(KeyCode::Char('f'), &snapshot, &mut state)?;
        action_for_key(KeyCode::Down, &snapshot, &mut state)?;
        action_for_key(KeyCode::Enter, &snapshot, &mut state)?;
        action_for_key(KeyCode::End, &snapshot, &mut state)?;
        action_for_key(KeyCode::Char('x'), &snapshot, &mut state)?;
        action_for_key(KeyCode::Down, &snapshot, &mut state)?;
        action_for_key(KeyCode::Down, &snapshot, &mut state)?;
        assert_eq!(
            action_for_key(KeyCode::Enter, &snapshot, &mut state)?,
            Some(ControlAction::SetModelProfile {
                provider: "claude".to_owned(),
                profile: "premium".to_owned(),
                model: "claude-fable-5x".to_owned(),
                effort: "high".to_owned(),
            })
        );
        Ok(())
    }

    #[test]
    fn profile_reset_requires_explicit_confirmation() -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = DashboardSnapshot {
            model_profiles: vec![ModelProfileRow {
                provider: "gemini".to_owned(),
                profile: "standard".to_owned(),
                model: "company-gemini".to_owned(),
                effort: "medium".to_owned(),
                description: "everyday development work".to_owned(),
                customized: true,
            }],
            ..DashboardSnapshot::default()
        };
        let mut state = InteractionState::default();
        action_for_key(KeyCode::Char('f'), &snapshot, &mut state)?;
        action_for_key(KeyCode::Down, &snapshot, &mut state)?;
        assert_eq!(
            action_for_key(KeyCode::Delete, &snapshot, &mut state)?,
            None
        );
        assert!(state.profile_reset_confirmation.is_some());
        assert_eq!(
            action_for_key(KeyCode::Char('y'), &snapshot, &mut state)?,
            Some(ControlAction::ResetModelProfile {
                provider: "gemini".to_owned(),
                profile: "standard".to_owned(),
            })
        );
        Ok(())
    }

    #[test]
    fn legacy_cancel_requires_bare_c_then_unmodified_press_y_for_the_displayed_task()
    -> Result<(), Box<dyn std::error::Error>> {
        use crossterm::event::{KeyEvent, KeyEventKind, KeyModifiers};

        let snapshot = DashboardSnapshot {
            task: TaskPanel {
                id: "task-b-exact".to_owned(),
                ..TaskPanel::default()
            },
            ..DashboardSnapshot::default()
        };
        for ignored in [
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::ALT),
            KeyEvent::new_with_kind(KeyCode::Char('c'), KeyModifiers::NONE, KeyEventKind::Repeat),
            KeyEvent::new_with_kind(
                KeyCode::Char('c'),
                KeyModifiers::NONE,
                KeyEventKind::Release,
            ),
        ] {
            let mut state = InteractionState::default();
            assert_eq!(
                legacy_action_for_key(ignored, &snapshot, &mut state, area(80, 24))?,
                None
            );
            assert!(state.cancel_confirmation.is_none());
        }

        let mut state = InteractionState::default();
        assert_eq!(
            legacy_action_for_key(key(KeyCode::Char('c')), &snapshot, &mut state, area(80, 24),)?,
            None
        );
        assert_eq!(state.cancel_confirmation.as_deref(), Some("task-b-exact"));
        for ignored in [
            KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
            KeyEvent::new_with_kind(KeyCode::Char('y'), KeyModifiers::NONE, KeyEventKind::Repeat),
            KeyEvent::new_with_kind(
                KeyCode::Char('y'),
                KeyModifiers::NONE,
                KeyEventKind::Release,
            ),
        ] {
            assert_eq!(
                legacy_action_for_key(ignored, &snapshot, &mut state, area(80, 24))?,
                None
            );
            assert_eq!(state.cancel_confirmation.as_deref(), Some("task-b-exact"));
        }
        assert_eq!(
            legacy_action_for_key(key(KeyCode::Char('y')), &snapshot, &mut state, area(80, 24),)?,
            Some(LegacyTuiExit::Action(ControlAction::Cancel {
                task_id: "task-b-exact".to_owned(),
            }))
        );
        Ok(())
    }

    #[test]
    fn legacy_base_exit_keys_distinguish_workspace_return_and_client_exit()
    -> Result<(), Box<dyn std::error::Error>> {
        use crossterm::event::{KeyEvent, KeyModifiers};

        let snapshot = DashboardSnapshot::default();
        for code in [KeyCode::Char('q'), KeyCode::Esc] {
            assert_eq!(
                legacy_action_for_key(
                    key(code),
                    &snapshot,
                    &mut InteractionState::default(),
                    area(80, 24),
                )?,
                Some(LegacyTuiExit::ReturnToWorkspace)
            );
        }
        assert_eq!(
            legacy_action_for_key(
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                &snapshot,
                &mut InteractionState::default(),
                area(80, 24),
            )?,
            Some(LegacyTuiExit::ExitClient)
        );
        Ok(())
    }

    #[test]
    fn legacy_dashboard_rejects_every_task_bound_key_without_an_exact_task_nonfatally()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = DashboardSnapshot {
            provider_controls: vec![ProviderControlOption {
                provider: "codex".to_owned(),
                enabled: true,
            }],
            ..DashboardSnapshot::default()
        };

        for code in [
            KeyCode::Char('p'),
            KeyCode::Char('r'),
            KeyCode::Char('c'),
            KeyCode::Char('m'),
            KeyCode::Char('h'),
        ] {
            let mut state = InteractionState::default();
            assert_eq!(
                legacy_action_for_key(key(code), &snapshot, &mut state, area(80, 24))?,
                None,
                "task-bound key {code:?} must not exit or dispatch"
            );
            assert!(state.picker.is_none(), "task-bound key {code:?}");
            assert!(
                state.cancel_confirmation.is_none(),
                "task-bound key {code:?}"
            );
            assert!(
                state
                    .feedback
                    .as_deref()
                    .is_some_and(|message| message.contains("task-scoped controls unavailable")),
                "task-bound key {code:?} must leave visible fail-closed feedback"
            );
        }

        let mut state = InteractionState::default();
        legacy_action_for_key(key(KeyCode::Char('p')), &snapshot, &mut state, area(80, 24))?;
        let mut terminal = Terminal::new(TestBackend::new(80, 24))?;
        terminal.draw(|frame| render_interactive(frame, &snapshot, &state))?;
        let rendered = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect::<String>();
        assert!(rendered.contains("task-scoped controls unavailable"));
        Ok(())
    }

    #[test]
    fn legacy_task_bound_picker_closes_when_the_selected_task_disappears()
    -> Result<(), Box<dyn std::error::Error>> {
        let selected = DashboardSnapshot {
            task: TaskPanel {
                id: "task-b-exact".to_owned(),
                ..TaskPanel::default()
            },
            provider_controls: vec![ProviderControlOption {
                provider: "codex".to_owned(),
                enabled: true,
            }],
            ..DashboardSnapshot::default()
        };
        let missing = DashboardSnapshot {
            provider_controls: selected.provider_controls.clone(),
            ..DashboardSnapshot::default()
        };

        for intent in [
            AdministrationIntent::Provider,
            AdministrationIntent::Handover,
        ] {
            let mut state = InteractionState::for_intent(intent, &selected);
            assert!(state.picker.is_some());
            assert_eq!(
                legacy_action_for_key(
                    key(KeyCode::Char('1')),
                    &selected,
                    &mut state,
                    area(80, 24),
                )?,
                None
            );
            assert_eq!(
                legacy_action_for_key(key(KeyCode::Enter), &missing, &mut state, area(80, 24),)?,
                None,
                "{intent:?} must not dispatch or exit after its exact task disappears"
            );
            assert!(state.picker.is_none(), "{intent:?}");
            assert!(
                state
                    .feedback
                    .as_deref()
                    .is_some_and(|message| message.contains("task-scoped controls unavailable")),
                "{intent:?} must explain why the picker was closed"
            );
        }
        Ok(())
    }

    #[test]
    fn legacy_task_bound_picker_never_retargets_when_the_exact_selection_changes()
    -> Result<(), Box<dyn std::error::Error>> {
        let task_a = DashboardSnapshot {
            task: TaskPanel {
                id: "task-a-exact".to_owned(),
                ..TaskPanel::default()
            },
            provider_controls: vec![ProviderControlOption {
                provider: "codex".to_owned(),
                enabled: true,
            }],
            ..DashboardSnapshot::default()
        };
        let task_b = DashboardSnapshot {
            task: TaskPanel {
                id: "task-b-different".to_owned(),
                ..TaskPanel::default()
            },
            provider_controls: task_a.provider_controls.clone(),
            ..DashboardSnapshot::default()
        };

        for intent in [
            AdministrationIntent::Provider,
            AdministrationIntent::Handover,
        ] {
            let mut state = InteractionState::for_intent(intent, &task_a);
            legacy_action_for_key(key(KeyCode::Char('1')), &task_a, &mut state, area(80, 24))?;
            assert_eq!(
                legacy_action_for_key(key(KeyCode::Enter), &task_b, &mut state, area(80, 24),)?,
                None,
                "{intent:?} must remain bound to task A"
            );
            assert!(state.picker.is_none());
            assert!(
                state
                    .feedback
                    .as_deref()
                    .is_some_and(|message| message.contains("task-scoped controls unavailable"))
            );
        }
        Ok(())
    }

    #[test]
    fn legacy_cancel_confirmation_closes_if_its_exact_selection_disappears()
    -> Result<(), Box<dyn std::error::Error>> {
        let selected = DashboardSnapshot {
            task: TaskPanel {
                id: "task-b-exact".to_owned(),
                ..TaskPanel::default()
            },
            ..DashboardSnapshot::default()
        };

        for current in [
            DashboardSnapshot::default(),
            DashboardSnapshot {
                task: TaskPanel {
                    id: "task-c-different".to_owned(),
                    ..TaskPanel::default()
                },
                ..DashboardSnapshot::default()
            },
        ] {
            let mut state = InteractionState::default();
            legacy_action_for_key(key(KeyCode::Char('c')), &selected, &mut state, area(80, 24))?;
            assert_eq!(
                legacy_action_for_key(key(KeyCode::Char('y')), &current, &mut state, area(80, 24),)?,
                None
            );
            assert!(state.cancel_confirmation.is_none());
            assert!(
                state
                    .feedback
                    .as_deref()
                    .is_some_and(|message| message.contains("task-scoped controls unavailable"))
            );
        }
        Ok(())
    }

    #[test]
    fn task_bound_administration_intent_does_not_preopen_without_an_exact_task() {
        let snapshot = DashboardSnapshot {
            provider_controls: vec![ProviderControlOption {
                provider: "codex".to_owned(),
                enabled: true,
            }],
            ..DashboardSnapshot::default()
        };

        for intent in [
            AdministrationIntent::Provider,
            AdministrationIntent::Handover,
        ] {
            let state = InteractionState::for_intent(intent, &snapshot);
            assert!(state.picker.is_none(), "{intent:?}");
            assert!(
                state
                    .feedback
                    .as_deref()
                    .is_some_and(|message| message.contains("task-scoped controls unavailable"))
            );
        }
    }

    #[test]
    fn missing_task_feedback_geometry_is_bounded_at_tiny_terminal_sizes()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = DashboardSnapshot::default();

        for (width, height) in [(12, 7), (1, 1), (0, 0)] {
            let mut state = InteractionState::default();
            assert_eq!(
                legacy_action_for_key(
                    key(KeyCode::Char('p')),
                    &snapshot,
                    &mut state,
                    area(width, height),
                )?,
                None
            );
            assert!(state.feedback.is_some());
            let mut terminal = Terminal::new(TestBackend::new(width, height))?;
            terminal.draw(|frame| render_interactive(frame, &snapshot, &state))?;
            let rendered = terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(ratatui::buffer::Cell::symbol)
                .collect::<String>();
            if width == 12 && height == 7 {
                assert!(rendered.contains("task"));
            }
        }
        Ok(())
    }

    #[test]
    fn legacy_picker_escape_closes_the_picker_before_base_escape_returns()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = DashboardSnapshot {
            task: TaskPanel {
                id: "task-b-exact".to_owned(),
                ..TaskPanel::default()
            },
            provider_controls: vec![ProviderControlOption {
                provider: "codex".to_owned(),
                enabled: true,
            }],
            ..DashboardSnapshot::default()
        };
        let mut state = InteractionState::for_intent(AdministrationIntent::Provider, &snapshot);
        assert!(state.picker.is_some());
        assert_eq!(
            legacy_action_for_key(key(KeyCode::Esc), &snapshot, &mut state, area(80, 24))?,
            None
        );
        assert!(state.picker.is_none());
        assert_eq!(
            legacy_action_for_key(key(KeyCode::Esc), &snapshot, &mut state, area(80, 24))?,
            Some(LegacyTuiExit::ReturnToWorkspace)
        );
        Ok(())
    }

    #[test]
    fn legacy_cancel_stays_locked_until_the_exact_identity_is_visible_and_can_be_closed()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = DashboardSnapshot {
            task: TaskPanel {
                id: "task-b-identity-that-does-not-fit-a-compact-terminal".to_owned(),
                ..TaskPanel::default()
            },
            ..DashboardSnapshot::default()
        };
        let mut state = InteractionState::default();
        legacy_action_for_key(key(KeyCode::Char('c')), &snapshot, &mut state, area(80, 24))?;
        assert_eq!(
            legacy_action_for_key(key(KeyCode::Char('y')), &snapshot, &mut state, area(30, 6),)?,
            None
        );
        assert!(state.cancel_confirmation.is_some());
        assert_eq!(
            legacy_action_for_key(key(KeyCode::Char('n')), &snapshot, &mut state, area(30, 6),)?,
            None
        );
        assert!(state.cancel_confirmation.is_none());

        legacy_action_for_key(key(KeyCode::Char('c')), &snapshot, &mut state, area(80, 24))?;
        assert_eq!(
            legacy_action_for_key(key(KeyCode::Esc), &snapshot, &mut state, area(30, 6))?,
            None
        );
        assert!(state.cancel_confirmation.is_none());
        Ok(())
    }

    #[test]
    fn legacy_cancel_requires_the_entire_wrapped_action_document_to_fit()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = DashboardSnapshot {
            task: TaskPanel {
                id: "x".to_owned(),
                ..TaskPanel::default()
            },
            ..DashboardSnapshot::default()
        };

        for blocked_area in [
            area(12, 7),
            area(12, 24),
            area(0, 0),
            area(1, 1),
            area(80, 2),
        ] {
            assert!(
                !legacy_cancel_confirmation_ready("x", blocked_area),
                "the full action document must be hidden at {blocked_area:?}"
            );
            let mut state = InteractionState::default();
            legacy_action_for_key(key(KeyCode::Char('c')), &snapshot, &mut state, area(80, 24))?;
            assert_eq!(
                legacy_action_for_key(
                    key(KeyCode::Char('y')),
                    &snapshot,
                    &mut state,
                    blocked_area,
                )?,
                None,
                "confirmation must fail closed at {blocked_area:?}"
            );
            assert_eq!(state.cancel_confirmation.as_deref(), Some("x"));
        }

        assert!(legacy_cancel_confirmation_ready("x", area(80, 24)));
        let mut state = InteractionState::default();
        legacy_action_for_key(key(KeyCode::Char('c')), &snapshot, &mut state, area(80, 24))?;
        assert_eq!(
            legacy_action_for_key(key(KeyCode::Char('y')), &snapshot, &mut state, area(80, 24),)?,
            Some(LegacyTuiExit::Action(ControlAction::Cancel {
                task_id: "x".to_owned(),
            }))
        );
        Ok(())
    }

    #[test]
    fn legacy_cancel_with_an_empty_task_id_is_nonfatal() -> Result<(), Box<dyn std::error::Error>> {
        let mut state = InteractionState::default();
        assert_eq!(
            legacy_action_for_key(
                key(KeyCode::Char('c')),
                &DashboardSnapshot::default(),
                &mut state,
                area(80, 24),
            )?,
            None
        );
        assert!(state.cancel_confirmation.is_none());
        assert!(
            state
                .feedback
                .as_deref()
                .is_some_and(|message| message.contains("select"))
        );
        Ok(())
    }

    #[test]
    fn administration_intent_preopens_only_its_explicit_picker() {
        let snapshot = DashboardSnapshot {
            task: TaskPanel {
                id: "task-b-exact".to_owned(),
                ..TaskPanel::default()
            },
            provider_controls: vec![ProviderControlOption {
                provider: "codex".to_owned(),
                enabled: true,
            }],
            ..DashboardSnapshot::default()
        };
        assert!(
            InteractionState::for_intent(AdministrationIntent::Dashboard, &snapshot)
                .picker
                .is_none()
        );
        assert_eq!(
            InteractionState::for_intent(AdministrationIntent::Handover, &snapshot)
                .picker
                .as_ref()
                .map(|picker| picker.purpose),
            Some(PickerPurpose::Handover)
        );
        assert_eq!(
            InteractionState::for_intent(AdministrationIntent::Provider, &snapshot)
                .picker
                .as_ref()
                .map(|picker| picker.purpose),
            Some(PickerPurpose::ManualProvider)
        );
    }

    #[test]
    fn legacy_cancel_confirmation_renders_the_exact_task_identity()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = DashboardSnapshot::default();
        let state = InteractionState {
            cancel_confirmation: Some("task-b-visible-exact".to_owned()),
            ..InteractionState::default()
        };
        let mut terminal = Terminal::new(TestBackend::new(120, 40))?;
        terminal.draw(|frame| render_interactive(frame, &snapshot, &state))?;
        let rendered = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect::<String>();
        assert!(rendered.contains("task-b-visible-exact"));
        Ok(())
    }

    #[test]
    fn clipped_legacy_cancel_renders_locked_resize_guidance()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = DashboardSnapshot::default();
        let state = InteractionState {
            cancel_confirmation: Some(
                "task-b-identity-that-does-not-fit-a-compact-terminal".to_owned(),
            ),
            ..InteractionState::default()
        };
        let mut terminal = Terminal::new(TestBackend::new(30, 6))?;
        terminal.draw(|frame| render_interactive(frame, &snapshot, &state))?;
        let rendered = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect::<String>();
        assert!(rendered.contains("LOCKED"));
        assert!(rendered.contains("resize"));
        assert!(!rendered.contains("y: cancel"));
        Ok(())
    }

    #[test]
    fn short_id_cancel_renderer_matches_wrapped_document_readiness()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = DashboardSnapshot::default();
        let state = InteractionState {
            cancel_confirmation: Some("x".to_owned()),
            ..InteractionState::default()
        };

        let mut compact = Terminal::new(TestBackend::new(12, 7))?;
        compact.draw(|frame| render_interactive(frame, &snapshot, &state))?;
        let compact_rendered = compact
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect::<String>();
        assert!(compact_rendered.contains("LOCKED"));
        assert!(!compact_rendered.contains("READY"));

        let mut fitting = Terminal::new(TestBackend::new(80, 24))?;
        fitting.draw(|frame| render_interactive(frame, &snapshot, &state))?;
        let fitting_rendered = fitting
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect::<String>();
        assert!(fitting_rendered.contains("READY"));
        assert!(fitting_rendered.contains("Task ID: x"));
        Ok(())
    }

    #[test]
    fn no_task_selection_hides_all_task_scoped_panel_content()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = DashboardSnapshot {
            routing: RoutingPanel {
                selected: "hidden-routing-marker".to_owned(),
                ..RoutingPanel::default()
            },
            handover: HandoverPanel {
                reason: "hidden-handover-marker".to_owned(),
                ..HandoverPanel::default()
            },
            verification: VerificationPanel {
                tests: vec!["hidden-verification-marker".to_owned()],
                ..VerificationPanel::default()
            },
            ..DashboardSnapshot::default()
        };
        let mut terminal = Terminal::new(TestBackend::new(120, 40))?;
        draw_once(&mut terminal, &snapshot)?;
        let rendered = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect::<String>();
        assert!(rendered.contains("No task selected"));
        for hidden in [
            "hidden-routing-marker",
            "hidden-handover-marker",
            "hidden-verification-marker",
        ] {
            assert!(!rendered.contains(hidden));
        }
        Ok(())
    }

    #[test]
    fn compatibility_wrapper_maps_navigation_exits_to_quit() {
        assert_eq!(
            compatibility_action(LegacyTuiExit::ReturnToWorkspace),
            ControlAction::Quit
        );
        assert_eq!(
            compatibility_action(LegacyTuiExit::ExitClient),
            ControlAction::Quit
        );
        assert_eq!(
            compatibility_action(LegacyTuiExit::Action(ControlAction::Pause {
                task_id: "task-b".to_owned(),
            })),
            ControlAction::Pause {
                task_id: "task-b".to_owned(),
            }
        );
    }

    #[test]
    fn renders_all_five_panels() -> Result<(), Box<dyn std::error::Error>> {
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend)?;
        let snapshot = DashboardSnapshot {
            task: TaskPanel {
                id: "task-1".into(),
                objective: "Implement safely".into(),
                state: "Running".into(),
                difficulty: "complex".into(),
                risks: vec!["security".into()],
                phase: "implementation".into(),
            },
            providers: vec![ProviderRow {
                provider: "codex".into(),
                usage: "42%".into(),
                reset: "tomorrow".into(),
                source: "official_protocol".into(),
                confidence: "confirmed".into(),
                health: "healthy".into(),
            }],
            ..DashboardSnapshot::default()
        };
        draw_once(&mut terminal, &snapshot)?;
        let rendered = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect::<String>();
        for title in ["Task", "Providers", "Routing", "Handover", "Verification"] {
            assert!(rendered.contains(title));
        }
        Ok(())
    }

    #[test]
    fn dashboard_sanitization_covers_display_fields_and_preserves_action_authorities()
    -> Result<(), io::Error> {
        let source = complete_dashboard(HOSTILE_DISPLAY);
        let source_before = source.clone();
        let mut presentation = source.clone();

        presentation.sanitize_terminal_text();

        assert_eq!(source, source_before);
        let task = &presentation.task;
        let provider = &presentation.providers[0];
        let routing = &presentation.routing;
        let handover = &presentation.handover;
        let verification = &presentation.verification;
        let controls_usage = required(
            presentation.controls.usage_override.as_ref(),
            "compatibility usage override",
        )?;
        for value in [
            task.objective.as_str(),
            task.state.as_str(),
            task.difficulty.as_str(),
            task.risks[0].as_str(),
            task.phase.as_str(),
            provider.provider.as_str(),
            provider.usage.as_str(),
            provider.reset.as_str(),
            provider.source.as_str(),
            provider.confidence.as_str(),
            provider.health.as_str(),
            routing.selected.as_str(),
            routing.profile.as_str(),
            routing.effort.as_str(),
            routing.rationale[0].as_str(),
            routing.alternatives[0].as_str(),
            handover.previous_provider.as_str(),
            handover.next_provider.as_str(),
            handover.reason.as_str(),
            handover.checkpoint.as_str(),
            verification.tests[0].as_str(),
            verification.failures[0].as_str(),
            required(
                presentation.controls.manual_provider.as_deref(),
                "manual provider",
            )?,
            required(
                presentation.controls.handover_target.as_deref(),
                "handover target",
            )?,
            controls_usage.provider.as_str(),
            controls_usage.entered_by.as_str(),
            presentation.model_profiles[0].description.as_str(),
        ] {
            assert_eq!(value, ESCAPED_DISPLAY);
        }
        assert_eq!(task.id, "task-safe");
        assert_eq!(presentation.provider_controls[0].provider, "provider-safe");
        assert_eq!(
            presentation.usage_override_drafts[0].provider,
            "provider-safe"
        );
        assert_eq!(
            presentation.usage_override_drafts[0].entered_by,
            "operator-safe"
        );
        let profile = &presentation.model_profiles[0];
        assert_eq!(profile.provider, "provider-safe");
        assert_eq!(profile.profile, "profile-safe");
        assert_eq!(profile.model, "model-safe");
        assert_eq!(profile.effort, "medium");
        Ok(())
    }

    #[test]
    fn dashboard_entry_rejects_unsafe_action_authorities_before_cloning() -> Result<(), io::Error> {
        fn assert_rejected(snapshot: &DashboardSnapshot, field: &str) -> Result<(), io::Error> {
            let Err(error) = presentation_dashboard_snapshot(snapshot) else {
                return Err(io::Error::other(format!("unsafe {field} was accepted")));
            };
            assert!(error.to_string().contains(field), "{error}");
            Ok(())
        }
        let unsafe_value = "exact\u{202e}\u{1b}]52;c;secret";

        let mut snapshot = complete_dashboard("safe");
        snapshot.task.id = unsafe_value.to_owned();
        assert_rejected(&snapshot, "task id")?;

        let mut snapshot = complete_dashboard("safe");
        snapshot.provider_controls[0].provider = unsafe_value.to_owned();
        assert_rejected(&snapshot, "provider control identity")?;

        let mut snapshot = complete_dashboard("safe");
        snapshot.usage_override_drafts[0].provider = unsafe_value.to_owned();
        assert_rejected(&snapshot, "usage provider identity")?;

        let mut snapshot = complete_dashboard("safe");
        snapshot.usage_override_drafts[0].entered_by = unsafe_value.to_owned();
        assert_rejected(&snapshot, "usage audit identity")?;

        for (field, mutate) in [
            ("model profile provider", 0_u8),
            ("model profile name", 1),
            ("model profile model", 2),
            ("model profile effort", 3),
        ] {
            let mut snapshot = complete_dashboard("safe");
            match mutate {
                0 => snapshot.model_profiles[0].provider = unsafe_value.to_owned(),
                1 => snapshot.model_profiles[0].profile = unsafe_value.to_owned(),
                2 => snapshot.model_profiles[0].model = unsafe_value.to_owned(),
                _ => snapshot.model_profiles[0].effort = unsafe_value.to_owned(),
            }
            assert_rejected(&snapshot, field)?;
        }
        for character in [
            '\u{206a}', '\u{206b}', '\u{206c}', '\u{206d}', '\u{206e}', '\u{206f}',
        ] {
            let mut snapshot = complete_dashboard("safe");
            snapshot.task.id = format!("task-{character}");
            assert_rejected(&snapshot, "task id")?;
        }
        Ok(())
    }

    #[test]
    fn dashboard_entry_rejects_blank_or_surrounding_whitespace_action_authorities()
    -> Result<(), io::Error> {
        fn assert_rejected(snapshot: &DashboardSnapshot, field: &str) -> Result<(), io::Error> {
            let Err(error) = presentation_dashboard_snapshot(snapshot) else {
                return Err(io::Error::other(format!("invalid {field} was accepted")));
            };
            assert!(error.to_string().contains(field), "{error}");
            Ok(())
        }

        let mut no_selection = complete_dashboard("safe");
        no_selection.task.id.clear();
        if let Err(error) = presentation_dashboard_snapshot(&no_selection) {
            return Err(io::Error::other(format!(
                "empty no-selection task id was rejected: {error}"
            )));
        }

        for invalid in [" padded ", "   "] {
            let mut snapshot = complete_dashboard("safe");
            snapshot.task.id = invalid.to_owned();
            assert_rejected(&snapshot, "task id")?;

            let mut snapshot = complete_dashboard("safe");
            snapshot.provider_controls[0].provider = invalid.to_owned();
            assert_rejected(&snapshot, "provider control identity")?;

            let mut snapshot = complete_dashboard("safe");
            snapshot.usage_override_drafts[0].provider = invalid.to_owned();
            assert_rejected(&snapshot, "usage provider identity")?;

            let mut snapshot = complete_dashboard("safe");
            snapshot.usage_override_drafts[0].entered_by = invalid.to_owned();
            assert_rejected(&snapshot, "usage audit identity")?;

            for (field, mutate) in [
                ("model profile provider", 0_u8),
                ("model profile name", 1),
                ("model profile model", 2),
                ("model profile effort", 3),
            ] {
                let mut snapshot = complete_dashboard("safe");
                match mutate {
                    0 => snapshot.model_profiles[0].provider = invalid.to_owned(),
                    1 => snapshot.model_profiles[0].profile = invalid.to_owned(),
                    2 => snapshot.model_profiles[0].model = invalid.to_owned(),
                    _ => snapshot.model_profiles[0].effort = invalid.to_owned(),
                }
                assert_rejected(&snapshot, field)?;
            }
        }
        Ok(())
    }

    #[test]
    fn legacy_actions_reject_surrounding_whitespace_instead_of_trimming_authority()
    -> Result<(), io::Error> {
        let mut snapshot = complete_dashboard("safe");
        snapshot.task.id = " task-safe ".to_owned();
        for code in [KeyCode::Char('p'), KeyCode::Char('c')] {
            let Err(error) = action_for_key(code, &snapshot, &mut InteractionState::default())
            else {
                return Err(io::Error::other(format!(
                    "{code:?} silently trimmed the task identity"
                )));
            };
            assert!(error.to_string().contains("task id"), "{error}");
        }
        let Err(error) = action_for_provider(&snapshot, PickerPurpose::Handover, "provider-safe")
        else {
            return Err(io::Error::other(
                "handover silently trimmed the task identity",
            ));
        };
        assert!(error.to_string().contains("task id"), "{error}");

        for draft in [
            UsageOverrideDraft {
                provider: " provider-safe ".to_owned(),
                used: Some(1.0),
                limit: Some(2.0),
                remaining: Some(1.0),
                entered_by: "operator-safe".to_owned(),
            },
            UsageOverrideDraft {
                provider: "provider-safe".to_owned(),
                used: Some(1.0),
                limit: Some(2.0),
                remaining: Some(1.0),
                entered_by: " operator-safe ".to_owned(),
            },
        ] {
            let Err(error) = usage_override_from_draft(&draft) else {
                return Err(io::Error::other(
                    "usage override silently trimmed an authority",
                ));
            };
            assert!(error.to_string().contains("usage"), "{error}");
        }
        Ok(())
    }

    #[test]
    fn safe_unicode_and_internal_spaces_round_trip_through_legacy_actions()
    -> Result<(), Box<dyn std::error::Error>> {
        let task_id = "\u{d300} A \u{1f469}\u{200d}\u{1f4bb}";
        let provider = "provider \u{d55c}\u{ae00}";
        let entered_by = "\u{c6b4}\u{c601}\u{c790} A";
        let mut source = complete_dashboard("safe");
        source.task.id = task_id.to_owned();
        source.provider_controls[0].provider = provider.to_owned();
        source.usage_override_drafts[0].provider = provider.to_owned();
        source.usage_override_drafts[0].entered_by = entered_by.to_owned();
        let snapshot = presentation_dashboard_snapshot(&source)?;

        assert_eq!(
            action_for_key(
                KeyCode::Char('p'),
                &snapshot,
                &mut InteractionState::default(),
            )?,
            Some(ControlAction::Pause {
                task_id: task_id.to_owned(),
            })
        );
        assert_eq!(
            action_for_key(
                KeyCode::Char('c'),
                &snapshot,
                &mut InteractionState::default(),
            )?,
            Some(ControlAction::Cancel {
                task_id: task_id.to_owned(),
            })
        );
        assert_eq!(
            action_for_provider(&snapshot, PickerPurpose::Handover, provider)?,
            ControlAction::Handover {
                task_id: task_id.to_owned(),
                to_provider: provider.to_owned(),
            }
        );
        assert_eq!(
            usage_override_from_draft(&snapshot.usage_override_drafts[0])?,
            ControlAction::UsageOverride {
                provider: provider.to_owned(),
                used: Some(1.0),
                limit: Some(2.0),
                remaining: Some(1.0),
                entered_by: entered_by.to_owned(),
            }
        );
        Ok(())
    }

    #[test]
    fn legacy_profile_unsafe_model_or_effort_renders_visibly_and_confirmation_fails_closed()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = complete_dashboard("safe");
        for (model, effort, visible, expected_feedback) in [
            (
                "model-safe\u{202e}\u{206a}\u{1b}]52;c;secret\u{7}",
                "medium",
                "model-safe[U+202E][U+206A][U+001B]]52;c;secret[U+0007]",
                "model contains unsafe terminal text",
            ),
            (
                "model-safe",
                "medium\u{202e}\u{206a}",
                "medium[U+202E][U+206A]",
                "effort contains unsafe terminal text",
            ),
        ] {
            let mut state = InteractionState {
                profile_list: Some(ProfileListState { selected: Some(0) }),
                ..InteractionState::default()
            };
            assert_eq!(
                profile_list_action(KeyCode::Enter, &snapshot, &mut state)?,
                None
            );
            let editor = required(state.profile_editor.as_mut(), "profile editor")?;
            editor.model = model.to_owned();
            editor.effort = effort.to_owned();

            let mut terminal = Terminal::new(TestBackend::new(160, 40))?;
            terminal.draw(|frame| render_interactive(frame, &snapshot, &state))?;
            let rendered = terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(ratatui::buffer::Cell::symbol)
                .collect::<String>();
            assert!(rendered.contains(visible), "{rendered}");
            assert!(!rendered.contains('\u{202e}'));
            assert!(!rendered.contains('\u{206a}'));

            assert_eq!(profile_editor_action(KeyCode::Down, &mut state), None);
            assert_eq!(profile_editor_action(KeyCode::Down, &mut state), None);
            assert_eq!(profile_editor_action(KeyCode::Enter, &mut state), None);
            assert_eq!(state.feedback.as_deref(), Some(expected_feedback));
            assert!(state.profile_editor.is_some());
        }
        Ok(())
    }

    #[test]
    fn legacy_profile_safe_unicode_authorities_remain_byte_identical_in_action()
    -> Result<(), Box<dyn std::error::Error>> {
        let provider = "provider \u{d55c}\u{ae00}";
        let profile = "profile \u{1f469}\u{200d}\u{1f4bb}";
        let model = "model \u{d55c}\u{ae00} \u{1f469}\u{200d}\u{1f4bb}";
        let mut source = complete_dashboard("safe");
        source.model_profiles[0].provider = provider.to_owned();
        source.model_profiles[0].profile = profile.to_owned();
        source.model_profiles[0].model = model.to_owned();
        let snapshot = presentation_dashboard_snapshot(&source)?;
        let mut state = InteractionState {
            profile_list: Some(ProfileListState { selected: Some(0) }),
            ..InteractionState::default()
        };

        assert_eq!(
            profile_list_action(KeyCode::Enter, &snapshot, &mut state)?,
            None
        );
        assert_eq!(profile_editor_action(KeyCode::Down, &mut state), None);
        assert_eq!(profile_editor_action(KeyCode::Down, &mut state), None);
        assert_eq!(
            profile_editor_action(KeyCode::Enter, &mut state),
            Some(ControlAction::SetModelProfile {
                provider: provider.to_owned(),
                profile: profile.to_owned(),
                model: model.to_owned(),
                effort: "medium".to_owned(),
            })
        );
        Ok(())
    }

    #[test]
    fn safe_unicode_usage_audit_identity_is_not_changed_before_action() -> Result<(), TuiError> {
        let exact = "\u{c6b4}\u{c601}\u{c790}-\u{1f469}\u{200d}\u{1f4bb}";
        let mut source = complete_dashboard("safe");
        source.usage_override_drafts[0].entered_by = exact.to_owned();
        let presentation = presentation_dashboard_snapshot(&source)?;
        let mut state = InteractionState::default();
        open_usage_editor(&presentation, &mut state, "provider-safe")?;
        assert_eq!(usage_editor_action(KeyCode::Down, &mut state), None);
        assert_eq!(usage_editor_action(KeyCode::Down, &mut state), None);
        assert_eq!(usage_editor_action(KeyCode::Down, &mut state), None);

        assert_eq!(
            usage_editor_action(KeyCode::Enter, &mut state),
            Some(ControlAction::UsageOverride {
                provider: "provider-safe".to_owned(),
                used: Some(1.0),
                limit: Some(2.0),
                remaining: Some(1.0),
                entered_by: exact.to_owned(),
            })
        );
        assert_eq!(source.usage_override_drafts[0].entered_by, exact);
        Ok(())
    }

    #[test]
    fn legacy_draw_boundary_sanitizes_test_and_crossterm_bytes_without_mutating_source()
    -> Result<(), Box<dyn std::error::Error>> {
        let source = complete_dashboard(HOSTILE_DISPLAY);
        let source_before = source.clone();
        let mut terminal = Terminal::new(TestBackend::new(200, 50))?;

        draw_once(&mut terminal, &source)?;

        let rendered = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect::<String>();
        assert!(
            rendered.contains("[U+001B]]52;c;secret[U+0007][U+009B]"),
            "{rendered}"
        );
        for visible in [
            "[U+202E]",
            "[U+202D]",
            "[U+2066]",
            "[U+2067]",
            "[U+2068]",
            "[U+2069]",
            "[U+206A]",
            "[U+206B]",
            "[U+206C]",
            "[U+206D]",
            "[U+206E]",
            "[U+206F]",
            "[U+2028]",
            "[U+2029]",
            "[U+200B]",
            "[U+2060]",
            "[U+FEFF]",
            "[U+E0001]",
        ] {
            assert!(rendered.contains(visible), "missing {visible}: {rendered}");
        }
        assert!(rendered.contains('\u{d55c}'));
        assert!(rendered.contains('\u{1f642}'));
        assert!(!rendered.contains('\u{202e}'));
        assert!(!rendered.contains('\u{7}'));
        assert_eq!(source, source_before);

        let mut backend_bytes = Vec::new();
        {
            let backend = CrosstermBackend::new(&mut backend_bytes);
            let mut terminal = Terminal::with_options(
                backend,
                TerminalOptions {
                    viewport: Viewport::Fixed(Rect::new(0, 0, 200, 50)),
                },
            )?;
            draw_once(&mut terminal, &source)?;
        }
        let backend_text = String::from_utf8_lossy(&backend_bytes);
        assert!(
            backend_text.contains("[U+001B]]52;c;secret[U+0007][U+009B]"),
            "{backend_text}"
        );
        for visible in [
            "[U+202E]",
            "[U+202D]",
            "[U+2066]",
            "[U+2067]",
            "[U+2068]",
            "[U+2069]",
            "[U+206A]",
            "[U+206B]",
            "[U+206C]",
            "[U+206D]",
            "[U+206E]",
            "[U+206F]",
            "[U+2028]",
            "[U+2029]",
            "[U+200B]",
            "[U+2060]",
            "[U+FEFF]",
            "[U+E0001]",
        ] {
            assert!(
                backend_text.contains(visible),
                "missing {visible}: {backend_text}"
            );
        }
        assert!(!backend_bytes.windows(5).any(|window| window == b"\x1b]52;"));
        assert!(!backend_bytes.contains(&b'\x07'));
        for forbidden in [
            '\u{9b}', '\u{202e}', '\u{202d}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
            '\u{206a}', '\u{206b}', '\u{206c}', '\u{206d}', '\u{206e}', '\u{206f}',
        ] {
            let mut encoded = [0; 4];
            let bytes = forbidden.encode_utf8(&mut encoded).as_bytes();
            assert!(
                !backend_bytes
                    .windows(bytes.len())
                    .any(|window| window == bytes)
            );
        }
        Ok(())
    }
}
