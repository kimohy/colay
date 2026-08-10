use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Rect;

use super::input::{PaletteCommand, parse_palette_command, parse_submission};
use crate::chat::{
    ActionFeedback, AdministrationIntent, ComposerBuffer, ComposerTarget, ComposerViewport,
    FeedbackLevel, InsertOutcome, LayoutMode, MAX_COMPOSER_BYTES, OverlayDocument, PrimaryView,
    ReviewFingerprints, ReviewLayoutKey, ReviewMetrics, TaskControlIntent, WorkspaceAction,
    WorkspaceSnapshot, cancel_document, cancel_metrics, compute_layout, integration_authority,
    integration_document, layout_key, modal_geometry, plan_authority, plan_document,
    raw_review_fingerprint, review_fingerprints, review_metrics,
};
use crate::terminal_text::escape_terminal_text;

const DIRTY_DRAFT_QUIT_WARNING: &str =
    "draft is not empty; press Ctrl+C again to quit without sending";
pub(crate) const DIRTY_DRAFT_QUIT_SHORT_WARNING: &str = "[WARN] Ctrl+C again: discard draft";
const DIRTY_DRAFT_QUIT_COMPACT_MIN_WIDTH: u16 = 38;
const DIRTY_DRAFT_QUIT_COMPACT_MIN_HEIGHT: u16 = 3;

impl FeedbackLevel {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Info => "[INFO]",
            Self::Warning => "[WARN]",
            Self::Error => "[ERROR]",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FocusPane {
    Tasks,
    #[default]
    Conversation,
    Inspector,
    Composer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Overlay {
    TaskSwitcher {
        selected_index: Option<usize>,
        selected_task_id: Option<String>,
    },
    Overview,
    FullLog,
    TargetPicker {
        selected_index: usize,
        selected_target: ComposerTarget,
    },
    CommandPalette,
    Help,
    Inspector {
        task_id: String,
    },
    ApprovalConfirmation {
        revision_id: String,
        proposal_hash: String,
        scroll: usize,
        layout_key: ReviewLayoutKey,
        reviewed_key: Option<ReviewLayoutKey>,
        observed_area: Rect,
    },
    IntegrationApprovalConfirmation {
        batch_id: String,
        preview_hash: String,
        scroll: usize,
        layout_key: ReviewLayoutKey,
        reviewed_key: Option<ReviewLayoutKey>,
        observed_area: Rect,
    },
    CancelConfirmation {
        task_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiEffect {
    None,
    Dispatch(PreparedAction),
    PersistSelection(PreparedSelection),
    Feedback(ActionFeedback),
    Redraw,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedAction {
    pub action: WorkspaceAction,
    pub clear_composer_on_success: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedSelection {
    pub task_id: Option<String>,
    pub clear_composer_on_success: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceState {
    focus: FocusPane,
    primary_view: PrimaryView,
    selected_task: Option<String>,
    selected_task_index: Option<usize>,
    composer_target: ComposerTarget,
    composer: ComposerBuffer,
    overlay: Option<Overlay>,
    conversation_scroll: usize,
    feedback: Option<ActionFeedback>,
    quit_armed: bool,
    task_switcher_clear_composer_on_commit: bool,
    review_fingerprints: ReviewFingerprints,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SelectionCheckpoint {
    task_id: Option<String>,
    task_index: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ComposerCheckpoint {
    composer_target: ComposerTarget,
    composer: ComposerBuffer,
}

enum SelectionChange {
    Unchanged,
    Changed(Option<String>),
}

impl Default for WorkspaceState {
    fn default() -> Self {
        Self {
            focus: FocusPane::Composer,
            primary_view: PrimaryView::Conversation,
            selected_task: None,
            selected_task_index: None,
            composer_target: ComposerTarget::Orchestrator,
            composer: ComposerBuffer::default(),
            overlay: None,
            conversation_scroll: 0,
            feedback: None,
            quit_armed: false,
            task_switcher_clear_composer_on_commit: false,
            review_fingerprints: ReviewFingerprints::default(),
        }
    }
}

impl WorkspaceState {
    #[must_use]
    pub const fn focus(&self) -> FocusPane {
        self.focus
    }

    pub const fn set_focus(&mut self, focus: FocusPane) {
        self.focus = focus;
        self.primary_view = match focus {
            FocusPane::Tasks => PrimaryView::Tasks,
            FocusPane::Inspector => PrimaryView::Inspector,
            FocusPane::Conversation | FocusPane::Composer => PrimaryView::Conversation,
        };
    }

    #[must_use]
    pub const fn primary_view(&self) -> PrimaryView {
        self.primary_view
    }

    #[must_use]
    pub fn selected_task(&self) -> Option<&str> {
        self.selected_task.as_deref()
    }

    pub fn select_task(&mut self, task_id: Option<String>) {
        self.selected_task = task_id;
    }

    #[must_use]
    pub(crate) fn selection_checkpoint(&self) -> SelectionCheckpoint {
        SelectionCheckpoint {
            task_id: self.selected_task.clone(),
            task_index: self.selected_task_index,
        }
    }

    pub(crate) fn restore_selection(&mut self, checkpoint: SelectionCheckpoint) {
        self.selected_task = checkpoint.task_id;
        self.selected_task_index = checkpoint.task_index;
    }

    #[must_use]
    pub(crate) fn composer_checkpoint(&self) -> ComposerCheckpoint {
        ComposerCheckpoint {
            composer_target: self.composer_target.clone(),
            composer: self.composer.clone(),
        }
    }

    pub(crate) fn clear_composer_if_matches(&mut self, checkpoint: &ComposerCheckpoint) -> bool {
        if self.composer_target != checkpoint.composer_target
            || self.composer != checkpoint.composer
        {
            return false;
        }
        self.composer.clear();
        true
    }

    #[must_use]
    pub const fn composer_target(&self) -> &ComposerTarget {
        &self.composer_target
    }

    #[must_use]
    pub fn composer(&self) -> &str {
        self.composer.as_str()
    }

    #[must_use]
    pub fn composer_viewport(&self, width: u16) -> ComposerViewport {
        self.composer.display_window(width)
    }

    pub fn set_composer(&mut self, value: impl Into<String>) {
        let value = value.into();
        let _ = self.composer.set(&value);
    }

    pub fn clear_composer(&mut self) {
        self.composer.clear();
    }

    #[must_use]
    pub fn overlay(&self) -> Option<&Overlay> {
        self.overlay.as_ref()
    }

    #[must_use]
    pub const fn conversation_scroll(&self) -> usize {
        self.conversation_scroll
    }

    #[must_use]
    pub const fn feedback(&self) -> Option<&ActionFeedback> {
        self.feedback.as_ref()
    }

    #[must_use]
    pub(crate) fn dirty_draft_quit_confirmation_armed(&self) -> bool {
        self.quit_armed
            && self
                .feedback
                .as_ref()
                .is_some_and(is_dirty_draft_quit_warning)
    }

    pub(crate) fn restore_dirty_draft_quit_warning(&mut self, feedback: ActionFeedback) -> bool {
        if !is_dirty_draft_quit_warning(&feedback) {
            return false;
        }
        let changed = !self.quit_armed || self.feedback.as_ref() != Some(&feedback);
        self.quit_armed = true;
        self.feedback = Some(feedback);
        changed
    }

    #[must_use]
    pub(crate) fn dirty_draft_quit_confirmation_available(&self, area: Rect) -> bool {
        compute_layout(area, self.primary_view()).mode != LayoutMode::TooSmall
            || (area.width >= DIRTY_DRAFT_QUIT_COMPACT_MIN_WIDTH
                && area.height >= DIRTY_DRAFT_QUIT_COMPACT_MIN_HEIGHT)
    }

    pub fn set_feedback(&mut self, feedback: ActionFeedback) {
        self.set_feedback_changed(feedback);
    }

    pub(crate) fn set_feedback_changed(&mut self, mut feedback: ActionFeedback) -> bool {
        if let std::borrow::Cow::Owned(message) = escape_terminal_text(&feedback.message) {
            feedback.message = message;
        }
        if !is_dirty_draft_quit_warning(&feedback) {
            self.quit_armed = false;
        }
        let changed = self.feedback.as_ref() != Some(&feedback);
        self.feedback = Some(feedback);
        changed
    }

    pub(crate) fn clear_feedback_if(&mut self, feedback: &ActionFeedback) -> bool {
        if self.feedback.as_ref() == Some(feedback) {
            self.quit_armed = false;
            self.feedback = None;
            true
        } else {
            false
        }
    }

    #[must_use]
    pub(crate) fn confirmation_ready(&self, snapshot: &WorkspaceSnapshot, area: Rect) -> bool {
        if snapshot.read_only_reason.is_some() {
            return false;
        }
        let Some(overlay) = self.overlay.as_ref() else {
            return false;
        };
        let Some(current) = current_review(overlay, snapshot, area, &self.review_fingerprints)
        else {
            return false;
        };
        if !current.document.approvable || !current.metrics.safe_scroll {
            return false;
        }
        match overlay {
            Overlay::ApprovalConfirmation {
                layout_key,
                reviewed_key,
                observed_area,
                ..
            }
            | Overlay::IntegrationApprovalConfirmation {
                layout_key,
                reviewed_key,
                observed_area,
                ..
            } => {
                observed_area == &area
                    && layout_key == &current.key
                    && reviewed_key
                        .as_ref()
                        .is_some_and(|reviewed| reviewed == &current.key)
            }
            _ => false,
        }
    }

    #[must_use]
    pub(crate) fn cancel_confirmation_layout_ready(&self, area: Rect) -> bool {
        compute_layout(area, self.primary_view()).mode != LayoutMode::TooSmall
    }

    #[must_use]
    pub(crate) fn cancel_confirmation_ready(
        &self,
        snapshot: &WorkspaceSnapshot,
        area: Rect,
    ) -> bool {
        let Some(Overlay::CancelConfirmation { task_id }) = self.overlay.as_ref() else {
            return false;
        };
        if !self.cancel_confirmation_layout_ready(area)
            || snapshot.read_only_reason.is_some()
            || !snapshot.tasks.iter().any(|task| task.task_id == *task_id)
        {
            return false;
        }
        let document = cancel_document(task_id);
        let geometry = modal_geometry(area, &document);
        cancel_metrics(&document, geometry).fully_visible
    }

    pub fn reconcile_snapshot(&mut self, snapshot: &WorkspaceSnapshot) {
        self.reconcile_presented_snapshot(snapshot, review_fingerprints(snapshot));
    }

    pub(crate) fn reconcile_presented_snapshot(
        &mut self,
        snapshot: &WorkspaceSnapshot,
        review_fingerprints: ReviewFingerprints,
    ) {
        self.review_fingerprints = review_fingerprints;
        self.close_confirmation_for_read_only(snapshot);
        if let Some(Overlay::ApprovalConfirmation {
            revision_id,
            proposal_hash,
            ..
        }) = self.overlay.as_ref()
            && !snapshot.plan_approval.as_ref().is_some_and(|plan| {
                plan.revision_id == *revision_id && plan.proposal_hash == *proposal_hash
            })
        {
            self.overlay = None;
            self.set_feedback(ActionFeedback::warning(
                "plan changed; reopen /approve to review the current revision",
            ));
        }
        if let Some(Overlay::IntegrationApprovalConfirmation {
            batch_id,
            preview_hash,
            ..
        }) = self.overlay.as_ref()
            && !snapshot.integration_approval.as_ref().is_some_and(|card| {
                card.batch_id == *batch_id && card.preview_hash == *preview_hash
            })
        {
            self.overlay = None;
            self.set_feedback(ActionFeedback::warning(
                "integration preview changed; reopen /approve to review the current preview",
            ));
        }
        if self.selected_task.is_none()
            && let Some(inspector) = snapshot.inspector.as_ref()
        {
            self.selected_task = Some(inspector.task_id.clone());
        }
        if let Some(selected) = self.selected_task.as_deref() {
            self.selected_task_index = snapshot
                .tasks
                .iter()
                .position(|task| task.task_id == selected);
            if self.selected_task_index.is_none() {
                self.selected_task = None;
            }
        }
        self.conversation_scroll = self
            .conversation_scroll
            .min(snapshot.messages.len().saturating_sub(1));
        let mut missing_preview = None;
        match self.overlay.as_mut() {
            Some(Overlay::TaskSwitcher {
                selected_index,
                selected_task_id,
            }) => {
                if let Some(task_id) = selected_task_id.as_deref() {
                    if let Some(index) = snapshot
                        .tasks
                        .iter()
                        .position(|task| task.task_id == task_id)
                    {
                        *selected_index = Some(index);
                    } else {
                        missing_preview = Some(task_id.to_owned());
                        *selected_index = None;
                        *selected_task_id = None;
                    }
                } else {
                    *selected_index = None;
                }
            }
            Some(Overlay::TargetPicker {
                selected_index,
                selected_target,
            }) => {
                if let Some(index) = target_index(snapshot, selected_target) {
                    *selected_index = index;
                } else {
                    let ComposerTarget::Task(task_id) = selected_target else {
                        unreachable!("sentinel targets always have a picker index");
                    };
                    missing_preview = Some(task_id.clone());
                    *selected_index = 0;
                    *selected_target = ComposerTarget::Orchestrator;
                }
            }
            _ => {}
        }
        if let Some(task_id) = missing_preview {
            self.set_feedback(ActionFeedback::warning(format!(
                "previewed task {task_id} is no longer available; selection was reset"
            )));
        }
    }

    pub(crate) fn reconcile_presented_writable_recovery(
        &mut self,
        snapshot: &WorkspaceSnapshot,
        review_fingerprints: ReviewFingerprints,
    ) {
        self.selected_task = snapshot
            .inspector
            .as_ref()
            .map(|inspector| inspector.task_id.clone());
        self.selected_task_index = None;
        self.reconcile_presented_snapshot(snapshot, review_fingerprints);
    }

    pub fn reconcile_layout(&mut self, area: Rect) {
        self.disarm_quit_confirmation();
        if let Some((scroll, _, reviewed_key, observed_area)) = review_state_mut(&mut self.overlay)
            && *observed_area != area
        {
            *scroll = 0;
            *reviewed_key = None;
            *observed_area = area;
        }
        let mode = compute_layout(area, self.primary_view).mode;
        if mode == LayoutMode::Medium && self.focus == FocusPane::Inspector {
            self.set_focus(FocusPane::Tasks);
            if let Some(task_id) = self.selected_task.clone() {
                self.task_switcher_clear_composer_on_commit = false;
                self.overlay = Some(Overlay::Inspector { task_id });
            } else {
                self.set_feedback(ActionFeedback::info("select a task first"));
            }
        } else if mode == LayoutMode::Narrow {
            self.primary_view = primary_view_for_focus(self.focus);
        }
    }

    pub fn handle_key(
        &mut self,
        key: KeyEvent,
        snapshot: &WorkspaceSnapshot,
        area: Rect,
    ) -> UiEffect {
        if !self.accepts_key_event(key) {
            return UiEffect::None;
        }
        if let Some(effect) = self.handle_quit_key(key, area) {
            return effect;
        }
        self.disarm_quit_confirmation();

        let layout_mode = compute_layout(area, self.primary_view()).mode;
        if let Some(effect) = self.handle_too_small_cancel_close(key, layout_mode) {
            return effect;
        }
        if layout_mode == LayoutMode::TooSmall {
            return Self::handle_too_small_key(key, area);
        }
        if key.code == KeyCode::F(1) && key.modifiers.is_empty() {
            self.task_switcher_clear_composer_on_commit = false;
            self.overlay = Some(Overlay::Help);
            return UiEffect::Redraw;
        }
        if self.overlay.is_some() {
            return self.handle_overlay_key(key, snapshot, area);
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT)
        {
            return self.handle_control_key(key.code, snapshot);
        }

        match key.code {
            KeyCode::Tab => {
                self.set_focus(next_focus(self.focus, true, layout_mode));
                return UiEffect::Redraw;
            }
            KeyCode::BackTab => {
                self.set_focus(next_focus(self.focus, false, layout_mode));
                return UiEffect::Redraw;
            }
            KeyCode::Esc => {
                self.overlay = None;
                return UiEffect::Redraw;
            }
            _ => {}
        }

        if self.focus == FocusPane::Composer {
            return self.handle_composer_key(key, snapshot, area);
        }

        match key.code {
            KeyCode::Char('?') if key.modifiers.is_empty() => {
                self.overlay = Some(Overlay::Help);
                UiEffect::Redraw
            }
            KeyCode::Char('/') if key.modifiers.is_empty() => {
                self.overlay = Some(Overlay::CommandPalette);
                self.set_focus(FocusPane::Composer);
                let _ = self.composer.set("/");
                UiEffect::Redraw
            }
            KeyCode::Char('q') if key.modifiers.is_empty() => {
                dispatch(WorkspaceAction::Quit, false)
            }
            KeyCode::Down | KeyCode::Char('j') if self.focus == FocusPane::Tasks => {
                selection_change_effect(self.move_task_selection(snapshot, true))
            }
            KeyCode::Up | KeyCode::Char('k') if self.focus == FocusPane::Tasks => {
                selection_change_effect(self.move_task_selection(snapshot, false))
            }
            KeyCode::Down | KeyCode::Char('j') if self.focus == FocusPane::Conversation => {
                self.conversation_scroll = self.conversation_scroll.saturating_sub(1);
                UiEffect::Redraw
            }
            KeyCode::Up | KeyCode::Char('k') if self.focus == FocusPane::Conversation => {
                self.conversation_scroll = self
                    .conversation_scroll
                    .saturating_add(1)
                    .min(snapshot.messages.len().saturating_sub(1));
                UiEffect::Redraw
            }
            KeyCode::Enter if self.focus == FocusPane::Tasks => {
                self.open_selected_inspector(layout_mode)
            }
            _ => UiEffect::None,
        }
    }

    fn handle_quit_key(&mut self, key: KeyEvent, area: Rect) -> Option<UiEffect> {
        let is_ctrl_c = key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT)
            && matches!(key.code, KeyCode::Char('c' | 'C'));
        if !is_ctrl_c {
            return None;
        }
        if key.kind != KeyEventKind::Press {
            return Some(UiEffect::None);
        }
        if self.composer.is_empty() {
            return Some(dispatch(WorkspaceAction::Quit, false));
        }
        if !self.dirty_draft_quit_confirmation_available(area) {
            self.disarm_quit_confirmation();
            return Some(compact_dimension_feedback(area));
        }
        if self.quit_armed {
            return Some(dispatch(WorkspaceAction::Quit, false));
        }
        self.quit_armed = true;
        Some(UiEffect::Feedback(ActionFeedback::warning(
            DIRTY_DRAFT_QUIT_WARNING,
        )))
    }

    fn close_confirmation_for_read_only(&mut self, snapshot: &WorkspaceSnapshot) {
        if snapshot.read_only_reason.is_some()
            && matches!(
                self.overlay.as_ref(),
                Some(
                    Overlay::ApprovalConfirmation { .. }
                        | Overlay::IntegrationApprovalConfirmation { .. }
                        | Overlay::CancelConfirmation { .. }
                )
            )
        {
            self.overlay = None;
        }
    }

    fn accepts_key_event(&self, key: KeyEvent) -> bool {
        match key.kind {
            KeyEventKind::Press => true,
            KeyEventKind::Repeat => self.repeat_allowed(key),
            KeyEventKind::Release => false,
        }
    }

    fn handle_too_small_cancel_close(
        &mut self,
        key: KeyEvent,
        layout_mode: LayoutMode,
    ) -> Option<UiEffect> {
        if layout_mode != LayoutMode::TooSmall
            || !matches!(self.overlay, Some(Overlay::CancelConfirmation { .. }))
            || !matches!(key.code, KeyCode::Char('n' | 'N') | KeyCode::Esc)
        {
            return None;
        }
        if key.kind == KeyEventKind::Press && key.modifiers.is_empty() {
            self.overlay = None;
            return Some(UiEffect::Redraw);
        }
        Some(UiEffect::None)
    }

    fn handle_too_small_key(key: KeyEvent, area: Rect) -> UiEffect {
        if !matches!(key.code, KeyCode::Char('q') | KeyCode::Esc) {
            return compact_dimension_feedback(area);
        }
        if key.kind == KeyEventKind::Press && key.modifiers.is_empty() {
            dispatch(WorkspaceAction::Quit, false)
        } else {
            UiEffect::None
        }
    }

    pub fn handle_paste(&mut self, value: &str, area: Rect) -> UiEffect {
        self.disarm_quit_confirmation();
        if compute_layout(area, self.primary_view()).mode == LayoutMode::TooSmall {
            return compact_dimension_feedback(area);
        }
        if self.focus != FocusPane::Composer
            || self
                .overlay
                .as_ref()
                .is_some_and(|overlay| *overlay != Overlay::CommandPalette)
        {
            return UiEffect::None;
        }
        let outcome = self.composer.insert_paste(value);
        match outcome {
            InsertOutcome::Changed => UiEffect::Redraw,
            InsertOutcome::Unchanged => UiEffect::None,
            InsertOutcome::Truncated => UiEffect::Feedback(ActionFeedback::warning(format!(
                "composer input was truncated at the {MAX_COMPOSER_BYTES}-byte limit"
            ))),
        }
    }

    fn disarm_quit_confirmation(&mut self) {
        self.quit_armed = false;
        if self
            .feedback
            .as_ref()
            .is_some_and(is_dirty_draft_quit_warning)
        {
            self.feedback = None;
        }
    }

    fn repeat_allowed(&self, key: KeyEvent) -> bool {
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT)
        {
            return false;
        }
        let editor_is_active = self.focus == FocusPane::Composer
            && self
                .overlay
                .as_ref()
                .is_none_or(|overlay| *overlay == Overlay::CommandPalette);
        if editor_is_active
            && matches!(
                key.code,
                KeyCode::Backspace
                    | KeyCode::Delete
                    | KeyCode::Left
                    | KeyCode::Right
                    | KeyCode::Home
                    | KeyCode::End
                    | KeyCode::Char(_)
            )
        {
            return true;
        }
        if !key.modifiers.is_empty() {
            return false;
        }
        let list_or_scroll_navigation = matches!(
            key.code,
            KeyCode::Down
                | KeyCode::Up
                | KeyCode::PageDown
                | KeyCode::PageUp
                | KeyCode::Home
                | KeyCode::End
                | KeyCode::Char('j' | 'k')
        );
        if !list_or_scroll_navigation {
            return false;
        }
        matches!(
            self.overlay.as_ref(),
            Some(
                Overlay::TaskSwitcher { .. }
                    | Overlay::TargetPicker { .. }
                    | Overlay::ApprovalConfirmation { .. }
                    | Overlay::IntegrationApprovalConfirmation { .. }
            )
        ) || (self.overlay.is_none()
            && matches!(self.focus, FocusPane::Tasks | FocusPane::Conversation))
    }

    fn handle_composer_key(
        &mut self,
        key: KeyEvent,
        snapshot: &WorkspaceSnapshot,
        area: Rect,
    ) -> UiEffect {
        if key.code == KeyCode::Enter
            && (key.kind != KeyEventKind::Press || key.modifiers != KeyModifiers::NONE)
        {
            return UiEffect::None;
        }
        match key.code {
            KeyCode::Enter => self.submit_composer(snapshot, area),
            KeyCode::Backspace => {
                self.composer.backspace();
                UiEffect::Redraw
            }
            KeyCode::Delete => {
                self.composer.delete();
                UiEffect::Redraw
            }
            KeyCode::Left => {
                self.composer.move_left();
                UiEffect::Redraw
            }
            KeyCode::Right => {
                self.composer.move_right();
                UiEffect::Redraw
            }
            KeyCode::Home => {
                self.composer.move_home();
                UiEffect::Redraw
            }
            KeyCode::End => {
                self.composer.move_end();
                UiEffect::Redraw
            }
            KeyCode::Char(character) if !character.is_control() => {
                match self.composer.insert_char(character) {
                    InsertOutcome::Changed => UiEffect::Redraw,
                    InsertOutcome::Unchanged => UiEffect::None,
                    InsertOutcome::Truncated => UiEffect::Feedback(ActionFeedback::warning(
                        format!("composer input is limited to {MAX_COMPOSER_BYTES} UTF-8 bytes"),
                    )),
                }
            }
            _ => UiEffect::None,
        }
    }

    fn handle_control_key(&mut self, code: KeyCode, snapshot: &WorkspaceSnapshot) -> UiEffect {
        match code {
            KeyCode::Char('p' | 'P') => {
                self.open_task_switcher(snapshot, false);
                UiEffect::Redraw
            }
            KeyCode::Char('o' | 'O') => {
                self.overlay = Some(Overlay::Overview);
                UiEffect::Redraw
            }
            KeyCode::Char('l' | 'L') => {
                self.overlay = Some(Overlay::FullLog);
                UiEffect::Redraw
            }
            KeyCode::Char('t' | 'T') => {
                self.open_target_picker(snapshot);
                UiEffect::Redraw
            }
            KeyCode::Char(' ') => self.primary_task_control(snapshot),
            _ => UiEffect::None,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn handle_overlay_key(
        &mut self,
        key: KeyEvent,
        snapshot: &WorkspaceSnapshot,
        area: Rect,
    ) -> UiEffect {
        if key.code == KeyCode::Esc {
            self.task_switcher_clear_composer_on_commit = false;
            self.overlay = None;
            return UiEffect::Redraw;
        }
        match self.overlay {
            Some(Overlay::TargetPicker { .. }) => match key.code {
                KeyCode::Char('o' | 'O') if is_unmodified_press(key) => {
                    self.composer_target = ComposerTarget::Orchestrator;
                    self.overlay = None;
                    UiEffect::Redraw
                }
                KeyCode::Char('a' | 'A') if is_unmodified_press(key) => {
                    self.composer_target = ComposerTarget::AllRunning;
                    self.overlay = None;
                    UiEffect::Redraw
                }
                KeyCode::Char(digit)
                    if is_unmodified_press(key) && digit.is_ascii_digit() && digit != '0' =>
                {
                    let index = digit
                        .to_digit(10)
                        .and_then(|value| usize::try_from(value).ok())
                        .unwrap_or_default()
                        .saturating_sub(1);
                    if let Some(task) = snapshot.tasks.get(index) {
                        self.composer_target = ComposerTarget::Task(task.task_id.clone());
                        self.overlay = None;
                    }
                    UiEffect::Redraw
                }
                KeyCode::Down
                | KeyCode::Char('j' | 'k')
                | KeyCode::Up
                | KeyCode::PageDown
                | KeyCode::PageUp
                | KeyCode::Home
                | KeyCode::End => {
                    let item_count = snapshot.tasks.len().saturating_add(2);
                    if let Some(Overlay::TargetPicker {
                        selected_index,
                        selected_target,
                    }) = self.overlay.as_mut()
                    {
                        move_overlay_selection(selected_index, item_count, key.code);
                        if let Some(target) = target_for_index(snapshot, *selected_index) {
                            *selected_target = target;
                        }
                    }
                    UiEffect::Redraw
                }
                KeyCode::Enter if is_unmodified_press(key) => {
                    let selected_target = match self.overlay.as_ref() {
                        Some(Overlay::TargetPicker {
                            selected_target, ..
                        }) => selected_target.clone(),
                        _ => return UiEffect::None,
                    };
                    self.composer_target = selected_target;
                    self.overlay = None;
                    UiEffect::Redraw
                }
                _ => UiEffect::None,
            },
            Some(Overlay::TaskSwitcher { .. }) => match key.code {
                KeyCode::Down
                | KeyCode::Char('j' | 'k')
                | KeyCode::Up
                | KeyCode::PageDown
                | KeyCode::PageUp
                | KeyCode::Home
                | KeyCode::End => {
                    if let Some(Overlay::TaskSwitcher {
                        selected_index,
                        selected_task_id,
                    }) = self.overlay.as_mut()
                        && let Some(index) = selected_index.as_mut()
                    {
                        move_overlay_selection(index, snapshot.tasks.len(), key.code);
                        *selected_task_id =
                            snapshot.tasks.get(*index).map(|task| task.task_id.clone());
                    }
                    UiEffect::Redraw
                }
                KeyCode::Enter if is_unmodified_press(key) => {
                    let selected_task_id = match self.overlay.as_ref() {
                        Some(Overlay::TaskSwitcher {
                            selected_task_id, ..
                        }) => selected_task_id.clone(),
                        _ => return UiEffect::None,
                    };
                    let Some(task_id) = selected_task_id else {
                        return UiEffect::Feedback(ActionFeedback::info(
                            "no task is selected; close and reopen the task switcher after the task list refreshes",
                        ));
                    };
                    let Some(index) = snapshot
                        .tasks
                        .iter()
                        .position(|task| task.task_id == task_id)
                    else {
                        return UiEffect::Feedback(ActionFeedback::warning(format!(
                            "previewed task {task_id} is no longer available"
                        )));
                    };
                    self.selected_task_index = Some(index);
                    self.selected_task = Some(task_id);
                    let clear_composer_on_success = self.task_switcher_clear_composer_on_commit;
                    self.task_switcher_clear_composer_on_commit = false;
                    self.overlay = None;
                    persist_selection(self.selected_task.clone(), clear_composer_on_success)
                }
                _ => UiEffect::None,
            },
            Some(Overlay::CommandPalette) => match key.code {
                KeyCode::Enter
                    if key.kind == KeyEventKind::Press && key.modifiers == KeyModifiers::NONE =>
                {
                    self.overlay = None;
                    self.submit_composer(snapshot, area)
                }
                KeyCode::Enter => UiEffect::None,
                _ => self.handle_composer_key(key, snapshot, area),
            },
            Some(
                Overlay::ApprovalConfirmation { .. }
                | Overlay::IntegrationApprovalConfirmation { .. },
            ) => self.handle_review_key(key, snapshot, area),
            Some(Overlay::CancelConfirmation { ref task_id }) => {
                if matches!(key.code, KeyCode::Char('n' | 'N')) {
                    self.overlay = None;
                    return UiEffect::Redraw;
                }
                if !is_unmodified_press_y(key) {
                    return UiEffect::None;
                }
                if let Some(reason) = snapshot.read_only_reason.as_deref() {
                    return UiEffect::Feedback(ActionFeedback::warning(reason));
                }
                if !snapshot.tasks.iter().any(|task| task.task_id == *task_id) {
                    return UiEffect::Feedback(ActionFeedback::warning(format!(
                        "task {task_id} is no longer available; cancel was not sent"
                    )));
                }
                if !self.cancel_confirmation_ready(snapshot, area) {
                    return UiEffect::Feedback(ActionFeedback::warning(
                        "cancel confirmation is locked; resize to review the full task identity and action",
                    ));
                }
                let action = WorkspaceAction::RequestTaskControl {
                    task_id: task_id.clone(),
                    intent: TaskControlIntent::Cancel,
                };
                self.overlay = None;
                dispatch(action, true)
            }
            Some(
                Overlay::Overview | Overlay::FullLog | Overlay::Help | Overlay::Inspector { .. },
            )
            | None => UiEffect::None,
        }
    }

    fn handle_review_key(
        &mut self,
        key: KeyEvent,
        snapshot: &WorkspaceSnapshot,
        area: Rect,
    ) -> UiEffect {
        let Some(current) = self
            .overlay
            .as_ref()
            .and_then(|overlay| current_review(overlay, snapshot, area, &self.review_fingerprints))
        else {
            self.overlay = None;
            return UiEffect::Feedback(ActionFeedback::warning(
                "approval card changed or disappeared; reopen /approve",
            ));
        };

        let mut layout_changed = false;
        if let Some((scroll, stored_layout, reviewed_key, observed_area)) =
            review_state_mut(&mut self.overlay)
            && stored_layout != &current.key
        {
            *stored_layout = current.key.clone();
            *reviewed_key = None;
            *scroll = 0;
            *observed_area = area;
            layout_changed = true;
        }

        if is_unmodified_press_y(key) {
            if layout_changed {
                return UiEffect::Feedback(ActionFeedback::warning(
                    "review content or layout changed; review to the end again",
                ));
            }
            if let Some(reason) = snapshot.read_only_reason.as_deref() {
                return UiEffect::Feedback(ActionFeedback::warning(reason));
            }
            if !current.document.approvable {
                return UiEffect::Feedback(ActionFeedback::warning(
                    "integration preview is blocked and cannot be approved",
                ));
            }
            if !self.confirmation_ready(snapshot, area) {
                return UiEffect::Feedback(ActionFeedback::warning(
                    "review the exact document to the visible end before approval",
                ));
            }
            let action = match self.overlay.as_ref() {
                Some(Overlay::ApprovalConfirmation {
                    revision_id,
                    proposal_hash,
                    ..
                }) => WorkspaceAction::ApproveGraph {
                    revision_id: revision_id.clone(),
                    proposal_hash: proposal_hash.clone(),
                    approved_by: "local-tui".to_owned(),
                },
                Some(Overlay::IntegrationApprovalConfirmation {
                    batch_id,
                    preview_hash,
                    ..
                }) => WorkspaceAction::ApproveIntegration {
                    batch_id: batch_id.clone(),
                    preview_hash: preview_hash.clone(),
                    approved_by: "local-tui".to_owned(),
                },
                _ => return UiEffect::None,
            };
            self.overlay = None;
            return dispatch(action, true);
        }

        if matches!(key.code, KeyCode::Char('n' | 'N')) {
            self.overlay = None;
            return UiEffect::Redraw;
        }
        if !is_review_navigation(key) {
            return UiEffect::None;
        }
        if layout_changed {
            return UiEffect::Redraw;
        }
        let Some((scroll, _, reviewed_key, _)) = review_state_mut(&mut self.overlay) else {
            return UiEffect::None;
        };
        if !current.metrics.safe_scroll {
            *scroll = 0;
            *reviewed_key = None;
            return UiEffect::Redraw;
        }
        *scroll = review_scroll(
            *scroll,
            key.code,
            current.metrics.max_scroll,
            current.key.body_height,
        );
        let moved_toward_end = matches!(key.code, KeyCode::Down | KeyCode::PageDown | KeyCode::End);
        if moved_toward_end && *scroll == current.metrics.max_scroll {
            *reviewed_key = Some(current.key);
        }
        UiEffect::Redraw
    }

    fn move_task_selection(
        &mut self,
        snapshot: &WorkspaceSnapshot,
        forward: bool,
    ) -> SelectionChange {
        let previous_task_id = self.selected_task.clone();
        if snapshot.tasks.is_empty() {
            self.selected_task = None;
            self.selected_task_index = None;
            return if previous_task_id == self.selected_task {
                SelectionChange::Unchanged
            } else {
                SelectionChange::Changed(None)
            };
        }
        let current = self.selected_task_index.unwrap_or(if forward {
            snapshot.tasks.len().saturating_sub(1)
        } else {
            0
        });
        let index = if forward {
            (current + 1) % snapshot.tasks.len()
        } else {
            current
                .checked_sub(1)
                .unwrap_or(snapshot.tasks.len().saturating_sub(1))
        };
        self.selected_task_index = Some(index);
        self.selected_task = snapshot.tasks.get(index).map(|task| task.task_id.clone());
        if previous_task_id == self.selected_task {
            SelectionChange::Unchanged
        } else {
            SelectionChange::Changed(self.selected_task.clone())
        }
    }

    fn submit_composer(&mut self, snapshot: &WorkspaceSnapshot, area: Rect) -> UiEffect {
        let value = self.composer.as_str().trim().to_owned();
        if value.starts_with('/') {
            return parse_palette_command(&value).map_or_else(
                || UiEffect::Feedback(ActionFeedback::info("unknown command palette action")),
                |command| mark_clear_on_success(self.palette_effect(command, snapshot, area)),
            );
        }
        if snapshot.read_only_reason.is_some() {
            return UiEffect::Feedback(ActionFeedback::info(
                snapshot
                    .read_only_reason
                    .as_deref()
                    .unwrap_or("workspace is read-only"),
            ));
        }
        let Some((target, content)) = parse_submission(&value, &self.composer_target) else {
            return UiEffect::Feedback(ActionFeedback::info("message must not be blank"));
        };
        dispatch(WorkspaceAction::SubmitMessage { target, content }, true)
    }

    fn palette_effect(
        &mut self,
        command: PaletteCommand,
        snapshot: &WorkspaceSnapshot,
        area: Rect,
    ) -> UiEffect {
        match command {
            PaletteCommand::Tasks => {
                self.open_task_switcher(snapshot, true);
                UiEffect::Redraw
            }
            PaletteCommand::Plan => Self::request_plan(snapshot),
            PaletteCommand::Integrate => Self::request_integration(snapshot),
            PaletteCommand::Approve => self.request_approval(snapshot, area),
            PaletteCommand::Resolve => Self::request_resolution(snapshot),
            PaletteCommand::Pause => self.task_control(snapshot, TaskControlIntent::Pause),
            PaletteCommand::Resume => self.task_control(snapshot, TaskControlIntent::Resume),
            PaletteCommand::Cancel => self.request_cancel(snapshot),
            PaletteCommand::Handover => {
                self.open_administration(snapshot, AdministrationIntent::Handover)
            }
            PaletteCommand::Provider => {
                self.open_administration(snapshot, AdministrationIntent::Provider)
            }
            PaletteCommand::Admin => {
                self.open_administration(snapshot, AdministrationIntent::Dashboard)
            }
        }
    }

    fn open_administration(
        &self,
        snapshot: &WorkspaceSnapshot,
        intent: AdministrationIntent,
    ) -> UiEffect {
        if let Some(reason) = snapshot.read_only_reason.as_deref() {
            return UiEffect::Feedback(ActionFeedback::info(reason));
        }
        dispatch(
            WorkspaceAction::OpenAdministration {
                task_id: self.selected_task.clone(),
                intent,
            },
            false,
        )
    }

    fn request_plan(snapshot: &WorkspaceSnapshot) -> UiEffect {
        if let Some(reason) = snapshot.read_only_reason.as_deref() {
            return UiEffect::Feedback(ActionFeedback::info(reason));
        }
        snapshot
            .messages
            .iter()
            .rev()
            .find(|message| {
                message.role == "user"
                    && message.kind == "user_message"
                    && message.state == "final"
                    && message.task_id.is_none()
            })
            .map_or_else(
                || {
                    UiEffect::Feedback(ActionFeedback::info(
                        "send a session-level user goal before requesting a plan",
                    ))
                },
                |message| {
                    dispatch(
                        WorkspaceAction::RequestPlan {
                            goal_message_id: message.message_id.clone(),
                        },
                        false,
                    )
                },
            )
    }

    fn request_approval(&mut self, snapshot: &WorkspaceSnapshot, area: Rect) -> UiEffect {
        if let Some(plan) = snapshot.plan_approval.as_ref() {
            let document = plan_document(plan);
            let geometry = modal_geometry(area, &document);
            let metrics = review_metrics(&document, geometry);
            let authority = plan_authority(plan);
            let fingerprint = self
                .review_fingerprints
                .plan()
                .unwrap_or_else(|| raw_review_fingerprint(&authority, &document));
            let key = layout_key(authority, &document, fingerprint, geometry, metrics);
            let reviewed_key = initial_reviewed_key(&document, metrics, &key);
            self.overlay = Some(Overlay::ApprovalConfirmation {
                revision_id: plan.revision_id.clone(),
                proposal_hash: plan.proposal_hash.clone(),
                scroll: 0,
                layout_key: key,
                reviewed_key,
                observed_area: area,
            });
            return UiEffect::Redraw;
        }
        if let Some(card) = snapshot.integration_approval.as_ref() {
            let document = integration_document(card);
            let geometry = modal_geometry(area, &document);
            let metrics = review_metrics(&document, geometry);
            let authority = integration_authority(card);
            let fingerprint = self
                .review_fingerprints
                .integration()
                .unwrap_or_else(|| raw_review_fingerprint(&authority, &document));
            let key = layout_key(authority, &document, fingerprint, geometry, metrics);
            let reviewed_key = initial_reviewed_key(&document, metrics, &key);
            self.overlay = Some(Overlay::IntegrationApprovalConfirmation {
                batch_id: card.batch_id.clone(),
                preview_hash: card.preview_hash.clone(),
                scroll: 0,
                layout_key: key,
                reviewed_key,
                observed_area: area,
            });
            return UiEffect::Redraw;
        }
        if let Some(reason) = snapshot.read_only_reason.as_deref() {
            return UiEffect::Feedback(ActionFeedback::info(reason));
        }
        UiEffect::Feedback(ActionFeedback::info(
            "no exact task graph or integration preview is awaiting approval",
        ))
    }

    fn request_cancel(&mut self, snapshot: &WorkspaceSnapshot) -> UiEffect {
        if let Some(reason) = snapshot.read_only_reason.as_deref() {
            return UiEffect::Feedback(ActionFeedback::info(reason));
        }
        let Some(task_id) = self.selected_task.as_ref() else {
            return UiEffect::Feedback(ActionFeedback::info("select a task first"));
        };
        if !snapshot.tasks.iter().any(|task| task.task_id == *task_id) {
            return UiEffect::Feedback(ActionFeedback::warning(
                "selected task is unavailable; cancel was not opened",
            ));
        }
        self.overlay = Some(Overlay::CancelConfirmation {
            task_id: task_id.clone(),
        });
        UiEffect::Redraw
    }

    fn request_integration(snapshot: &WorkspaceSnapshot) -> UiEffect {
        if let Some(reason) = snapshot.read_only_reason.as_deref() {
            return UiEffect::Feedback(ActionFeedback::info(reason));
        }
        dispatch(WorkspaceAction::RequestIntegration, false)
    }

    fn request_resolution(snapshot: &WorkspaceSnapshot) -> UiEffect {
        if let Some(reason) = snapshot.read_only_reason.as_deref() {
            return UiEffect::Feedback(ActionFeedback::info(reason));
        }
        snapshot.integration_approval.as_ref().map_or_else(
            || UiEffect::Feedback(ActionFeedback::info("no integration preview is available")),
            |card| {
                if card.resolution_available {
                    dispatch(
                        WorkspaceAction::CreateResolutionTask {
                            batch_id: card.batch_id.clone(),
                        },
                        false,
                    )
                } else {
                    UiEffect::Feedback(ActionFeedback::info(
                        "the current blocker requires source remediation, not a resolution task",
                    ))
                }
            },
        )
    }

    fn task_control(&self, snapshot: &WorkspaceSnapshot, intent: TaskControlIntent) -> UiEffect {
        if let Some(reason) = snapshot.read_only_reason.as_deref() {
            return UiEffect::Feedback(ActionFeedback::info(reason));
        }
        self.selected_task.as_ref().map_or_else(
            || UiEffect::Feedback(ActionFeedback::info("select a task first")),
            |task_id| {
                dispatch(
                    WorkspaceAction::RequestTaskControl {
                        task_id: task_id.clone(),
                        intent,
                    },
                    false,
                )
            },
        )
    }

    fn primary_task_control(&self, snapshot: &WorkspaceSnapshot) -> UiEffect {
        let Some(task_id) = self.selected_task.as_deref() else {
            return UiEffect::Feedback(ActionFeedback::info("select a task first"));
        };
        let Some(task) = snapshot.tasks.iter().find(|task| task.task_id == task_id) else {
            return UiEffect::Feedback(ActionFeedback::info("selected task is unavailable"));
        };
        let Some(control) = task.primary_control else {
            return UiEffect::Feedback(ActionFeedback::info(
                "the selected task has no pause or resume action",
            ));
        };
        let intent = match control {
            crate::chat::TaskPrimaryControl::Pause => TaskControlIntent::Pause,
            crate::chat::TaskPrimaryControl::Resume => TaskControlIntent::Resume,
        };
        self.task_control(snapshot, intent)
    }

    fn open_selected_inspector(&mut self, layout_mode: LayoutMode) -> UiEffect {
        if layout_mode == LayoutMode::Medium {
            let Some(task_id) = self.selected_task.clone() else {
                return UiEffect::Feedback(ActionFeedback::info("select a task first"));
            };
            self.overlay = Some(Overlay::Inspector { task_id });
        } else {
            self.primary_view = PrimaryView::Inspector;
            if layout_mode == LayoutMode::Narrow {
                self.focus = FocusPane::Inspector;
            }
        }
        UiEffect::Redraw
    }

    fn open_task_switcher(&mut self, snapshot: &WorkspaceSnapshot, clear_composer_on_commit: bool) {
        let selected_index = self.selected_task.as_deref().and_then(|selected| {
            snapshot
                .tasks
                .iter()
                .position(|task| task.task_id == selected)
        });
        let selected_index = selected_index.or_else(|| (!snapshot.tasks.is_empty()).then_some(0));
        let selected_task_id = selected_index
            .and_then(|index| snapshot.tasks.get(index).map(|task| task.task_id.clone()));
        self.task_switcher_clear_composer_on_commit = clear_composer_on_commit;
        self.overlay = Some(Overlay::TaskSwitcher {
            selected_index,
            selected_task_id,
        });
    }

    fn open_target_picker(&mut self, snapshot: &WorkspaceSnapshot) {
        let selected_target = if target_index(snapshot, &self.composer_target).is_some() {
            self.composer_target.clone()
        } else {
            ComposerTarget::Orchestrator
        };
        let selected_index = target_index(snapshot, &selected_target).unwrap_or_default();
        self.overlay = Some(Overlay::TargetPicker {
            selected_index,
            selected_target,
        });
    }
}

fn compact_dimension_feedback(area: Rect) -> UiEffect {
    let missing = match (area.width < 60, area.height < 8) {
        (true, true) => "width and height",
        (true, false) => "width",
        (false, true) => "height",
        (false, false) => unreachable!("TooSmall has a missing dimension"),
    };
    UiEffect::Feedback(ActionFeedback::info(format!(
        "terminal is {}x{}; {missing} is below the interactive minimum 60x8",
        area.width, area.height
    )))
}

struct CurrentReview {
    document: OverlayDocument,
    key: ReviewLayoutKey,
    metrics: ReviewMetrics,
}

fn current_review(
    overlay: &Overlay,
    snapshot: &WorkspaceSnapshot,
    area: Rect,
    review_fingerprints: &ReviewFingerprints,
) -> Option<CurrentReview> {
    let (authority, document, fingerprint) = match overlay {
        Overlay::ApprovalConfirmation {
            revision_id,
            proposal_hash,
            ..
        } => {
            let plan = snapshot.plan_approval.as_ref().filter(|plan| {
                plan.revision_id == *revision_id && plan.proposal_hash == *proposal_hash
            })?;
            let authority = plan_authority(plan);
            let document = plan_document(plan);
            let fingerprint = review_fingerprints
                .plan()
                .unwrap_or_else(|| raw_review_fingerprint(&authority, &document));
            (authority, document, fingerprint)
        }
        Overlay::IntegrationApprovalConfirmation {
            batch_id,
            preview_hash,
            ..
        } => {
            let card = snapshot
                .integration_approval
                .as_ref()
                .filter(|card| card.batch_id == *batch_id && card.preview_hash == *preview_hash)?;
            let authority = integration_authority(card);
            let document = integration_document(card);
            let fingerprint = review_fingerprints
                .integration()
                .unwrap_or_else(|| raw_review_fingerprint(&authority, &document));
            (authority, document, fingerprint)
        }
        _ => return None,
    };
    let geometry = modal_geometry(area, &document);
    let metrics = review_metrics(&document, geometry);
    let key = layout_key(authority, &document, fingerprint, geometry, metrics);
    Some(CurrentReview {
        document,
        key,
        metrics,
    })
}

fn review_state_mut(
    overlay: &mut Option<Overlay>,
) -> Option<(
    &mut usize,
    &mut ReviewLayoutKey,
    &mut Option<ReviewLayoutKey>,
    &mut Rect,
)> {
    match overlay.as_mut()? {
        Overlay::ApprovalConfirmation {
            scroll,
            layout_key,
            reviewed_key,
            observed_area,
            ..
        }
        | Overlay::IntegrationApprovalConfirmation {
            scroll,
            layout_key,
            reviewed_key,
            observed_area,
            ..
        } => Some((scroll, layout_key, reviewed_key, observed_area)),
        _ => None,
    }
}

fn initial_reviewed_key(
    document: &OverlayDocument,
    metrics: ReviewMetrics,
    key: &ReviewLayoutKey,
) -> Option<ReviewLayoutKey> {
    (document.approvable && metrics.safe_scroll && metrics.max_scroll == 0).then(|| key.clone())
}

fn is_unmodified_press_y(key: KeyEvent) -> bool {
    is_unmodified_press(key) && matches!(key.code, KeyCode::Char('y'))
}

fn is_unmodified_press(key: KeyEvent) -> bool {
    key.kind == KeyEventKind::Press && key.modifiers.is_empty()
}

fn is_review_navigation(key: KeyEvent) -> bool {
    matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat)
        && key.modifiers.is_empty()
        && matches!(
            key.code,
            KeyCode::Down
                | KeyCode::Up
                | KeyCode::PageDown
                | KeyCode::PageUp
                | KeyCode::Home
                | KeyCode::End
        )
}

fn review_scroll(scroll: usize, code: KeyCode, max_scroll: usize, body_height: u16) -> usize {
    let page = usize::from(body_height).max(1);
    match code {
        KeyCode::Down => scroll.saturating_add(1).min(max_scroll),
        KeyCode::Up => scroll.saturating_sub(1),
        KeyCode::PageDown => scroll.saturating_add(page).min(max_scroll),
        KeyCode::PageUp => scroll.saturating_sub(page),
        KeyCode::Home => 0,
        KeyCode::End => max_scroll,
        _ => scroll,
    }
}

fn dispatch(action: WorkspaceAction, clear_composer_on_success: bool) -> UiEffect {
    UiEffect::Dispatch(PreparedAction {
        action,
        clear_composer_on_success,
    })
}

fn persist_selection(task_id: Option<String>, clear_composer_on_success: bool) -> UiEffect {
    UiEffect::PersistSelection(PreparedSelection {
        task_id,
        clear_composer_on_success,
    })
}

fn selection_change_effect(change: SelectionChange) -> UiEffect {
    match change {
        SelectionChange::Unchanged => UiEffect::Redraw,
        SelectionChange::Changed(task_id) => persist_selection(task_id, false),
    }
}

fn mark_clear_on_success(effect: UiEffect) -> UiEffect {
    match effect {
        UiEffect::Dispatch(mut prepared) => {
            prepared.clear_composer_on_success = true;
            UiEffect::Dispatch(prepared)
        }
        effect => effect,
    }
}

fn is_dirty_draft_quit_warning(feedback: &ActionFeedback) -> bool {
    feedback.level == FeedbackLevel::Warning
        && feedback.message.as_str() == DIRTY_DRAFT_QUIT_WARNING
}

fn next_focus(focus: FocusPane, forward: bool, mode: LayoutMode) -> FocusPane {
    if mode == LayoutMode::Medium {
        return match (focus, forward) {
            (FocusPane::Tasks, true) | (FocusPane::Conversation, false) => FocusPane::Conversation,
            (FocusPane::Conversation | FocusPane::Inspector, true)
            | (FocusPane::Composer, false) => FocusPane::Composer,
            (FocusPane::Composer, true) | (FocusPane::Tasks | FocusPane::Inspector, false) => {
                FocusPane::Tasks
            }
        };
    }
    match (focus, forward) {
        (FocusPane::Tasks, true) | (FocusPane::Conversation, false) => FocusPane::Conversation,
        (FocusPane::Conversation, true) | (FocusPane::Inspector, false) => FocusPane::Inspector,
        (FocusPane::Inspector, true) | (FocusPane::Composer, false) => FocusPane::Composer,
        (FocusPane::Composer, true) | (FocusPane::Tasks, false) => FocusPane::Tasks,
    }
}

const fn primary_view_for_focus(focus: FocusPane) -> PrimaryView {
    match focus {
        FocusPane::Tasks => PrimaryView::Tasks,
        FocusPane::Inspector => PrimaryView::Inspector,
        FocusPane::Conversation | FocusPane::Composer => PrimaryView::Conversation,
    }
}

fn move_overlay_selection(selected_index: &mut usize, item_count: usize, code: KeyCode) {
    if item_count == 0 {
        *selected_index = 0;
        return;
    }
    let last = item_count.saturating_sub(1);
    *selected_index = match code {
        KeyCode::Down | KeyCode::Char('j') => selected_index.saturating_add(1).min(last),
        KeyCode::Up | KeyCode::Char('k') => selected_index.saturating_sub(1),
        KeyCode::PageDown => selected_index.saturating_add(10).min(last),
        KeyCode::PageUp => selected_index.saturating_sub(10),
        KeyCode::Home => 0,
        KeyCode::End => last,
        _ => *selected_index,
    };
}

fn target_for_index(snapshot: &WorkspaceSnapshot, index: usize) -> Option<ComposerTarget> {
    match index {
        0 => Some(ComposerTarget::Orchestrator),
        1 => Some(ComposerTarget::AllRunning),
        index => snapshot
            .tasks
            .get(index.saturating_sub(2))
            .map(|task| ComposerTarget::Task(task.task_id.clone())),
    }
}

fn target_index(snapshot: &WorkspaceSnapshot, target: &ComposerTarget) -> Option<usize> {
    match target {
        ComposerTarget::Orchestrator => Some(0),
        ComposerTarget::AllRunning => Some(1),
        ComposerTarget::Task(task_id) => snapshot
            .tasks
            .iter()
            .position(|task| task.task_id == *task_id)
            .map(|index| index.saturating_add(2)),
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
    use ratatui::layout::Rect;

    use super::{FocusPane, Overlay, PreparedSelection, UiEffect, WorkspaceState};
    use crate::chat::{
        ActionFeedback, AdministrationIntent, ComposerTarget, DaemonConnectivity,
        IntegrationApprovalCard, IntegrationSourceSummary, MAX_COMPOSER_BYTES, OverlayDocument,
        PlanApprovalCard, PlanNodeSummary, TaskControlIntent, TaskPrimaryControl, TaskSummary,
        TimelineEntry, WorkspaceAction, WorkspaceSnapshot, modal_geometry, review_metrics,
    };

    fn snapshot() -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            repository: "colay".to_owned(),
            session_id: "session-01".to_owned(),
            session_title: "Auth refactor".to_owned(),
            session_state: "running".to_owned(),
            tasks: ["task-01", "task-02", "task-03"]
                .into_iter()
                .map(|task_id| TaskSummary {
                    task_id: task_id.to_owned(),
                    title: task_id.to_owned(),
                    state: "running".to_owned(),
                    state_symbol: "*".to_owned(),
                    dependency_status: "ready".to_owned(),
                    needs_attention: false,
                    primary_control: Some(TaskPrimaryControl::Pause),
                })
                .collect(),
            ..WorkspaceSnapshot::default()
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    const fn area(width: u16, height: u16) -> Rect {
        Rect::new(0, 0, width, height)
    }

    fn apply_feedback_effect(state: &mut WorkspaceState, effect: UiEffect) -> ActionFeedback {
        let UiEffect::Feedback(feedback) = effect else {
            assert!(
                matches!(effect, UiEffect::Feedback(_)),
                "expected feedback effect, got {effect:?}"
            );
            return ActionFeedback::error("feedback effect assertion failed");
        };
        state.set_feedback(feedback.clone());
        feedback
    }

    fn arm_dirty_draft_quit(
        state: &mut WorkspaceState,
        snapshot: &WorkspaceSnapshot,
        area: Rect,
    ) -> ActionFeedback {
        let effect = state.handle_key(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            snapshot,
            area,
        );
        let feedback = apply_feedback_effect(state, effect);
        assert_eq!(
            feedback,
            ActionFeedback::warning(
                "draft is not empty; press Ctrl+C again to quit without sending"
            )
        );
        feedback
    }

    fn expected_dispatch(action: WorkspaceAction) -> UiEffect {
        let clear_composer_on_success = !matches!(&action, WorkspaceAction::Quit);
        super::dispatch(action, clear_composer_on_success)
    }

    #[test]
    fn composer_is_the_default_focus() {
        assert_eq!(WorkspaceState::default().focus(), FocusPane::Composer);
    }

    #[test]
    fn raw_feedback_struct_is_sanitized_before_storage() {
        let raw = "raw \u{1b}]52;c;secret\u{7}\u{9b}\u{202e}\u{2066}\u{206a}";
        let mut state = WorkspaceState::default();

        let result: () = state.set_feedback(ActionFeedback {
            level: crate::chat::FeedbackLevel::Error,
            message: raw.to_owned(),
        });
        assert_eq!(result, ());

        assert_eq!(
            state.feedback().map(|feedback| feedback.message.as_str()),
            Some("raw [U+001B]]52;c;secret[U+0007][U+009B][U+202E][U+2066][U+206A]")
        );
    }

    #[test]
    fn ordinary_composer_text_is_not_a_global_shortcut() {
        let mut state = WorkspaceState::default();
        let snapshot = snapshot();
        for character in "/tmp/a?b q".chars() {
            assert_eq!(
                state.handle_key(key(KeyCode::Char(character)), &snapshot, area(110, 30)),
                UiEffect::Redraw
            );
        }
        assert_eq!(state.composer(), "/tmp/a?b q");
        assert_eq!(state.overlay(), None);
    }

    #[test]
    fn repeat_is_limited_to_composer_editing_and_list_or_scroll_navigation() {
        let snapshot = snapshot();
        let repeat =
            |code, modifiers| KeyEvent::new_with_kind(code, modifiers, KeyEventKind::Repeat);
        let mut state = WorkspaceState::default();

        for area in [area(110, 30), area(80, 24), area(60, 20), area(59, 20)] {
            for code in [
                KeyCode::Char(' '),
                KeyCode::Char('p'),
                KeyCode::Char('o'),
                KeyCode::Char('l'),
                KeyCode::Char('t'),
            ] {
                assert_eq!(
                    state.handle_key(repeat(code, KeyModifiers::CONTROL), &snapshot, area),
                    UiEffect::None,
                    "repeated control shortcut {code:?} activated at {area:?}"
                );
                assert_eq!(state.overlay(), None);
                assert_eq!(state.composer(), "");
            }
        }

        assert_eq!(
            state.handle_key(
                repeat(KeyCode::Char('x'), KeyModifiers::NONE),
                &snapshot,
                area(110, 30),
            ),
            UiEffect::Redraw
        );
        assert_eq!(state.composer(), "x");
        assert_eq!(
            state.handle_key(
                repeat(KeyCode::Backspace, KeyModifiers::NONE),
                &snapshot,
                area(110, 30),
            ),
            UiEffect::Redraw
        );
        assert_eq!(state.composer(), "");

        assert_eq!(
            state.handle_key(
                repeat(
                    KeyCode::Char('@'),
                    KeyModifiers::CONTROL | KeyModifiers::ALT,
                ),
                &snapshot,
                area(110, 30),
            ),
            UiEffect::Redraw
        );
        assert_eq!(state.composer(), "@");

        state.set_focus(FocusPane::Tasks);
        state.select_task(Some("task-01".to_owned()));
        state.reconcile_snapshot(&snapshot);
        for event in [
            repeat(KeyCode::F(1), KeyModifiers::NONE),
            repeat(KeyCode::Tab, KeyModifiers::NONE),
            repeat(KeyCode::Esc, KeyModifiers::NONE),
            repeat(KeyCode::Char('q'), KeyModifiers::NONE),
            repeat(KeyCode::Char(' '), KeyModifiers::CONTROL),
            repeat(KeyCode::Char('p'), KeyModifiers::CONTROL),
        ] {
            assert_eq!(
                state.handle_key(event, &snapshot, area(110, 30)),
                UiEffect::None
            );
        }
        assert_eq!(state.focus(), FocusPane::Tasks);
        assert_eq!(state.overlay(), None);

        assert_eq!(
            state.handle_key(
                repeat(KeyCode::Down, KeyModifiers::NONE),
                &snapshot,
                area(110, 30),
            ),
            UiEffect::PersistSelection(PreparedSelection {
                task_id: Some("task-02".to_owned()),
                clear_composer_on_success: false,
            })
        );
        assert_eq!(state.selected_task(), Some("task-02"));

        state.set_composer("/admin");
        state.set_focus(FocusPane::Composer);
        assert_eq!(
            state.handle_key(
                repeat(KeyCode::Enter, KeyModifiers::NONE),
                &snapshot,
                area(110, 30),
            ),
            UiEffect::None
        );
        assert_eq!(state.composer(), "/admin");
    }

    #[test]
    fn too_small_quit_requires_an_unmodified_press() {
        let snapshot = snapshot();
        for code in [KeyCode::Char('q'), KeyCode::Esc] {
            for ignored in [
                KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Repeat),
                KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Release),
                KeyEvent::new_with_kind(code, KeyModifiers::ALT, KeyEventKind::Press),
                KeyEvent::new_with_kind(code, KeyModifiers::CONTROL, KeyEventKind::Press),
            ] {
                let mut state = WorkspaceState::default();
                assert_eq!(
                    state.handle_key(ignored, &snapshot, area(59, 20)),
                    UiEffect::None,
                    "{ignored:?} unexpectedly quit in too-small mode"
                );
            }

            let mut state = WorkspaceState::default();
            assert_eq!(
                state.handle_key(
                    KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Press),
                    &snapshot,
                    area(59, 20),
                ),
                expected_dispatch(WorkspaceAction::Quit)
            );
        }
    }

    #[test]
    fn repeat_cannot_commit_or_close_picker_and_cancel_overlays() {
        let snapshot = snapshot();
        let repeat = |code| KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Repeat);
        let mut state = WorkspaceState::default();

        assert_eq!(
            state.handle_key(
                KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
                &snapshot,
                area(110, 30),
            ),
            UiEffect::Redraw
        );
        let target_before = state.composer_target().clone();
        for code in [
            KeyCode::Char('a'),
            KeyCode::Char('1'),
            KeyCode::Enter,
            KeyCode::Esc,
        ] {
            assert_eq!(
                state.handle_key(repeat(code), &snapshot, area(110, 30)),
                UiEffect::None
            );
        }
        assert!(matches!(
            state.overlay(),
            Some(Overlay::TargetPicker { .. })
        ));
        assert_eq!(state.composer_target(), &target_before);

        state.handle_key(key(KeyCode::Esc), &snapshot, area(110, 30));
        state.select_task(Some("task-02".to_owned()));
        state.set_composer("/cancel");
        state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30));
        assert_eq!(
            state.handle_key(repeat(KeyCode::Char('n')), &snapshot, area(110, 30)),
            UiEffect::None
        );
        assert!(matches!(
            state.overlay(),
            Some(Overlay::CancelConfirmation { .. })
        ));
    }

    #[test]
    fn task_pane_paste_disarms_quit_confirmation_without_editing_the_draft() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.set_composer("unsent draft");
        state.set_focus(FocusPane::Tasks);
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(matches!(
            state.handle_key(ctrl_c, &snapshot, area(110, 30)),
            UiEffect::Feedback(_)
        ));

        assert_eq!(
            state.handle_paste("must not edit", area(110, 30)),
            UiEffect::None
        );
        assert_eq!(state.composer(), "unsent draft");
        assert!(matches!(
            state.handle_key(ctrl_c, &snapshot, area(110, 30)),
            UiEffect::Feedback(_)
        ));
        assert_eq!(state.composer(), "unsent draft");
    }

    #[test]
    fn help_overlay_paste_disarms_quit_confirmation_without_closing_or_editing() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.set_composer("overlay draft");
        assert_eq!(
            state.handle_key(key(KeyCode::F(1)), &snapshot, area(110, 30)),
            UiEffect::Redraw
        );
        let overlay = state.overlay().cloned();
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(matches!(
            state.handle_key(ctrl_c, &snapshot, area(110, 30)),
            UiEffect::Feedback(_)
        ));

        assert_eq!(
            state.handle_paste("must not edit", area(110, 30)),
            UiEffect::None
        );
        assert_eq!(state.composer(), "overlay draft");
        assert_eq!(state.overlay(), overlay.as_ref());
        assert!(matches!(
            state.handle_key(ctrl_c, &snapshot, area(110, 30)),
            UiEffect::Feedback(_)
        ));
        assert_eq!(state.composer(), "overlay draft");
        assert_eq!(state.overlay(), overlay.as_ref());
    }

    #[test]
    fn full_composer_paste_disarms_quit_confirmation_without_editing_the_draft() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.set_composer("x".repeat(MAX_COMPOSER_BYTES));
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(matches!(
            state.handle_key(ctrl_c, &snapshot, area(110, 30)),
            UiEffect::Feedback(_)
        ));

        assert!(matches!(
            state.handle_paste("y", area(110, 30)),
            UiEffect::Feedback(_)
        ));
        assert_eq!(state.composer(), "x".repeat(MAX_COMPOSER_BYTES));
        assert!(matches!(
            state.handle_key(ctrl_c, &snapshot, area(110, 30)),
            UiEffect::Feedback(_)
        ));
        assert_eq!(state.composer(), "x".repeat(MAX_COMPOSER_BYTES));
    }

    #[test]
    fn too_small_paste_disarms_quit_confirmation_without_editing_the_hidden_draft() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.set_composer("exact hidden draft");
        let compact_area = area(59, 7);
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(matches!(
            state.handle_key(ctrl_c, &snapshot, compact_area),
            UiEffect::Feedback(_)
        ));

        let effect = state.handle_paste(" must not be inserted", compact_area);

        let UiEffect::Feedback(feedback) = effect else {
            assert!(
                matches!(effect, UiEffect::Feedback(_)),
                "too-small paste did not return compact feedback"
            );
            return;
        };
        assert_eq!(state.composer(), "exact hidden draft");
        assert!(feedback.message.contains("width and height"));
        assert!(feedback.message.contains("59x7"));
        assert!(feedback.message.contains("60x8"));
        assert!(matches!(
            state.handle_key(ctrl_c, &snapshot, compact_area),
            UiEffect::Feedback(_)
        ));
        assert_eq!(state.composer(), "exact hidden draft");
    }

    #[test]
    fn task_pane_ignored_paste_clears_stored_quit_warning() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.set_composer("unsent draft");
        state.set_focus(FocusPane::Tasks);
        let quit_warning = arm_dirty_draft_quit(&mut state, &snapshot, area(110, 30));
        assert_eq!(state.feedback(), Some(&quit_warning));

        assert_eq!(
            state.handle_paste("must not edit", area(110, 30)),
            UiEffect::None
        );

        assert_eq!(state.feedback(), None);
        assert_eq!(state.composer(), "unsent draft");
        assert_eq!(
            state.handle_key(
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                &snapshot,
                area(110, 30),
            ),
            UiEffect::Feedback(quit_warning)
        );
    }

    #[test]
    fn composer_key_clears_stored_quit_warning() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.set_composer("unsent draft");
        let quit_warning = arm_dirty_draft_quit(&mut state, &snapshot, area(110, 30));
        assert_eq!(state.feedback(), Some(&quit_warning));

        assert_eq!(
            state.handle_key(key(KeyCode::Char('!')), &snapshot, area(110, 30)),
            UiEffect::Redraw
        );

        assert_eq!(state.feedback(), None);
        assert_eq!(state.composer(), "unsent draft!");
        assert_eq!(
            state.handle_key(
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                &snapshot,
                area(110, 30),
            ),
            UiEffect::Feedback(quit_warning)
        );
    }

    #[test]
    fn quit_disarm_preserves_unrelated_warning_and_error_feedback() {
        let snapshot = snapshot();
        for feedback in [
            ActionFeedback::warning("unrelated warning"),
            ActionFeedback::error("unrelated error"),
        ] {
            let mut paste_state = WorkspaceState::default();
            paste_state.set_composer("unsent draft");
            paste_state.set_focus(FocusPane::Tasks);
            let _ = arm_dirty_draft_quit(&mut paste_state, &snapshot, area(110, 30));
            paste_state.set_feedback(feedback.clone());

            assert_eq!(
                paste_state.handle_paste("must not edit", area(110, 30)),
                UiEffect::None
            );
            assert_eq!(paste_state.feedback(), Some(&feedback));

            let mut key_state = WorkspaceState::default();
            key_state.set_composer("unsent draft");
            let _ = arm_dirty_draft_quit(&mut key_state, &snapshot, area(110, 30));
            key_state.set_feedback(feedback.clone());

            assert_eq!(
                key_state.handle_key(key(KeyCode::Char('!')), &snapshot, area(110, 30)),
                UiEffect::Redraw
            );
            assert_eq!(key_state.feedback(), Some(&feedback));
        }
    }

    #[test]
    fn paste_disarm_keeps_too_small_and_truncated_feedback_relevant() {
        let snapshot = snapshot();

        let mut too_small = WorkspaceState::default();
        too_small.set_composer("hidden draft");
        let _ = arm_dirty_draft_quit(&mut too_small, &snapshot, area(59, 7));
        let effect = too_small.handle_paste("must not edit", area(59, 7));
        let feedback = apply_feedback_effect(&mut too_small, effect);
        assert!(feedback.message.contains("width and height"));
        assert_eq!(too_small.feedback(), Some(&feedback));

        let mut truncated = WorkspaceState::default();
        truncated.set_composer("x".repeat(MAX_COMPOSER_BYTES));
        let _ = arm_dirty_draft_quit(&mut truncated, &snapshot, area(110, 30));
        let effect = truncated.handle_paste("y", area(110, 30));
        let feedback = apply_feedback_effect(&mut truncated, effect);
        assert_eq!(
            feedback,
            ActionFeedback::warning("composer input was truncated at the 4096-byte limit")
        );
        assert_eq!(truncated.feedback(), Some(&feedback));
    }

    #[test]
    fn conversation_navigation_clamps_immediately_for_press_and_repeat_keys() {
        let mut snapshot = snapshot();
        snapshot.messages = (1..=3)
            .map(|ordinal| TimelineEntry {
                ordinal,
                message_id: format!("message-{ordinal}"),
                role: "agent".to_owned(),
                kind: "agent_message".to_owned(),
                state: "final".to_owned(),
                content: format!("message {ordinal}"),
                ..TimelineEntry::default()
            })
            .collect();
        let mut state = WorkspaceState::default();
        state.set_focus(FocusPane::Conversation);

        for key in [
            key(KeyCode::Up),
            KeyEvent::new_with_kind(KeyCode::Char('k'), KeyModifiers::NONE, KeyEventKind::Repeat),
        ] {
            for _ in 0..8 {
                assert_eq!(
                    state.handle_key(key, &snapshot, area(60, 20)),
                    UiEffect::Redraw
                );
            }
            assert_eq!(state.conversation_scroll(), 2);
        }

        for key in [
            key(KeyCode::Down),
            KeyEvent::new_with_kind(KeyCode::Char('j'), KeyModifiers::NONE, KeyEventKind::Repeat),
        ] {
            for _ in 0..8 {
                state.handle_key(key, &snapshot, area(60, 20));
            }
            assert_eq!(state.conversation_scroll(), 0);
        }

        snapshot.messages.truncate(1);
        for key in [
            key(KeyCode::Up),
            KeyEvent::new_with_kind(KeyCode::Char('k'), KeyModifiers::NONE, KeyEventKind::Repeat),
        ] {
            state.handle_key(key, &snapshot, area(60, 20));
            assert_eq!(state.conversation_scroll(), 0);
        }
    }

    #[test]
    fn url_and_q_are_literal_composer_input() {
        let mut state = WorkspaceState::default();
        let snapshot = snapshot();
        state.set_focus(FocusPane::Composer);
        for character in "https://example.test/a?b=q".chars() {
            assert_eq!(
                state.handle_key(key(KeyCode::Char(character)), &snapshot, area(110, 30)),
                UiEffect::Redraw
            );
        }
        assert_eq!(state.composer(), "https://example.test/a?b=q");
        assert_eq!(state.overlay(), None);
    }

    #[test]
    fn f1_opens_help_without_consuming_composer_text() {
        let mut state = WorkspaceState::default();
        let snapshot = snapshot();
        state.set_composer("draft");
        assert_eq!(
            state.handle_key(key(KeyCode::F(1)), &snapshot, area(110, 30)),
            UiEffect::Redraw
        );
        assert_eq!(state.overlay(), Some(&Overlay::Help));
        assert_eq!(state.composer(), "draft");
    }

    #[test]
    fn control_alt_printable_input_is_inserted_literally() {
        let mut state = WorkspaceState::default();
        let snapshot = snapshot();
        state.set_focus(FocusPane::Composer);
        assert_eq!(
            state.handle_key(
                KeyEvent::new(
                    KeyCode::Char('@'),
                    KeyModifiers::CONTROL | KeyModifiers::ALT,
                ),
                &snapshot,
                area(110, 30),
            ),
            UiEffect::Redraw
        );
        assert_eq!(state.composer(), "@");
    }

    #[test]
    fn ctrl_c_requires_confirmation_before_discarding_a_draft() {
        let mut state = WorkspaceState::default();
        let snapshot = snapshot();
        state.set_focus(FocusPane::Composer);
        state.set_composer("keep me");
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(matches!(
            state.handle_key(ctrl_c, &snapshot, area(110, 30)),
            UiEffect::Feedback(_)
        ));
        assert_eq!(state.composer(), "keep me");
        assert_eq!(
            state.handle_key(ctrl_c, &snapshot, area(110, 30)),
            expected_dispatch(WorkspaceAction::Quit)
        );
    }

    #[test]
    fn ctrl_c_never_arms_when_the_confirmation_cannot_be_rendered() {
        let snapshot = snapshot();
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        for blocked_area in [area(0, 0), area(37, 3), area(38, 2)] {
            let mut state = WorkspaceState::default();
            state.set_composer("keep this invisible draft");
            for _ in 0..2 {
                let effect = state.handle_key(ctrl_c, &snapshot, blocked_area);
                assert!(
                    !matches!(effect, UiEffect::Dispatch(_)),
                    "Ctrl+C discarded a draft without a visible confirmation at {blocked_area:?}"
                );
                if let UiEffect::Feedback(feedback) = effect {
                    state.set_feedback(feedback);
                }
                assert!(!state.quit_armed);
            }
        }

        let visible_area = area(38, 3);
        let mut state = WorkspaceState::default();
        state.set_composer("visible compact draft");
        let effect = state.handle_key(ctrl_c, &snapshot, visible_area);
        let feedback = apply_feedback_effect(&mut state, effect);
        assert!(feedback.message.contains("Ctrl+C again"));
        assert!(state.quit_armed);
        assert_eq!(
            state.handle_key(ctrl_c, &snapshot, visible_area),
            expected_dispatch(WorkspaceAction::Quit)
        );
    }

    #[test]
    fn ctrl_c_repeat_does_not_confirm_quit() {
        let mut state = WorkspaceState::default();
        let snapshot = snapshot();
        state.set_composer("keep me");
        let ctrl_c_press = KeyEvent::new_with_kind(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
            KeyEventKind::Press,
        );
        let ctrl_c_repeat = KeyEvent::new_with_kind(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
            KeyEventKind::Repeat,
        );

        assert!(matches!(
            state.handle_key(ctrl_c_press, &snapshot, area(110, 30)),
            UiEffect::Feedback(_)
        ));
        assert_eq!(
            state.handle_key(ctrl_c_repeat, &snapshot, area(110, 30)),
            UiEffect::None
        );
        assert_eq!(state.composer(), "keep me");
        assert_eq!(
            state.handle_key(ctrl_c_press, &snapshot, area(110, 30)),
            expected_dispatch(WorkspaceAction::Quit)
        );
    }

    #[test]
    fn unknown_command_and_read_only_submission_preserve_the_draft() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.set_focus(FocusPane::Composer);
        state.set_composer("/unknown");
        assert!(matches!(
            state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30)),
            UiEffect::Feedback(_)
        ));
        assert_eq!(state.composer(), "/unknown");

        let mut read_only = snapshot;
        read_only.read_only_reason = Some("read only".to_owned());
        state.set_composer("keep this message");
        assert!(matches!(
            state.handle_key(key(KeyCode::Enter), &read_only, area(110, 30)),
            UiEffect::Feedback(_)
        ));
        assert_eq!(state.composer(), "keep this message");
    }

    #[test]
    fn composer_cursor_supports_navigation_and_editing() {
        let mut state = WorkspaceState::default();
        let snapshot = snapshot();
        state.set_focus(FocusPane::Composer);
        state.set_composer("ac");
        assert_eq!(
            state.handle_key(key(KeyCode::Left), &snapshot, area(110, 30)),
            UiEffect::Redraw
        );
        assert_eq!(
            state.handle_key(key(KeyCode::Char('b')), &snapshot, area(110, 30)),
            UiEffect::Redraw
        );
        assert_eq!(state.composer(), "abc");
        assert_eq!(
            state.handle_key(key(KeyCode::Left), &snapshot, area(110, 30)),
            UiEffect::Redraw
        );
        assert_eq!(
            state.handle_key(key(KeyCode::Delete), &snapshot, area(110, 30)),
            UiEffect::Redraw
        );
        assert_eq!(state.composer(), "ac");
        assert_eq!(
            state.handle_key(key(KeyCode::Home), &snapshot, area(110, 30)),
            UiEffect::Redraw
        );
        assert_eq!(
            state.handle_key(key(KeyCode::Char('>')), &snapshot, area(110, 30)),
            UiEffect::Redraw
        );
        assert_eq!(
            state.handle_key(key(KeyCode::End), &snapshot, area(110, 30)),
            UiEffect::Redraw
        );
        assert_eq!(
            state.handle_key(key(KeyCode::Char('<')), &snapshot, area(110, 30)),
            UiEffect::Redraw
        );
        assert_eq!(state.composer(), ">ac<");
    }

    #[test]
    fn paste_truncation_reports_feedback_and_keeps_the_safe_prefix() {
        let mut state = WorkspaceState::default();
        let paste = "x".repeat(MAX_COMPOSER_BYTES + 1);
        let effect = state.handle_paste(&paste, area(110, 30));
        assert!(matches!(effect, UiEffect::Feedback(_)));
        let UiEffect::Feedback(feedback) = effect else {
            return;
        };
        assert!(feedback.message.contains("4096-byte limit"));
        assert_eq!(state.composer().len(), MAX_COMPOSER_BYTES);
        assert!(state.composer().bytes().all(|byte| byte == b'x'));
    }

    fn planning_snapshot() -> WorkspaceSnapshot {
        let mut snapshot = snapshot();
        snapshot.daemon = DaemonConnectivity::Online;
        snapshot.messages = vec![
            TimelineEntry {
                ordinal: 1,
                message_id: "old-goal".to_owned(),
                role: "user".to_owned(),
                kind: "user_message".to_owned(),
                state: "final".to_owned(),
                content: "old".to_owned(),
                ..TimelineEntry::default()
            },
            TimelineEntry {
                ordinal: 2,
                message_id: "task-message".to_owned(),
                task_id: Some("task-01".to_owned()),
                role: "user".to_owned(),
                kind: "user_message".to_owned(),
                state: "final".to_owned(),
                content: "task instruction".to_owned(),
                ..TimelineEntry::default()
            },
            TimelineEntry {
                ordinal: 3,
                message_id: "new-goal".to_owned(),
                role: "user".to_owned(),
                kind: "user_message".to_owned(),
                state: "final".to_owned(),
                content: "new".to_owned(),
                ..TimelineEntry::default()
            },
        ];
        snapshot.plan_approval = Some(PlanApprovalCard {
            revision_id: "revision-01".to_owned(),
            proposal_hash: "a".repeat(64),
            nodes: vec![PlanNodeSummary {
                key: "domain".to_owned(),
                title: "Domain".to_owned(),
                objective: "Implement domain".to_owned(),
                provider: "codex".to_owned(),
                profile: "standard".to_owned(),
                write_scopes: vec!["src/domain".to_owned()],
                parallel_safety: "isolated".to_owned(),
                ..PlanNodeSummary::default()
            }],
            proposed_parallelism: 1,
            risks: vec!["concurrency".to_owned()],
            ..PlanApprovalCard::default()
        });
        snapshot
    }

    fn long_planning_snapshot() -> WorkspaceSnapshot {
        let mut snapshot = planning_snapshot();
        let Some(plan) = snapshot.plan_approval.as_mut() else {
            return snapshot;
        };
        plan.objective = "Review every exact plan field before approval".repeat(3);
        plan.in_scope = vec!["alpha, beta".to_owned(), "gamma".to_owned()];
        plan.out_of_scope = vec!["external telemetry".to_owned()];
        plan.acceptance_criteria = vec!["all exact fields remain visible".to_owned()];
        plan.verification_commands = vec!["cargo test -p orchestrator-tui".to_owned()];
        plan.requirement_revision_id = Some("requirement-01".to_owned());
        plan.validation_hash = Some("b".repeat(64));
        plan.git_root_redacted = Some("C:/very/long/redacted/repository/root".to_owned());
        plan.base_commit = Some("c".repeat(40));
        plan.validation_checks = vec!["check-one".to_owned(), "check-two".to_owned()];
        plan.required_approvals = vec!["exact local approval".to_owned()];
        plan.nodes = (1..=8)
            .map(|number| PlanNodeSummary {
                key: format!("node-{number}"),
                title: format!("Long node {number}"),
                objective: "Implement a deliberately wrapped authoritative objective".repeat(2),
                dependencies: if number == 1 {
                    Vec::new()
                } else {
                    vec![format!("node-{}", number - 1)]
                },
                constraints: vec![format!("constraint,{number}"), "local only".to_owned()],
                acceptance_criteria: vec![format!("node {number} passes")],
                provider: "codex".to_owned(),
                profile: "standard".to_owned(),
                write_scopes: vec![format!("crates/scope-{number}"), "shared,scope".to_owned()],
                repository_wide_write_scope: number % 2 == 0,
                risks: vec![format!("risk-{number}")],
                parallel_safety: "ordered after its exact predecessor".to_owned(),
            })
            .collect();
        plan.proposed_parallelism = 3;
        plan.risks = vec!["top-level risk one".to_owned(), "risk,two".to_owned()];
        snapshot
    }

    fn integration_snapshot(approvable: bool, resolution_available: bool) -> WorkspaceSnapshot {
        let mut snapshot = snapshot();
        snapshot.daemon = DaemonConnectivity::Online;
        snapshot.integration_approval = Some(IntegrationApprovalCard {
            batch_id: "batch-01".to_owned(),
            preview_hash: "c".repeat(64),
            base_revision: "d".repeat(40),
            destination: ".colay/integration/batch-01".to_owned(),
            sources: (1..=6)
                .map(|number| IntegrationSourceSummary {
                    task_id: format!("task-{number:02}"),
                    checkpoint_id: format!("checkpoint-{number:02}"),
                    verification_id: format!("verification-{number:02}"),
                    diff_sha256: format!("{number:x}").repeat(64),
                    changed_files: vec![
                        format!("src/very/long/path/{number}/first.rs"),
                        format!("src/very/long/path/{number}/second,comma.rs"),
                    ],
                })
                .collect(),
            blockers: if approvable {
                Vec::new()
            } else {
                vec!["path overlap: src/shared.rs".to_owned()]
            },
            approvable,
            resolution_available,
        });
        snapshot
    }

    fn open_approval(state: &mut WorkspaceState, snapshot: &WorkspaceSnapshot, review_area: Rect) {
        state.set_focus(FocusPane::Composer);
        state.set_composer("/approve");
        assert_eq!(
            state.handle_key(key(KeyCode::Enter), snapshot, review_area),
            UiEffect::Redraw
        );
    }

    #[test]
    fn review_metrics_treat_exact_fit_as_ready_and_one_extra_line_as_locked() {
        let exact_fit = OverlayDocument {
            title: "TEST REVIEW",
            identity: vec!["identity".to_owned()],
            body: (1..=10).map(|line| format!("line {line}")).collect(),
            approvable: true,
        };
        let geometry = modal_geometry(area(60, 20), &exact_fit);
        assert_eq!(geometry.body_inner.width, 54);
        assert_eq!(geometry.body_inner.height, 10);
        let exact_metrics = review_metrics(&exact_fit, geometry);
        assert_eq!(exact_metrics.total_visual_lines, 10);
        assert_eq!(exact_metrics.max_scroll, 0);
        assert!(exact_metrics.safe_scroll);

        let mut overflow = exact_fit;
        overflow.body.push("line 11".to_owned());
        let overflow_metrics = review_metrics(&overflow, modal_geometry(area(60, 20), &overflow));
        assert_eq!(overflow_metrics.total_visual_lines, 11);
        assert_eq!(overflow_metrics.max_scroll, 1);
    }

    #[test]
    fn review_metrics_fail_closed_for_zero_body_and_u16_scroll_overflow() {
        let zero_body = OverlayDocument {
            title: "TEST REVIEW",
            identity: vec!["identity".to_owned()],
            body: vec!["must be reviewed".to_owned()],
            approvable: true,
        };
        let zero_geometry = modal_geometry(area(60, 8), &zero_body);
        assert_eq!(zero_geometry.body_inner.height, 0);
        let zero_metrics = review_metrics(&zero_body, zero_geometry);
        assert!(!zero_metrics.safe_scroll);

        let oversized = OverlayDocument {
            title: "TEST REVIEW",
            identity: vec!["identity".to_owned()],
            body: (0..=usize::from(u16::MAX))
                .map(|line| format!("line {line}"))
                .collect(),
            approvable: true,
        };
        let oversized_metrics =
            review_metrics(&oversized, modal_geometry(area(60, 20), &oversized));
        assert!(oversized_metrics.total_visual_lines > usize::from(u16::MAX));
        assert!(!oversized_metrics.safe_scroll);
    }

    #[test]
    fn long_plan_requires_review_to_end_at_every_supported_modal_size() {
        let snapshot = long_planning_snapshot();
        for review_area in [area(60, 20), area(80, 24), area(110, 30)] {
            let mut state = WorkspaceState::default();
            open_approval(&mut state, &snapshot, review_area);
            assert!(!state.confirmation_ready(&snapshot, review_area));
            assert!(matches!(
                state.handle_key(key(KeyCode::Char('y')), &snapshot, review_area),
                UiEffect::Feedback(_)
            ));
            assert!(state.overlay().is_some());

            assert_eq!(
                state.handle_key(key(KeyCode::PageDown), &snapshot, review_area),
                UiEffect::Redraw
            );
            assert!(!state.confirmation_ready(&snapshot, review_area));
            assert_eq!(
                state.handle_key(key(KeyCode::End), &snapshot, review_area),
                UiEffect::Redraw
            );
            assert!(state.confirmation_ready(&snapshot, review_area));
            assert_eq!(
                state.handle_key(key(KeyCode::Char('y')), &snapshot, review_area),
                expected_dispatch(WorkspaceAction::ApproveGraph {
                    revision_id: "revision-01".to_owned(),
                    proposal_hash: "a".repeat(64),
                    approved_by: "local-tui".to_owned(),
                })
            );
        }
    }

    #[test]
    fn resize_width_height_and_reflow_relock_a_reviewed_plan() {
        let snapshot = long_planning_snapshot();
        let original = area(110, 30);
        let mut state = WorkspaceState::default();
        open_approval(&mut state, &snapshot, original);
        state.handle_key(key(KeyCode::End), &snapshot, original);
        assert!(state.confirmation_ready(&snapshot, original));

        for changed_area in [area(60, 30), area(110, 24)] {
            assert!(!state.confirmation_ready(&snapshot, changed_area));
            assert!(matches!(
                state.handle_key(key(KeyCode::Char('y')), &snapshot, changed_area),
                UiEffect::Feedback(_)
            ));
            assert!(!state.confirmation_ready(&snapshot, changed_area));
            state.handle_key(key(KeyCode::End), &snapshot, changed_area);
            assert!(state.confirmation_ready(&snapshot, changed_area));
        }
    }

    #[test]
    fn reconciled_a_b_a_resize_persistently_invalidates_review_without_query_mutation() {
        let snapshot = long_planning_snapshot();
        let area_a = area(110, 30);
        let area_b = area(60, 20);
        let mut state = WorkspaceState::default();
        open_approval(&mut state, &snapshot, area_a);
        state.handle_key(key(KeyCode::End), &snapshot, area_a);
        assert!(state.confirmation_ready(&snapshot, area_a));

        assert!(!state.confirmation_ready(&snapshot, area_b));
        assert!(
            state.confirmation_ready(&snapshot, area_a),
            "read-only readiness queries must not mutate the review latch"
        );

        state.reconcile_layout(area_b);
        state.reconcile_layout(area_a);
        assert!(!state.confirmation_ready(&snapshot, area_a));
        assert!(matches!(
            state.handle_key(key(KeyCode::Char('y')), &snapshot, area_a),
            UiEffect::Feedback(_)
        ));
        state.handle_key(key(KeyCode::End), &snapshot, area_a);
        assert!(state.confirmation_ready(&snapshot, area_a));
    }

    #[test]
    fn changed_content_with_same_plan_identity_relocks_without_comma_collisions() {
        let snapshot = long_planning_snapshot();
        let review_area = area(80, 24);
        let mut state = WorkspaceState::default();
        open_approval(&mut state, &snapshot, review_area);
        state.handle_key(key(KeyCode::End), &snapshot, review_area);
        assert!(state.confirmation_ready(&snapshot, review_area));

        let mut changed = snapshot.clone();
        let Some(plan) = changed.plan_approval.as_mut() else {
            return;
        };
        plan.in_scope = vec!["alpha".to_owned(), "beta, gamma".to_owned()];
        plan.nodes[0].repository_wide_write_scope = !plan.nodes[0].repository_wide_write_scope;
        plan.nodes.reverse();
        assert!(!state.confirmation_ready(&changed, review_area));
        assert!(matches!(
            state.handle_key(key(KeyCode::Char('y')), &changed, review_area),
            UiEffect::Feedback(_)
        ));
        assert!(!state.confirmation_ready(&changed, review_area));
        state.handle_key(key(KeyCode::End), &changed, review_area);
        assert!(state.confirmation_ready(&changed, review_area));
    }

    #[test]
    fn clamped_scroll_after_shorter_document_change_does_not_auto_ready() {
        let snapshot = long_planning_snapshot();
        let review_area = area(60, 20);
        let mut state = WorkspaceState::default();
        open_approval(&mut state, &snapshot, review_area);
        state.handle_key(key(KeyCode::End), &snapshot, review_area);
        assert!(state.confirmation_ready(&snapshot, review_area));

        let mut shorter = snapshot.clone();
        let Some(plan) = shorter.plan_approval.as_mut() else {
            return;
        };
        plan.nodes.truncate(2);
        plan.objective = "shorter but still changed".to_owned();
        assert!(matches!(
            state.handle_key(key(KeyCode::Char('y')), &shorter, review_area),
            UiEffect::Feedback(_)
        ));
        assert!(!state.confirmation_ready(&shorter, review_area));
    }

    #[test]
    fn first_navigation_after_document_change_only_invalidates_the_old_review() {
        let snapshot = long_planning_snapshot();
        let review_area = area(60, 20);
        let mut changed = snapshot.clone();
        let Some(plan) = changed.plan_approval.as_mut() else {
            return;
        };
        plan.nodes.truncate(2);
        plan.objective = "changed authoritative objective".to_owned();

        let first_events = [
            KeyEvent::new_with_kind(KeyCode::End, KeyModifiers::NONE, KeyEventKind::Press),
            KeyEvent::new_with_kind(KeyCode::End, KeyModifiers::NONE, KeyEventKind::Repeat),
            KeyEvent::new_with_kind(KeyCode::Down, KeyModifiers::NONE, KeyEventKind::Repeat),
            KeyEvent::new_with_kind(KeyCode::PageDown, KeyModifiers::NONE, KeyEventKind::Repeat),
        ];
        for first_event in first_events {
            let mut state = WorkspaceState::default();
            open_approval(&mut state, &snapshot, review_area);
            state.handle_key(key(KeyCode::End), &snapshot, review_area);
            assert!(state.confirmation_ready(&snapshot, review_area));

            assert_eq!(
                state.handle_key(first_event, &changed, review_area),
                UiEffect::Redraw
            );
            assert!(!state.confirmation_ready(&changed, review_area));
            let mut premature_confirmation = state.clone();
            assert!(matches!(
                premature_confirmation.handle_key(key(KeyCode::Char('y')), &changed, review_area),
                UiEffect::Feedback(_)
            ));

            state.handle_key(key(KeyCode::End), &changed, review_area);
            assert!(state.confirmation_ready(&changed, review_area));
        }
    }

    #[test]
    fn end_then_up_retains_readiness_only_for_the_unchanged_key() {
        let snapshot = long_planning_snapshot();
        let review_area = area(80, 24);
        let mut state = WorkspaceState::default();
        open_approval(&mut state, &snapshot, review_area);
        state.handle_key(key(KeyCode::End), &snapshot, review_area);
        assert!(state.confirmation_ready(&snapshot, review_area));
        state.handle_key(key(KeyCode::Up), &snapshot, review_area);
        assert!(state.confirmation_ready(&snapshot, review_area));
    }

    #[test]
    fn zero_height_review_body_never_approves() {
        let snapshot = long_planning_snapshot();
        let review_area = area(60, 8);
        let mut state = WorkspaceState::default();
        open_approval(&mut state, &snapshot, review_area);
        state.handle_key(key(KeyCode::End), &snapshot, review_area);
        assert!(!state.confirmation_ready(&snapshot, review_area));
        assert!(matches!(
            state.handle_key(key(KeyCode::Char('y')), &snapshot, review_area),
            UiEffect::Feedback(_)
        ));
    }

    #[test]
    fn plan_identity_change_or_disappearance_closes_the_stale_card() {
        let snapshot = long_planning_snapshot();
        let review_area = area(80, 24);
        for changed in [
            {
                let mut changed = snapshot.clone();
                changed.plan_approval = None;
                changed
            },
            {
                let mut changed = snapshot.clone();
                if let Some(plan) = changed.plan_approval.as_mut() {
                    plan.proposal_hash = "f".repeat(64);
                }
                changed
            },
        ] {
            let mut state = WorkspaceState::default();
            open_approval(&mut state, &snapshot, review_area);
            state.reconcile_snapshot(&changed);
            assert!(state.overlay().is_none());
        }
    }

    #[test]
    fn blocked_integration_is_reviewable_but_never_approvable() {
        let snapshot = integration_snapshot(false, true);
        let review_area = area(80, 24);
        let mut state = WorkspaceState::default();
        open_approval(&mut state, &snapshot, review_area);
        assert!(matches!(
            state.overlay(),
            Some(Overlay::IntegrationApprovalConfirmation { .. })
        ));
        state.handle_key(key(KeyCode::End), &snapshot, review_area);
        assert!(!state.confirmation_ready(&snapshot, review_area));
        assert!(matches!(
            state.handle_key(key(KeyCode::Char('y')), &snapshot, review_area),
            UiEffect::Feedback(_)
        ));
        assert!(state.overlay().is_some());
    }

    #[test]
    fn integration_source_or_boolean_change_with_same_hash_relocks() {
        let snapshot = integration_snapshot(true, false);
        let review_area = area(80, 24);
        let mut state = WorkspaceState::default();
        open_approval(&mut state, &snapshot, review_area);
        state.handle_key(key(KeyCode::End), &snapshot, review_area);
        assert!(state.confirmation_ready(&snapshot, review_area));

        let mut changed = snapshot.clone();
        let Some(card) = changed.integration_approval.as_mut() else {
            return;
        };
        card.sources[0].changed_files.reverse();
        card.sources.reverse();
        card.resolution_available = true;
        assert!(!state.confirmation_ready(&changed, review_area));
        assert!(matches!(
            state.handle_key(key(KeyCode::Char('y')), &changed, review_area),
            UiEffect::Feedback(_)
        ));
    }

    #[test]
    fn approval_requires_unmodified_press_y_and_fresh_writable_card() {
        let snapshot = long_planning_snapshot();
        let review_area = area(80, 24);
        let invalid_events = [
            KeyEvent::new_with_kind(KeyCode::Char('y'), KeyModifiers::NONE, KeyEventKind::Repeat),
            KeyEvent::new_with_kind(
                KeyCode::Char('y'),
                KeyModifiers::NONE,
                KeyEventKind::Release,
            ),
            KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::ALT),
        ];
        for event in invalid_events {
            let mut state = WorkspaceState::default();
            open_approval(&mut state, &snapshot, review_area);
            state.handle_key(key(KeyCode::End), &snapshot, review_area);
            assert_eq!(
                state.handle_key(event, &snapshot, review_area),
                UiEffect::None
            );
            assert!(state.overlay().is_some());
        }

        let mut read_only = snapshot.clone();
        read_only.read_only_reason = Some("refresh failed".to_owned());
        let mut state = WorkspaceState::default();
        open_approval(&mut state, &snapshot, review_area);
        state.handle_key(key(KeyCode::End), &snapshot, review_area);
        assert!(!state.confirmation_ready(&read_only, review_area));
        assert!(matches!(
            state.handle_key(key(KeyCode::Char('y')), &read_only, review_area),
            UiEffect::Feedback(_)
        ));
    }

    #[test]
    fn cancel_confirmation_captures_exact_task_across_reorder_and_selection_change() {
        let mut snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-02".to_owned()));
        state.set_composer("/cancel");
        assert_eq!(
            state.handle_key(key(KeyCode::Enter), &snapshot, area(80, 24)),
            UiEffect::Redraw
        );
        assert_eq!(
            state.overlay(),
            Some(&Overlay::CancelConfirmation {
                task_id: "task-02".to_owned(),
            })
        );
        assert_eq!(state.composer(), "/cancel");

        snapshot.tasks.reverse();
        state.select_task(Some("task-03".to_owned()));
        assert_eq!(
            state.handle_key(key(KeyCode::Char('y')), &snapshot, area(80, 24)),
            expected_dispatch(WorkspaceAction::RequestTaskControl {
                task_id: "task-02".to_owned(),
                intent: TaskControlIntent::Cancel,
            })
        );
        assert_eq!(state.composer(), "/cancel");
    }

    #[test]
    fn cancel_rejection_preserves_command_and_never_retargets_or_accepts_modified_y() {
        let snapshot = snapshot();
        let invalid_events = [
            KeyEvent::new_with_kind(KeyCode::Char('y'), KeyModifiers::NONE, KeyEventKind::Repeat),
            KeyEvent::new_with_kind(
                KeyCode::Char('y'),
                KeyModifiers::NONE,
                KeyEventKind::Release,
            ),
            KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::ALT),
        ];
        for event in invalid_events {
            let mut state = WorkspaceState::default();
            state.select_task(Some("task-02".to_owned()));
            state.set_composer("/cancel");
            state.handle_key(key(KeyCode::Enter), &snapshot, area(80, 24));
            assert_eq!(
                state.handle_key(event, &snapshot, area(80, 24)),
                UiEffect::None
            );
            assert_eq!(state.composer(), "/cancel");
        }

        for unavailable in [
            {
                let mut missing = snapshot.clone();
                missing.tasks.retain(|task| task.task_id != "task-02");
                missing
            },
            {
                let mut read_only = snapshot.clone();
                read_only.read_only_reason = Some("refresh failed".to_owned());
                read_only
            },
        ] {
            let mut state = WorkspaceState::default();
            state.select_task(Some("task-02".to_owned()));
            state.set_composer("/cancel");
            state.handle_key(key(KeyCode::Enter), &snapshot, area(80, 24));
            assert!(matches!(
                state.handle_key(key(KeyCode::Char('y')), &unavailable, area(80, 24)),
                UiEffect::Feedback(_)
            ));
            assert_eq!(state.composer(), "/cancel");
        }
    }

    #[test]
    fn cancel_requires_the_full_captured_identity_and_action_to_be_visible() {
        for task_id in [
            "123e4567-e89b-12d3-a456-426614174000".to_owned(),
            format!("task-{}", "long-identity-".repeat(10)),
        ] {
            let mut snapshot = snapshot();
            snapshot.tasks[0].task_id.clone_from(&task_id);
            let mut state = WorkspaceState::default();
            state.select_task(Some(task_id.clone()));
            state.set_composer("/cancel");
            assert_eq!(
                state.handle_key(key(KeyCode::Enter), &snapshot, area(80, 24)),
                UiEffect::Redraw
            );

            assert!(matches!(
                state.handle_key(key(KeyCode::Char('y')), &snapshot, area(60, 8)),
                UiEffect::Feedback(_)
            ));
            assert!(state.overlay().is_some());
            assert_eq!(state.composer(), "/cancel");

            assert!(matches!(
                state.handle_key(key(KeyCode::Char('y')), &snapshot, Rect::default()),
                UiEffect::Feedback(_)
            ));
            assert!(state.overlay().is_some());
        }
    }

    #[test]
    fn cancel_readiness_matches_the_global_interactive_layout_thresholds() {
        let snapshot = snapshot();
        for blocked_area in [area(59, 24), area(60, 7)] {
            let mut state = WorkspaceState::default();
            state.select_task(Some("task-02".to_owned()));
            state.set_composer("/cancel");
            assert_eq!(
                state.handle_key(key(KeyCode::Enter), &snapshot, area(80, 24)),
                UiEffect::Redraw
            );

            assert!(!state.cancel_confirmation_ready(&snapshot, blocked_area));
            assert!(matches!(
                state.handle_key(key(KeyCode::Char('y')), &snapshot, blocked_area),
                UiEffect::Feedback(_)
            ));
            assert!(state.overlay().is_some());
            assert_eq!(state.composer(), "/cancel");
        }

        for ready_area in [area(60, 20), area(80, 24)] {
            let mut state = WorkspaceState::default();
            state.select_task(Some("task-02".to_owned()));
            state.set_composer("/cancel");
            state.handle_key(key(KeyCode::Enter), &snapshot, area(80, 24));
            assert!(state.cancel_confirmation_ready(&snapshot, ready_area));
            assert_eq!(
                state.handle_key(key(KeyCode::Char('y')), &snapshot, ready_area),
                expected_dispatch(WorkspaceAction::RequestTaskControl {
                    task_id: "task-02".to_owned(),
                    intent: TaskControlIntent::Cancel,
                })
            );
        }
    }

    #[test]
    fn too_small_cancel_n_and_escape_close_only_the_modal_and_preserve_the_draft() {
        let snapshot = snapshot();
        for blocked_area in [area(59, 24), area(60, 7)] {
            for close_code in [KeyCode::Char('n'), KeyCode::Esc] {
                let mut state = WorkspaceState::default();
                state.select_task(Some("task-02".to_owned()));
                state.set_composer("/cancel");
                assert_eq!(
                    state.handle_key(key(KeyCode::Enter), &snapshot, area(80, 24)),
                    UiEffect::Redraw
                );

                assert_eq!(
                    state.handle_key(key(close_code), &snapshot, blocked_area),
                    UiEffect::Redraw
                );
                assert_eq!(state.overlay(), None);
                assert_eq!(state.composer(), "/cancel");
            }
        }
    }

    #[test]
    fn too_small_cancel_modified_or_non_press_close_keys_never_close_or_quit() {
        let snapshot = snapshot();
        let ignored_close_events = [
            KeyEvent::new_with_kind(KeyCode::Char('n'), KeyModifiers::NONE, KeyEventKind::Repeat),
            KeyEvent::new_with_kind(
                KeyCode::Char('n'),
                KeyModifiers::NONE,
                KeyEventKind::Release,
            ),
            KeyEvent::new(KeyCode::Char('N'), KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::ALT),
            KeyEvent::new_with_kind(KeyCode::Esc, KeyModifiers::NONE, KeyEventKind::Repeat),
            KeyEvent::new_with_kind(KeyCode::Esc, KeyModifiers::NONE, KeyEventKind::Release),
            KeyEvent::new(KeyCode::Esc, KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Esc, KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Esc, KeyModifiers::ALT),
        ];
        for blocked_area in [area(59, 24), area(60, 7)] {
            for ignored_event in ignored_close_events {
                let mut state = WorkspaceState::default();
                state.select_task(Some("task-02".to_owned()));
                state.set_composer("/cancel");
                state.handle_key(key(KeyCode::Enter), &snapshot, area(80, 24));

                assert!(!matches!(
                    state.handle_key(ignored_event, &snapshot, blocked_area),
                    UiEffect::Dispatch(_)
                ));
                assert_eq!(
                    state.overlay(),
                    Some(&Overlay::CancelConfirmation {
                        task_id: "task-02".to_owned(),
                    })
                );
                assert_eq!(state.composer(), "/cancel");
            }
        }
    }

    #[test]
    fn too_small_cancel_keeps_explicit_q_and_ctrl_c_quit_semantics() {
        let snapshot = snapshot();
        for blocked_area in [area(59, 24), area(60, 7)] {
            let mut q_state = WorkspaceState::default();
            q_state.select_task(Some("task-02".to_owned()));
            q_state.set_composer("/cancel");
            q_state.handle_key(key(KeyCode::Enter), &snapshot, area(80, 24));
            assert_eq!(
                q_state.handle_key(key(KeyCode::Char('q')), &snapshot, blocked_area),
                expected_dispatch(WorkspaceAction::Quit)
            );

            let mut ctrl_c_state = WorkspaceState::default();
            ctrl_c_state.select_task(Some("task-02".to_owned()));
            ctrl_c_state.set_composer("/cancel");
            ctrl_c_state.handle_key(key(KeyCode::Enter), &snapshot, area(80, 24));
            let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
            assert!(matches!(
                ctrl_c_state.handle_key(ctrl_c, &snapshot, blocked_area),
                UiEffect::Feedback(_)
            ));
            assert_eq!(ctrl_c_state.composer(), "/cancel");
            assert_eq!(
                ctrl_c_state.handle_key(ctrl_c, &snapshot, blocked_area),
                expected_dispatch(WorkspaceAction::Quit)
            );
        }
    }

    #[test]
    fn task_selection_never_retargets_composer() {
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-03".to_owned()));
        assert_eq!(state.selected_task(), Some("task-03"));
        assert_eq!(state.composer_target(), &ComposerTarget::Orchestrator);
    }

    #[test]
    fn target_changes_only_after_explicit_target_picker_selection() {
        let mut state = WorkspaceState::default();
        let snapshot = snapshot();
        assert_eq!(
            state.handle_key(
                KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
                &snapshot,
                area(110, 30),
            ),
            UiEffect::Redraw
        );
        assert_eq!(
            state.overlay(),
            Some(&Overlay::TargetPicker {
                selected_index: 0,
                selected_target: ComposerTarget::Orchestrator,
            })
        );
        state.handle_key(key(KeyCode::Char('3')), &snapshot, area(110, 30));
        assert_eq!(
            state.composer_target(),
            &ComposerTarget::Task("task-03".to_owned())
        );
    }

    #[test]
    fn mention_submission_does_not_mutate_persistent_target() {
        let mut state = WorkspaceState::default();
        let snapshot = snapshot();
        state.set_focus(FocusPane::Composer);
        state.set_composer("@task-03 fix tests");
        assert_eq!(
            state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30)),
            expected_dispatch(WorkspaceAction::SubmitMessage {
                target: ComposerTarget::Task("task-03".to_owned()),
                content: "fix tests".to_owned(),
            })
        );
        assert_eq!(state.composer_target(), &ComposerTarget::Orchestrator);
    }

    #[test]
    fn command_palette_accepts_text_until_enter() {
        let mut state = WorkspaceState::default();
        let snapshot = snapshot();
        assert_eq!(
            state.handle_key(key(KeyCode::Char('/')), &snapshot, area(110, 30)),
            UiEffect::Redraw
        );
        for character in "admin".chars() {
            assert_eq!(
                state.handle_key(key(KeyCode::Char(character)), &snapshot, area(110, 30)),
                UiEffect::Redraw
            );
        }
        assert_eq!(state.composer(), "/admin");
        assert_eq!(
            state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30)),
            expected_dispatch(WorkspaceAction::OpenAdministration {
                task_id: None,
                intent: AdministrationIntent::Dashboard,
            })
        );
    }

    #[test]
    fn administration_commands_capture_the_selected_task_and_distinct_intent() {
        let snapshot = snapshot();
        for (command, intent) in [
            ("/admin", AdministrationIntent::Dashboard),
            ("/handover", AdministrationIntent::Handover),
            ("/provider", AdministrationIntent::Provider),
        ] {
            let mut state = WorkspaceState::default();
            state.select_task(Some("task-02".to_owned()));
            state.set_composer(command);
            assert_eq!(
                state.handle_key(key(KeyCode::Enter), &snapshot, area(80, 24)),
                expected_dispatch(WorkspaceAction::OpenAdministration {
                    task_id: Some("task-02".to_owned()),
                    intent,
                }),
                "command {command} did not preserve its exact target and intent"
            );
        }
    }

    #[test]
    fn administration_commands_fail_closed_for_a_read_only_projection() {
        let mut read_only = snapshot();
        read_only.read_only_reason = Some("mutation outcome is uncertain".to_owned());
        for command in ["/admin", "/handover", "/provider"] {
            let mut state = WorkspaceState::default();
            state.select_task(Some("task-02".to_owned()));
            state.set_composer(command);
            assert_eq!(
                state.handle_key(key(KeyCode::Enter), &read_only, area(80, 24)),
                UiEffect::Feedback(ActionFeedback::info("mutation outcome is uncertain")),
                "{command} escaped the read-only workspace"
            );
            assert_eq!(state.composer(), command);
        }
    }

    #[test]
    fn administration_without_a_selection_keeps_the_target_empty() {
        let mut state = WorkspaceState::default();
        state.set_composer("/admin");
        assert_eq!(
            state.handle_key(key(KeyCode::Enter), &snapshot(), area(80, 24)),
            expected_dispatch(WorkspaceAction::OpenAdministration {
                task_id: None,
                intent: AdministrationIntent::Dashboard,
            })
        );
    }

    #[test]
    fn administration_submission_requires_an_unmodified_enter_press() {
        let snapshot = snapshot();
        for ignored in [
            KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT),
            KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat),
            KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Release),
        ] {
            let mut state = WorkspaceState::default();
            state.select_task(Some("task-02".to_owned()));
            state.set_composer("/admin");
            assert_eq!(
                state.handle_key(ignored, &snapshot, area(80, 24)),
                UiEffect::None
            );
            assert_eq!(state.composer(), "/admin");
        }
    }

    #[test]
    fn compact_mode_blocks_mutation_but_allows_quit() {
        let mut state = WorkspaceState::default();
        let snapshot = snapshot();
        state.set_focus(FocusPane::Composer);
        state.set_composer("run it");
        assert!(matches!(
            state.handle_key(key(KeyCode::Enter), &snapshot, area(59, 7)),
            UiEffect::Feedback(_)
        ));
        assert_eq!(
            state.handle_key(key(KeyCode::Char('q')), &snapshot, area(59, 7)),
            expected_dispatch(WorkspaceAction::Quit)
        );
    }

    #[test]
    fn command_palette_maps_current_controls_and_planning() {
        let mut state = WorkspaceState::default();
        let snapshot = snapshot();
        state.select_task(Some("task-02".to_owned()));
        state.set_focus(FocusPane::Composer);
        state.set_composer("/pause");
        assert_eq!(
            state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30)),
            expected_dispatch(WorkspaceAction::RequestTaskControl {
                task_id: "task-02".to_owned(),
                intent: TaskControlIntent::Pause,
            })
        );
        state.set_composer("/plan");
        assert_eq!(
            state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30)),
            UiEffect::Feedback(crate::chat::ActionFeedback::info(
                "send a session-level user goal before requesting a plan"
            ))
        );
    }

    #[test]
    fn plan_uses_newest_session_goal_and_approval_requires_exact_yes() {
        let snapshot = planning_snapshot();
        let mut state = WorkspaceState::default();
        state.set_focus(FocusPane::Composer);
        state.set_composer("/plan");
        assert_eq!(
            state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30)),
            expected_dispatch(WorkspaceAction::RequestPlan {
                goal_message_id: "new-goal".to_owned(),
            })
        );

        state.set_composer("/approve");
        assert_eq!(
            state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30)),
            UiEffect::Redraw
        );
        assert!(matches!(
            state.overlay(),
            Some(Overlay::ApprovalConfirmation {
                revision_id,
                proposal_hash,
                ..
            }) if revision_id == "revision-01" && proposal_hash == &"a".repeat(64)
        ));
        assert_eq!(
            state.handle_key(key(KeyCode::Char('x')), &snapshot, area(110, 30)),
            UiEffect::None
        );
        state.handle_key(key(KeyCode::End), &snapshot, area(110, 30));
        assert_eq!(
            state.handle_key(key(KeyCode::Char('y')), &snapshot, area(110, 30)),
            expected_dispatch(WorkspaceAction::ApproveGraph {
                revision_id: "revision-01".to_owned(),
                proposal_hash: "a".repeat(64),
                approved_by: "local-tui".to_owned(),
            })
        );
        assert_eq!(state.overlay(), None);
    }

    #[test]
    fn approval_cancels_and_stale_or_read_only_cards_fail_closed() {
        let snapshot = planning_snapshot();
        let mut state = WorkspaceState::default();
        state.set_focus(FocusPane::Composer);
        state.set_composer("/approve");
        state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30));
        assert_eq!(
            state.handle_key(key(KeyCode::Char('n')), &snapshot, area(110, 30)),
            UiEffect::Redraw
        );
        assert_eq!(state.overlay(), None);

        state.set_composer("/approve");
        state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30));
        let mut changed = snapshot.clone();
        if let Some(plan) = changed.plan_approval.as_mut() {
            plan.proposal_hash = "b".repeat(64);
        }
        state.reconcile_snapshot(&changed);
        assert_eq!(state.overlay(), None);
        assert!(
            state
                .feedback()
                .is_some_and(|feedback| feedback.message.contains("plan changed"))
        );

        let mut offline = snapshot.clone();
        offline.read_only_reason = Some("daemon offline".to_owned());
        state.set_composer("/approve");
        assert_eq!(
            state.handle_key(key(KeyCode::Enter), &offline, area(110, 30)),
            UiEffect::Redraw
        );
        state.handle_key(key(KeyCode::End), &offline, area(110, 30));
        assert!(!state.confirmation_ready(&offline, area(110, 30)));
        assert!(matches!(
            state.handle_key(key(KeyCode::Char('y')), &offline, area(110, 30)),
            UiEffect::Feedback(_)
        ));
        let mut invalid = snapshot;
        invalid.plan_approval = None;
        state.set_composer("/approve");
        assert!(matches!(
            state.handle_key(key(KeyCode::Enter), &invalid, area(110, 30)),
            UiEffect::Feedback(_)
        ));
    }

    #[test]
    fn integration_preview_approval_and_resolution_are_explicit() {
        let mut snapshot = snapshot();
        snapshot.daemon = DaemonConnectivity::Online;
        snapshot.integration_approval = Some(IntegrationApprovalCard {
            batch_id: "batch-01".to_owned(),
            preview_hash: "c".repeat(64),
            base_revision: "d".repeat(40),
            destination: ".colay/integration/batch-01".to_owned(),
            sources: vec![IntegrationSourceSummary {
                task_id: "task-01".to_owned(),
                checkpoint_id: "checkpoint-01".to_owned(),
                verification_id: "verification-01".to_owned(),
                diff_sha256: "e".repeat(64),
                changed_files: vec!["src/lib.rs".to_owned()],
            }],
            blockers: Vec::new(),
            approvable: true,
            resolution_available: false,
        });
        let mut state = WorkspaceState::default();
        state.set_focus(FocusPane::Composer);

        state.set_composer("/integrate");
        assert_eq!(
            state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30)),
            expected_dispatch(WorkspaceAction::RequestIntegration)
        );
        state.set_composer("/approve");
        assert_eq!(
            state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30)),
            UiEffect::Redraw
        );
        assert!(matches!(
            state.overlay(),
            Some(Overlay::IntegrationApprovalConfirmation {
                batch_id,
                preview_hash,
                ..
            }) if batch_id == "batch-01" && preview_hash == &"c".repeat(64)
        ));
        state.handle_key(key(KeyCode::End), &snapshot, area(110, 30));
        assert_eq!(
            state.handle_key(key(KeyCode::Char('y')), &snapshot, area(110, 30)),
            expected_dispatch(WorkspaceAction::ApproveIntegration {
                batch_id: "batch-01".to_owned(),
                preview_hash: "c".repeat(64),
                approved_by: "local-tui".to_owned(),
            })
        );

        if let Some(card) = snapshot.integration_approval.as_mut() {
            card.blockers = vec!["path overlap: src/lib.rs".to_owned()];
            card.approvable = false;
            card.resolution_available = true;
        }
        state.set_composer("/resolve");
        assert_eq!(
            state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30)),
            expected_dispatch(WorkspaceAction::CreateResolutionTask {
                batch_id: "batch-01".to_owned(),
            })
        );
    }

    #[test]
    fn focus_and_overlay_bindings_follow_workspace_contract() {
        let mut state = WorkspaceState::default();
        let snapshot = snapshot();
        state.handle_key(key(KeyCode::Tab), &snapshot, area(110, 30));
        assert_eq!(state.focus(), FocusPane::Tasks);
        state.handle_key(
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
            &snapshot,
            area(110, 30),
        );
        assert_eq!(
            state.overlay(),
            Some(&Overlay::TaskSwitcher {
                selected_index: Some(0),
                selected_task_id: Some("task-01".to_owned()),
            })
        );
        state.handle_key(key(KeyCode::Esc), &snapshot, area(110, 30));
        assert_eq!(state.overlay(), None);
    }

    #[test]
    fn focus_ring_tracks_visible_panes_at_every_width_boundary() {
        let snapshot = snapshot();
        for (width, expected_effect, expected_focus) in [
            (
                59,
                UiEffect::Feedback(crate::chat::ActionFeedback::info(
                    "terminal is 59x24; width is below the interactive minimum 60x8",
                )),
                FocusPane::Conversation,
            ),
            (60, UiEffect::Redraw, FocusPane::Inspector),
            (79, UiEffect::Redraw, FocusPane::Inspector),
            (80, UiEffect::Redraw, FocusPane::Composer),
            (109, UiEffect::Redraw, FocusPane::Composer),
            (110, UiEffect::Redraw, FocusPane::Inspector),
        ] {
            let mut state = WorkspaceState::default();
            state.set_focus(FocusPane::Conversation);
            assert_eq!(
                state.handle_key(key(KeyCode::Tab), &snapshot, area(width, 24)),
                expected_effect,
                "unexpected effect at width {width}",
            );
            assert_eq!(
                state.focus(),
                expected_focus,
                "focus pointed at a hidden pane at width {width}",
            );
        }
    }

    #[test]
    fn task_switcher_previews_without_committing_until_enter() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-01".to_owned()));
        state.reconcile_snapshot(&snapshot);

        state.handle_key(
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
            &snapshot,
            area(110, 30),
        );
        state.handle_key(key(KeyCode::Down), &snapshot, area(110, 30));
        assert_eq!(state.selected_task(), Some("task-01"));
        state.handle_key(key(KeyCode::Esc), &snapshot, area(110, 30));
        assert_eq!(state.selected_task(), Some("task-01"));

        state.handle_key(
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
            &snapshot,
            area(110, 30),
        );
        state.handle_key(key(KeyCode::Down), &snapshot, area(110, 30));
        state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30));
        assert_eq!(state.selected_task(), Some("task-02"));
    }

    #[test]
    fn task_navigation_emits_an_exact_selection_persistence_effect() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-01".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_focus(FocusPane::Tasks);

        assert_eq!(
            state.handle_key(key(KeyCode::Down), &snapshot, area(110, 30)),
            UiEffect::PersistSelection(PreparedSelection {
                task_id: Some("task-02".to_owned()),
                clear_composer_on_success: false,
            })
        );
        assert_eq!(state.selected_task(), Some("task-02"));

        assert_eq!(
            state.handle_key(key(KeyCode::Up), &snapshot, area(110, 30)),
            UiEffect::PersistSelection(PreparedSelection {
                task_id: Some("task-01".to_owned()),
                clear_composer_on_success: false,
            })
        );

        let mut empty = snapshot.clone();
        empty.tasks.clear();
        assert_eq!(
            state.handle_key(key(KeyCode::Up), &empty, area(110, 30)),
            UiEffect::PersistSelection(PreparedSelection {
                task_id: None,
                clear_composer_on_success: false,
            })
        );
        assert_eq!(state.selected_task(), None);

        let mut switcher = WorkspaceState::default();
        switcher.select_task(Some("task-01".to_owned()));
        switcher.reconcile_snapshot(&snapshot);
        switcher.handle_key(
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
            &snapshot,
            area(110, 30),
        );
        switcher.handle_key(key(KeyCode::Down), &snapshot, area(110, 30));
        assert_eq!(
            switcher.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30)),
            UiEffect::PersistSelection(PreparedSelection {
                task_id: Some("task-02".to_owned()),
                clear_composer_on_success: false,
            })
        );
    }

    #[test]
    fn tasks_command_keeps_its_draft_until_selection_persistence_succeeds() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-01".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_composer("/tasks");

        state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30));
        state.handle_key(key(KeyCode::Down), &snapshot, area(110, 30));
        let composer_checkpoint = state.composer_checkpoint();

        assert_eq!(
            state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30)),
            UiEffect::PersistSelection(PreparedSelection {
                task_id: Some("task-02".to_owned()),
                clear_composer_on_success: true,
            })
        );
        assert_eq!(state.composer(), "/tasks");
        assert!(state.clear_composer_if_matches(&composer_checkpoint));
        assert_eq!(state.composer(), "");
    }

    #[test]
    fn selection_restore_never_overwrites_newer_composer_or_target_edits() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-01".to_owned()));
        state.reconcile_snapshot(&snapshot);
        let selection_checkpoint = state.selection_checkpoint();
        state.select_task(Some("task-02".to_owned()));
        state.set_composer("a\u{0301} draft");
        state.composer.move_left();
        state.composer_target = ComposerTarget::AllRunning;

        state.restore_selection(selection_checkpoint);

        assert_eq!(state.selected_task(), Some("task-01"));
        assert_eq!(state.composer(), "a\u{0301} draft");
        assert_ne!(state.composer.cursor_byte(), state.composer().len());
        assert_eq!(state.composer_target(), &ComposerTarget::AllRunning);
    }

    #[test]
    fn composer_clear_requires_the_exact_buffer_cursor_and_target_checkpoint() {
        let mut state = WorkspaceState::default();
        state.set_composer("a\u{0301} draft");
        let checkpoint = state.composer_checkpoint();
        state.composer.move_left();
        assert!(!state.clear_composer_if_matches(&checkpoint));
        assert_eq!(state.composer(), "a\u{0301} draft");

        let checkpoint = state.composer_checkpoint();
        state.set_composer("newer draft");
        assert!(!state.clear_composer_if_matches(&checkpoint));
        assert_eq!(state.composer(), "newer draft");

        let checkpoint = state.composer_checkpoint();
        state.composer_target = ComposerTarget::AllRunning;
        assert!(!state.clear_composer_if_matches(&checkpoint));
        assert_eq!(state.composer(), "newer draft");

        let checkpoint = state.composer_checkpoint();
        assert!(state.clear_composer_if_matches(&checkpoint));
        assert_eq!(state.composer(), "");
    }

    #[test]
    fn tasks_command_keeps_its_draft_after_switcher_commit_until_runtime_persists_it() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-01".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_composer("/tasks");

        assert_eq!(
            state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30)),
            UiEffect::Redraw
        );
        assert_eq!(state.composer(), "/tasks");

        state.handle_key(key(KeyCode::Down), &snapshot, area(110, 30));
        state.handle_key(key(KeyCode::Esc), &snapshot, area(110, 30));
        assert_eq!(state.composer(), "/tasks");
        assert_eq!(state.selected_task(), Some("task-01"));

        state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30));
        state.handle_key(key(KeyCode::Down), &snapshot, area(110, 30));
        assert_eq!(
            state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30)),
            UiEffect::PersistSelection(PreparedSelection {
                task_id: Some("task-02".to_owned()),
                clear_composer_on_success: true,
            })
        );
        assert_eq!(state.selected_task(), Some("task-02"));
        assert_eq!(state.composer(), "/tasks");
    }

    #[test]
    fn shortcut_task_switcher_commit_preserves_an_unrelated_draft() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-01".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_composer("unsent user draft");

        state.handle_key(
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
            &snapshot,
            area(110, 30),
        );
        state.handle_key(key(KeyCode::Down), &snapshot, area(110, 30));
        state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30));

        assert_eq!(state.selected_task(), Some("task-02"));
        assert_eq!(state.composer(), "unsent user draft");
    }

    #[test]
    fn tasks_command_without_a_resolvable_selection_preserves_the_draft() {
        let mut empty = snapshot();
        empty.tasks.clear();
        empty.inspector = None;
        let mut state = WorkspaceState::default();
        state.set_composer("/tasks");

        state.handle_key(key(KeyCode::Enter), &empty, area(110, 30));
        assert!(matches!(
            state.overlay(),
            Some(Overlay::TaskSwitcher { .. })
        ));
        assert!(matches!(
            state.handle_key(key(KeyCode::Enter), &empty, area(110, 30)),
            UiEffect::Feedback(_)
        ));
        assert_eq!(state.composer(), "/tasks");
        assert!(matches!(
            state.overlay(),
            Some(Overlay::TaskSwitcher { .. })
        ));

        state.handle_key(key(KeyCode::Esc), &empty, area(110, 30));
        assert_eq!(state.composer(), "/tasks");
        assert_eq!(state.overlay(), None);
    }

    #[test]
    fn tasks_command_preserves_the_draft_when_its_preview_disappears() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-02".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_composer("/tasks");
        state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30));
        state.handle_key(key(KeyCode::Up), &snapshot, area(110, 30));

        let mut without_preview = snapshot.clone();
        without_preview.tasks.remove(0);
        state.reconcile_snapshot(&without_preview);
        assert!(matches!(
            state.handle_key(key(KeyCode::Enter), &without_preview, area(110, 30)),
            UiEffect::Feedback(_)
        ));
        assert_eq!(state.selected_task(), Some("task-02"));
        assert_eq!(state.composer(), "/tasks");
        assert!(matches!(
            state.overlay(),
            Some(Overlay::TaskSwitcher { .. })
        ));
    }

    #[test]
    fn reconciliation_feedback_disarms_a_hidden_dirty_draft_quit_latch() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-02".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_composer("/tasks");
        state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30));
        state.handle_key(key(KeyCode::Up), &snapshot, area(110, 30));
        let first_warning = arm_dirty_draft_quit(&mut state, &snapshot, area(110, 30));

        let mut without_preview = snapshot.clone();
        without_preview.tasks.remove(0);
        state.reconcile_snapshot(&without_preview);
        assert_ne!(state.feedback(), Some(&first_warning));

        assert_eq!(
            state.handle_key(
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                &without_preview,
                area(110, 30),
            ),
            UiEffect::Feedback(first_warning.clone())
        );
        state.set_feedback(first_warning);
        assert_eq!(
            state.handle_key(
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                &without_preview,
                area(110, 30),
            ),
            expected_dispatch(WorkspaceAction::Quit)
        );
    }

    #[test]
    fn modified_picker_commits_leave_preview_and_authority_unchanged() {
        let snapshot = snapshot();
        for modified_commit in [
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::ALT),
            KeyEvent::new(KeyCode::Char('1'), KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL),
        ] {
            let mut state = WorkspaceState::default();
            state.handle_key(
                KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
                &snapshot,
                area(110, 30),
            );
            state.handle_key(key(KeyCode::Down), &snapshot, area(110, 30));
            state.handle_key(key(KeyCode::Down), &snapshot, area(110, 30));
            let overlay_before = state.overlay().cloned();
            let target_before = state.composer_target().clone();

            assert_eq!(
                state.handle_key(modified_commit, &snapshot, area(110, 30)),
                UiEffect::None,
                "modified target-picker commit {modified_commit:?} was handled"
            );
            assert_eq!(state.overlay(), overlay_before.as_ref());
            assert_eq!(state.composer_target(), &target_before);
        }
    }

    #[test]
    fn modified_task_switcher_enter_keeps_preview_without_committing_selection() {
        let snapshot = snapshot();
        let mut switcher = WorkspaceState::default();
        switcher.select_task(Some("task-01".to_owned()));
        switcher.reconcile_snapshot(&snapshot);
        switcher.handle_key(
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
            &snapshot,
            area(110, 30),
        );
        switcher.handle_key(key(KeyCode::Down), &snapshot, area(110, 30));
        let overlay_before = switcher.overlay().cloned();

        assert_eq!(
            switcher.handle_key(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT),
                &snapshot,
                area(110, 30),
            ),
            UiEffect::None
        );
        assert_eq!(switcher.overlay(), overlay_before.as_ref());
        assert_eq!(switcher.selected_task(), Some("task-01"));
    }

    #[test]
    fn target_picker_reaches_task_one_hundred_with_end_and_enter() {
        let mut snapshot = snapshot();
        snapshot.tasks = (1..=100)
            .map(|number| TaskSummary {
                task_id: format!("task-{number:03}"),
                title: format!("Task {number}"),
                state: "running".to_owned(),
                state_symbol: "*".to_owned(),
                dependency_status: "ready".to_owned(),
                needs_attention: false,
                primary_control: Some(TaskPrimaryControl::Pause),
            })
            .collect();
        let mut state = WorkspaceState::default();
        state.handle_key(
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
            &snapshot,
            area(80, 24),
        );
        state.handle_key(key(KeyCode::End), &snapshot, area(80, 24));
        state.handle_key(key(KeyCode::Enter), &snapshot, area(80, 24));
        assert_eq!(
            state.composer_target(),
            &ComposerTarget::Task("task-100".to_owned())
        );
    }

    #[test]
    fn enter_on_a_medium_task_opens_the_inspector_overlay() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-01".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_focus(FocusPane::Tasks);

        assert_eq!(
            state.handle_key(key(KeyCode::Enter), &snapshot, area(80, 24)),
            UiEffect::Redraw
        );
        assert_eq!(
            state.overlay(),
            Some(&Overlay::Inspector {
                task_id: "task-01".to_owned()
            })
        );
    }

    #[test]
    fn resizing_a_focused_wide_inspector_opens_the_medium_overlay() {
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-03".to_owned()));
        state.set_focus(FocusPane::Inspector);

        state.reconcile_layout(area(80, 24));

        assert_eq!(state.focus(), FocusPane::Tasks);
        assert_eq!(
            state.overlay(),
            Some(&Overlay::Inspector {
                task_id: "task-03".to_owned()
            })
        );
    }

    #[test]
    fn ctrl_space_uses_the_selected_tasks_typed_primary_control() {
        let mut snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-01".to_owned()));
        state.reconcile_snapshot(&snapshot);
        let ctrl_space = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::CONTROL);

        snapshot.tasks[0].primary_control = Some(TaskPrimaryControl::Resume);
        assert_eq!(
            state.handle_key(ctrl_space, &snapshot, area(80, 24)),
            super::dispatch(
                WorkspaceAction::RequestTaskControl {
                    task_id: "task-01".to_owned(),
                    intent: TaskControlIntent::Resume,
                },
                false,
            )
        );

        snapshot.tasks[0].primary_control = Some(TaskPrimaryControl::Pause);
        assert_eq!(
            state.handle_key(ctrl_space, &snapshot, area(80, 24)),
            super::dispatch(
                WorkspaceAction::RequestTaskControl {
                    task_id: "task-01".to_owned(),
                    intent: TaskControlIntent::Pause,
                },
                false,
            )
        );
    }

    #[test]
    fn task_switcher_preview_stays_bound_to_task_identity_after_reorder() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-02".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.handle_key(
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
            &snapshot,
            area(110, 30),
        );
        state.handle_key(key(KeyCode::Up), &snapshot, area(110, 30));

        let mut reordered = snapshot.clone();
        reordered.tasks.swap(0, 1);
        state.reconcile_snapshot(&reordered);
        state.handle_key(key(KeyCode::Enter), &reordered, area(110, 30));

        assert_eq!(state.selected_task(), Some("task-01"));
    }

    #[test]
    fn target_picker_preview_stays_bound_to_task_identity_after_reorder() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.handle_key(
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
            &snapshot,
            area(110, 30),
        );
        state.handle_key(key(KeyCode::Down), &snapshot, area(110, 30));
        state.handle_key(key(KeyCode::Down), &snapshot, area(110, 30));

        let mut reordered = snapshot.clone();
        reordered.tasks.swap(0, 1);
        state.reconcile_snapshot(&reordered);
        state.handle_key(key(KeyCode::Enter), &reordered, area(110, 30));

        assert_eq!(
            state.composer_target(),
            &ComposerTarget::Task("task-01".to_owned())
        );
    }

    #[test]
    fn disappearing_task_switcher_preview_fails_closed_with_feedback() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-02".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.handle_key(
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
            &snapshot,
            area(110, 30),
        );
        state.handle_key(key(KeyCode::Up), &snapshot, area(110, 30));

        let mut without_preview = snapshot.clone();
        without_preview.tasks.remove(0);
        state.reconcile_snapshot(&without_preview);
        assert!(state.feedback().is_some_and(|feedback| {
            feedback.message.contains("task-01") && feedback.message.contains("no longer available")
        }));
        state.handle_key(key(KeyCode::Enter), &without_preview, area(110, 30));

        assert_eq!(state.selected_task(), Some("task-02"));
    }

    #[test]
    fn disappearing_target_preview_resets_without_retargeting() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        state.handle_key(
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
            &snapshot,
            area(110, 30),
        );
        state.handle_key(key(KeyCode::Down), &snapshot, area(110, 30));
        state.handle_key(key(KeyCode::Down), &snapshot, area(110, 30));

        let mut without_preview = snapshot.clone();
        without_preview.tasks.remove(0);
        state.reconcile_snapshot(&without_preview);
        assert!(state.feedback().is_some_and(|feedback| {
            feedback.message.contains("task-01") && feedback.message.contains("no longer available")
        }));
        state.handle_key(key(KeyCode::Enter), &without_preview, area(110, 30));

        assert_eq!(state.composer_target(), &ComposerTarget::Orchestrator);
    }

    #[test]
    fn typed_and_pasted_controls_render_visibly_but_dispatch_the_exact_raw_draft() {
        let snapshot = snapshot();
        let mut state = WorkspaceState::default();
        for character in "message \u{202e}\u{2066}".chars() {
            assert_eq!(
                state.handle_key(key(KeyCode::Char(character)), &snapshot, area(110, 30)),
                UiEffect::Redraw
            );
        }
        assert_eq!(
            state.handle_paste("\u{1b}]52;c;secret\u{7}", area(110, 30)),
            UiEffect::Redraw
        );
        let raw = "message \u{202e}\u{2066}\u{1b}]52;c;secret\u{7}";

        assert_eq!(state.composer(), raw);
        let viewport = state.composer_viewport(110);
        assert_eq!(
            viewport.text,
            "message [U+202E][U+2066][U+001B]]52;c;secret[U+0007]"
        );
        assert_eq!(
            state.handle_key(key(KeyCode::Enter), &snapshot, area(110, 30)),
            expected_dispatch(WorkspaceAction::SubmitMessage {
                target: ComposerTarget::Orchestrator,
                content: raw.to_owned(),
            })
        );
        assert_eq!(state.composer(), raw);
    }
}
