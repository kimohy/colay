use std::{io, time::Duration, time::Instant};

#[cfg(test)]
use std::collections::VecDeque;

use super::render::render_workspace;
use super::transport::{DriverError, WorkspaceCompletion, WorkspaceRequest, WorkspaceTransport};
#[cfg(test)]
use super::transport::{WorkspaceDriver, WorkspaceOperationIdAllocator};
use crate::chat::{
    ActionFeedback, AdministrationIntent, ComposerCheckpoint, DispatchOutcome, PreparedAction,
    PreparedSelection, SelectionCheckpoint, UiEffect, WorkspaceAction, WorkspaceCursor,
    WorkspaceModelError, WorkspaceSnapshot, WorkspaceState,
};
use crate::terminal_text::escape_terminal_text;
use crate::{CrosstermTerminalControl, TuiError};
use crossterm::event::{self, Event, KeyEventKind};
use ratatui::{Terminal, backend::Backend, backend::CrosstermBackend, layout::Rect};

const INPUT_POLL_INTERVAL: Duration = Duration::from_millis(50);
const SNAPSHOT_REFRESH_INTERVAL: Duration = Duration::from_millis(200);
const INITIAL_REFRESH_PENDING_REASON: &str =
    "Initial workspace refresh is pending; controls are disabled until it completes";
const REFRESH_PENDING_RETRY: &str = "workspace refresh is pending; retry after it completes";
const OPERATION_PENDING_RETRY: &str = "workspace operation is pending; retry after it completes";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceExit {
    Quit,
    Administration {
        task_id: Option<String>,
        intent: AdministrationIntent,
    },
}

trait EventSource {
    fn poll(&mut self, timeout: Duration) -> io::Result<bool>;
    fn read(&mut self) -> io::Result<Event>;

    fn now(&self) -> Instant {
        Instant::now()
    }
}

struct CrosstermEvents;

impl EventSource for CrosstermEvents {
    fn poll(&mut self, timeout: Duration) -> io::Result<bool> {
        event::poll(timeout)
    }

    fn read(&mut self) -> io::Result<Event> {
        event::read()
    }
}

/// A synchronous compatibility adapter for deterministic driver-backed tests.
///
/// Production entry points accept only externally owned [`WorkspaceTransport`]
/// implementations, so this adapter cannot execute on the terminal thread in a
/// production build.
#[cfg(test)]
struct ImmediateTransport<'a, D> {
    driver: &'a mut D,
    operation_ids: WorkspaceOperationIdAllocator,
    completions: VecDeque<WorkspaceCompletion>,
}

#[cfg(test)]
impl<'a, D> ImmediateTransport<'a, D> {
    fn new(driver: &'a mut D) -> Self {
        Self {
            driver,
            operation_ids: WorkspaceOperationIdAllocator::default(),
            completions: VecDeque::new(),
        }
    }
}

#[cfg(test)]
impl<D: WorkspaceDriver> WorkspaceTransport for ImmediateTransport<'_, D> {
    fn submit(
        &mut self,
        request: WorkspaceRequest,
    ) -> Result<super::WorkspaceOperationId, DriverError> {
        let operation_id = self
            .operation_ids
            .allocate()
            .ok_or_else(|| DriverError::new("workspace operation ID space exhausted"))?;
        let completion = match request {
            WorkspaceRequest::Refresh(cursor) => WorkspaceCompletion::Refresh {
                operation_id,
                result: self.driver.refresh(&cursor).map(Box::new),
            },
            WorkspaceRequest::Dispatch(action) => WorkspaceCompletion::Dispatch {
                operation_id,
                result: self.driver.dispatch(action),
            },
            WorkspaceRequest::SelectionChanged(task_id) => WorkspaceCompletion::SelectionChanged {
                operation_id,
                result: self.driver.selection_changed(task_id.as_deref()),
            },
        };
        self.completions.push_back(completion);
        Ok(operation_id)
    }

    fn try_completion(&mut self) -> Result<Option<WorkspaceCompletion>, DriverError> {
        Ok(self.completions.pop_front())
    }
}

/// Runs the persistent chat workspace until the user requests quit.
///
/// A synchronous [`WorkspaceDriver`] is intentionally not accepted at this
/// terminal-loop boundary:
///
/// ```compile_fail
/// use orchestrator_tui::chat::{WorkspaceDriver, run_workspace};
///
/// fn synchronous_terminal_entry<D: WorkspaceDriver>(driver: &mut D) {
///     let _ = run_workspace(driver);
/// }
/// ```
///
/// # Errors
///
/// Returns [`TuiError`] when terminal setup/input fails or the initial durable
/// workspace snapshot cannot be loaded or validated.
pub fn run_workspace<T: WorkspaceTransport>(transport: &mut T) -> Result<WorkspaceExit, TuiError> {
    run_workspace_session(transport, &mut WorkspaceState::default())
}

/// Runs the chat workspace while retaining navigation and composer state across
/// temporary exits to the administration dashboard.
///
/// A synchronous [`WorkspaceDriver`] cannot be reintroduced through the
/// state-retaining entry point either:
///
/// ```compile_fail
/// use orchestrator_tui::chat::{WorkspaceDriver, WorkspaceState, run_workspace_session};
///
/// fn synchronous_session_entry<D: WorkspaceDriver>(driver: &mut D) {
///     let mut state = WorkspaceState::default();
///     let _ = run_workspace_session(driver, &mut state);
/// }
/// ```
///
/// # Errors
///
/// Returns [`TuiError`] under the same conditions as [`run_workspace`].
pub fn run_workspace_session<T: WorkspaceTransport>(
    transport: &mut T,
    state: &mut WorkspaceState,
) -> Result<WorkspaceExit, TuiError> {
    run_workspace_session_with_transport(transport, state)
}

/// Runs one chat workspace session using an externally owned nonblocking transport.
///
/// The caller retains the transport across temporary administration exits. The
/// terminal is fully restored before this function returns.
///
/// # Errors
///
/// Returns [`TuiError`] under the same conditions as [`run_workspace`].
pub fn run_workspace_session_with_transport<T: WorkspaceTransport>(
    transport: &mut T,
    state: &mut WorkspaceState,
) -> Result<WorkspaceExit, TuiError> {
    let backend = CrosstermBackend::new(io::stdout());
    let terminal = Terminal::new(backend)?;
    crate::run_terminal_session(terminal, CrosstermTerminalControl::new(), |terminal| {
        terminal.clear()?;
        run_loop_with_transport(transport, terminal, &mut CrosstermEvents, state)
    })
}

#[cfg(test)]
fn run_loop<D, B, E>(
    driver: &mut D,
    terminal: &mut Terminal<B>,
    events: &mut E,
) -> Result<WorkspaceExit, TuiError>
where
    D: WorkspaceDriver,
    B: Backend,
    E: EventSource,
{
    run_loop_with_state(driver, terminal, events, &mut WorkspaceState::default())
}

#[cfg(test)]
fn run_loop_with_state<D, B, E>(
    driver: &mut D,
    terminal: &mut Terminal<B>,
    events: &mut E,
    state: &mut WorkspaceState,
) -> Result<WorkspaceExit, TuiError>
where
    D: WorkspaceDriver,
    B: Backend,
    E: EventSource,
{
    let mut transport = ImmediateTransport::new(driver);
    run_loop_with_transport(&mut transport, terminal, events, state)
}

fn run_loop_with_transport<T, B, E>(
    transport: &mut T,
    terminal: &mut Terminal<B>,
    events: &mut E,
    state: &mut WorkspaceState,
) -> Result<WorkspaceExit, TuiError>
where
    T: WorkspaceTransport,
    B: Backend,
    E: EventSource,
{
    let (mut pending, mut snapshot) = start_initial_refresh(transport)?;
    let mut initial_refresh_complete = false;
    let mut last_refresh = events.now();
    let mut area = terminal.get_frame().area();
    state.reconcile_layout(area);
    let mut dirty = true;
    let mut safety = RuntimeSafety::default();

    loop {
        dirty |= {
            let mut context = CompletionContext::new(
                transport,
                &mut pending,
                &mut snapshot,
                state,
                &mut last_refresh,
                &mut initial_refresh_complete,
                &mut safety,
            );
            drain_pending_completion(&mut context, || events.now())?
        };
        dirty |= start_due_periodic_refresh(
            transport,
            &mut pending,
            &mut snapshot,
            state,
            &mut last_refresh,
            initial_refresh_complete,
            &mut safety,
            events.now(),
        );
        if dirty {
            terminal.draw(|frame| render_workspace(frame, &snapshot, state))?;
            dirty = false;
        }
        let poll_timeout = if pending.is_some() || !initial_refresh_complete {
            INPUT_POLL_INTERVAL
        } else {
            let remaining_refresh = SNAPSHOT_REFRESH_INTERVAL
                .saturating_sub(events.now().saturating_duration_since(last_refresh));
            INPUT_POLL_INTERVAL.min(remaining_refresh)
        };
        let event_ready = events.poll(poll_timeout)?;
        dirty |= {
            let mut context = CompletionContext::new(
                transport,
                &mut pending,
                &mut snapshot,
                state,
                &mut last_refresh,
                &mut initial_refresh_complete,
                &mut safety,
            );
            drain_pending_completion(&mut context, || events.now())?
        };
        dirty |= start_due_periodic_refresh(
            transport,
            &mut pending,
            &mut snapshot,
            state,
            &mut last_refresh,
            initial_refresh_complete,
            &mut safety,
            events.now(),
        );
        if !event_ready {
            continue;
        }
        match events.read()? {
            Event::Resize(width, height) => {
                terminal.resize(Rect::new(0, 0, width, height))?;
                area = terminal.get_frame().area();
                state.reconcile_layout(area);
                dirty = true;
            }
            Event::Paste(value) => {
                let previous_state = state.clone();
                let effect = state.handle_paste(&value, area);
                dirty |= apply_local_effect(effect, state, &mut safety) || *state != previous_state;
            }
            Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                let mut context = RuntimeContext {
                    transport,
                    pending: &mut pending,
                    snapshot: &mut snapshot,
                    state,
                    last_refresh: &mut last_refresh,
                    safety: &mut safety,
                    now: events.now(),
                };
                match handle_runtime_key(key, area, &mut context) {
                    RuntimeEffect::Continue(effect_dirty) => {
                        dirty |= effect_dirty;
                    }
                    RuntimeEffect::Exit(exit) => return Ok(exit),
                }
            }
            Event::FocusGained | Event::FocusLost | Event::Mouse(_) | Event::Key(_) => {}
        }
    }
}

fn start_initial_refresh<T: WorkspaceTransport>(
    transport: &mut T,
) -> Result<(Option<PendingOperation>, WorkspaceSnapshot), TuiError> {
    let operation_id = transport
        .submit(WorkspaceRequest::Refresh(WorkspaceCursor::default()))
        .map_err(|error| tui_driver_error(&error))?;
    Ok((
        Some(PendingOperation::InitialRefresh { operation_id }),
        initial_loading_snapshot(),
    ))
}

struct RuntimeContext<'a, T> {
    transport: &'a mut T,
    pending: &'a mut Option<PendingOperation>,
    snapshot: &'a mut WorkspaceSnapshot,
    state: &'a mut WorkspaceState,
    last_refresh: &'a mut Instant,
    safety: &'a mut RuntimeSafety,
    now: Instant,
}

fn handle_runtime_key<T: WorkspaceTransport>(
    key: crossterm::event::KeyEvent,
    area: Rect,
    context: &mut RuntimeContext<'_, T>,
) -> RuntimeEffect {
    let previous_feedback = context.state.feedback().cloned();
    let selection_checkpoint = context.state.selection_checkpoint();
    let effect = context.state.handle_key(key, context.snapshot, area);
    let pending_retry = context
        .pending
        .as_ref()
        .map_or(REFRESH_PENDING_RETRY, PendingOperation::retry_message);
    let runtime_effect = match effect {
        UiEffect::PersistSelection(_) if context.pending.is_some() => {
            context.state.restore_selection(selection_checkpoint);
            RuntimeEffect::Continue(set_runtime_transient_feedback(
                context.state,
                context.safety,
                ActionFeedback::warning(pending_retry),
            ))
        }
        UiEffect::PersistSelection(prepared) => {
            RuntimeEffect::Continue(start_selection(prepared, selection_checkpoint, context))
        }
        UiEffect::Dispatch(PreparedAction {
            action: WorkspaceAction::Quit,
            ..
        }) if context.pending.is_some() => RuntimeEffect::Exit(WorkspaceExit::Quit),
        UiEffect::Dispatch(_) if context.pending.is_some() => {
            RuntimeEffect::Continue(set_runtime_transient_feedback(
                context.state,
                context.safety,
                ActionFeedback::warning(pending_retry),
            ))
        }
        effect => apply_runtime_effect(effect, context),
    };
    match runtime_effect {
        RuntimeEffect::Continue(dirty) => {
            RuntimeEffect::Continue(dirty || context.state.feedback() != previous_feedback.as_ref())
        }
        RuntimeEffect::Exit(exit) => RuntimeEffect::Exit(exit),
    }
}

enum PendingOperation {
    InitialRefresh {
        operation_id: super::WorkspaceOperationId,
    },
    PeriodicRefresh {
        operation_id: super::WorkspaceOperationId,
    },
    Dispatch {
        operation_id: super::WorkspaceOperationId,
        prepared: PreparedAction,
        composer_checkpoint: ComposerCheckpoint,
    },
    Selection {
        operation_id: super::WorkspaceOperationId,
        prepared: PreparedSelection,
        selection_checkpoint: SelectionCheckpoint,
        composer_checkpoint: ComposerCheckpoint,
    },
    PostDispatchRefresh {
        operation_id: super::WorkspaceOperationId,
    },
}

impl PendingOperation {
    fn operation_id(&self) -> super::WorkspaceOperationId {
        match self {
            Self::InitialRefresh { operation_id }
            | Self::PeriodicRefresh { operation_id }
            | Self::Dispatch { operation_id, .. }
            | Self::Selection { operation_id, .. }
            | Self::PostDispatchRefresh { operation_id } => *operation_id,
        }
    }

    fn is_initial(&self) -> bool {
        matches!(self, Self::InitialRefresh { .. })
    }

    fn retry_message(&self) -> &'static str {
        match self {
            Self::Dispatch { .. } | Self::Selection { .. } => OPERATION_PENDING_RETRY,
            Self::InitialRefresh { .. }
            | Self::PeriodicRefresh { .. }
            | Self::PostDispatchRefresh { .. } => REFRESH_PENDING_RETRY,
        }
    }
}

fn initial_loading_snapshot() -> WorkspaceSnapshot {
    let snapshot = WorkspaceSnapshot {
        repository: "Loading workspace".to_owned(),
        session_id: "loading".to_owned(),
        session_title: "Loading workspace".to_owned(),
        session_state: "loading".to_owned(),
        daemon: crate::chat::DaemonConnectivity::Offline,
        read_only_reason: Some(INITIAL_REFRESH_PENDING_REASON.to_owned()),
        ..WorkspaceSnapshot::default()
    };
    debug_assert!(snapshot.validate().is_ok());
    snapshot
}

fn tui_driver_error(error: &DriverError) -> TuiError {
    let mut message = error.to_string();
    if let std::borrow::Cow::Owned(escaped) = escape_terminal_text(&message) {
        message = escaped;
    }
    TuiError::Driver(message)
}

struct CompletionContext<'a, T> {
    transport: &'a mut T,
    pending: &'a mut Option<PendingOperation>,
    snapshot: &'a mut WorkspaceSnapshot,
    state: &'a mut WorkspaceState,
    last_refresh: &'a mut Instant,
    initial_refresh_complete: &'a mut bool,
    safety: &'a mut RuntimeSafety,
}

impl<'a, T> CompletionContext<'a, T> {
    fn new(
        transport: &'a mut T,
        pending: &'a mut Option<PendingOperation>,
        snapshot: &'a mut WorkspaceSnapshot,
        state: &'a mut WorkspaceState,
        last_refresh: &'a mut Instant,
        initial_refresh_complete: &'a mut bool,
        safety: &'a mut RuntimeSafety,
    ) -> Self {
        Self {
            transport,
            pending,
            snapshot,
            state,
            last_refresh,
            initial_refresh_complete,
            safety,
        }
    }
}

fn drain_pending_completion<T, F>(
    context: &mut CompletionContext<'_, T>,
    completion_time: F,
) -> Result<bool, TuiError>
where
    T: WorkspaceTransport,
    F: FnOnce() -> Instant,
{
    let Some(is_initial) = context.pending.as_ref().map(PendingOperation::is_initial) else {
        return Ok(false);
    };
    let completion = match context.transport.try_completion() {
        Ok(Some(completion)) => completion,
        Ok(None) => return Ok(false),
        Err(error) if is_initial => return Err(tui_driver_error(&error)),
        Err(error) => {
            let Some(pending_operation) = context.pending.take() else {
                unreachable!("a failed completion must still own pending authority")
            };
            return Ok(handle_pending_transport_error(
                pending_operation,
                &error,
                context,
                completion_time,
            ));
        }
    };
    let Some(pending_operation) = context.pending.take() else {
        unreachable!("a ready completion must still own pending authority")
    };
    complete_pending_operation(pending_operation, completion, context, completion_time)
}

fn handle_pending_transport_error<T, F>(
    pending_operation: PendingOperation,
    error: &DriverError,
    context: &mut CompletionContext<'_, T>,
    completion_time: F,
) -> bool
where
    T: WorkspaceTransport,
    F: FnOnce() -> Instant,
{
    match pending_operation {
        PendingOperation::InitialRefresh { .. } => {
            unreachable!("initial completion retrieval errors must remain fatal entry failures")
        }
        PendingOperation::Dispatch { .. } => latch_mutation_uncertainty(
            context.snapshot,
            context.state,
            context.safety,
            "dispatch acceptance is uncertain",
            &error.to_string(),
        ),
        PendingOperation::Selection {
            selection_checkpoint,
            ..
        } => {
            context.state.restore_selection(selection_checkpoint);
            latch_mutation_uncertainty(
                context.snapshot,
                context.state,
                context.safety,
                "selection persistence is uncertain",
                &error.to_string(),
            )
        }
        PendingOperation::PeriodicRefresh { .. } | PendingOperation::PostDispatchRefresh { .. } => {
            let dirty = degrade_for_refresh(
                context.snapshot,
                context.state,
                context.safety,
                "workspace refresh failed",
                &error.to_string(),
            );
            *context.last_refresh = completion_time();
            dirty
        }
    }
}

fn complete_pending_operation<T, F>(
    pending_operation: PendingOperation,
    completion: WorkspaceCompletion,
    context: &mut CompletionContext<'_, T>,
    completion_time: F,
) -> Result<bool, TuiError>
where
    T: WorkspaceTransport,
    F: FnOnce() -> Instant,
{
    let expected_operation_id = pending_operation.operation_id();
    match pending_operation {
        PendingOperation::InitialRefresh { .. } => {
            complete_initial_refresh(completion, expected_operation_id, context, completion_time)
        }
        PendingOperation::PeriodicRefresh { .. } | PendingOperation::PostDispatchRefresh { .. } => {
            Ok(complete_refresh(
                completion,
                expected_operation_id,
                context,
                completion_time,
            ))
        }
        PendingOperation::Dispatch {
            prepared,
            composer_checkpoint,
            ..
        } => Ok(complete_dispatch(
            completion,
            expected_operation_id,
            &prepared,
            &composer_checkpoint,
            context,
            completion_time,
        )),
        PendingOperation::Selection {
            prepared,
            selection_checkpoint,
            composer_checkpoint,
            ..
        } => Ok(complete_selection(
            completion,
            expected_operation_id,
            &prepared,
            selection_checkpoint,
            &composer_checkpoint,
            context,
        )),
    }
}

fn complete_initial_refresh<T, F>(
    completion: WorkspaceCompletion,
    expected_operation_id: super::WorkspaceOperationId,
    context: &mut CompletionContext<'_, T>,
    completion_time: F,
) -> Result<bool, TuiError>
where
    T: WorkspaceTransport,
    F: FnOnce() -> Instant,
{
    let result = match completion {
        WorkspaceCompletion::Refresh {
            operation_id,
            result,
        } if operation_id == expected_operation_id => result.map(|candidate| *candidate),
        _ => Err(DriverError::new(
            "workspace transport returned a mismatched completion",
        )),
    };
    let source_snapshot = result.map_err(|error| tui_driver_error(&error))?;
    let presentation = presentation_workspace_snapshot(source_snapshot)
        .map_err(|error| TuiError::InvalidControlInput(error.to_string()))?;
    *context.snapshot = presentation.snapshot;
    let _ = clear_runtime_transient_feedback(context.state, context.safety);
    context
        .state
        .reconcile_presented_snapshot(context.snapshot, presentation.review_fingerprints);
    *context.initial_refresh_complete = true;
    *context.last_refresh = completion_time();
    Ok(true)
}

fn complete_refresh<T, F>(
    completion: WorkspaceCompletion,
    expected_operation_id: super::WorkspaceOperationId,
    context: &mut CompletionContext<'_, T>,
    completion_time: F,
) -> bool
where
    T: WorkspaceTransport,
    F: FnOnce() -> Instant,
{
    let result = match completion {
        WorkspaceCompletion::Refresh {
            operation_id,
            result,
        } if operation_id == expected_operation_id => result.map(|candidate| *candidate),
        _ => Err(DriverError::new(
            "workspace transport returned a mismatched completion",
        )),
    };
    let dirty = apply_refresh_result(result, context.snapshot, context.state, context.safety);
    *context.last_refresh = completion_time();
    dirty
}

fn complete_dispatch<T, F>(
    completion: WorkspaceCompletion,
    expected_operation_id: super::WorkspaceOperationId,
    prepared: &PreparedAction,
    composer_checkpoint: &ComposerCheckpoint,
    context: &mut CompletionContext<'_, T>,
    completion_time: F,
) -> bool
where
    T: WorkspaceTransport,
    F: FnOnce() -> Instant,
{
    let result = match completion {
        WorkspaceCompletion::Dispatch {
            operation_id,
            result,
        } if operation_id == expected_operation_id => result,
        _ => Err(DriverError::new(
            "workspace transport returned a mismatched completion",
        )),
    };
    match result {
        Ok(DispatchOutcome::Accepted(feedback)) => {
            let mut dirty = prepared.clear_composer_on_success
                && context.state.clear_composer_if_matches(composer_checkpoint);
            dirty |= set_authoritative_feedback(context.state, context.safety, feedback);
            match context
                .transport
                .submit(WorkspaceRequest::Refresh(context.snapshot.cursor.clone()))
            {
                Ok(operation_id) => {
                    *context.pending = Some(PendingOperation::PostDispatchRefresh { operation_id });
                    dirty
                }
                Err(error) => {
                    dirty |= degrade_for_refresh(
                        context.snapshot,
                        context.state,
                        context.safety,
                        "post-dispatch refresh admission failed",
                        &error.to_string(),
                    );
                    *context.last_refresh = completion_time();
                    dirty
                }
            }
        }
        Ok(DispatchOutcome::Rejected(feedback)) => {
            set_authoritative_feedback(context.state, context.safety, feedback)
        }
        Err(error) => latch_mutation_uncertainty(
            context.snapshot,
            context.state,
            context.safety,
            "dispatch acceptance is uncertain",
            &error.to_string(),
        ),
    }
}

fn complete_selection<T: WorkspaceTransport>(
    completion: WorkspaceCompletion,
    expected_operation_id: super::WorkspaceOperationId,
    prepared: &PreparedSelection,
    selection_checkpoint: SelectionCheckpoint,
    composer_checkpoint: &ComposerCheckpoint,
    context: &mut CompletionContext<'_, T>,
) -> bool {
    let result = match completion {
        WorkspaceCompletion::SelectionChanged {
            operation_id,
            result,
        } if operation_id == expected_operation_id => result,
        _ => Err(DriverError::new(
            "workspace transport returned a mismatched completion",
        )),
    };
    match result {
        Ok(()) => {
            let mut dirty = prepared.clear_composer_on_success
                && context.state.clear_composer_if_matches(composer_checkpoint);
            dirty |= clear_runtime_transient_feedback(context.state, context.safety);
            dirty
        }
        Err(error) => {
            context.state.restore_selection(selection_checkpoint);
            latch_mutation_uncertainty(
                context.snapshot,
                context.state,
                context.safety,
                "selection persistence is uncertain",
                &error.to_string(),
            )
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn start_due_periodic_refresh<T: WorkspaceTransport>(
    transport: &mut T,
    pending: &mut Option<PendingOperation>,
    snapshot: &mut WorkspaceSnapshot,
    state: &mut WorkspaceState,
    last_refresh: &mut Instant,
    initial_refresh_complete: bool,
    safety: &mut RuntimeSafety,
    now: Instant,
) -> bool {
    if pending.is_some()
        || !initial_refresh_complete
        || now.saturating_duration_since(*last_refresh) < SNAPSHOT_REFRESH_INTERVAL
    {
        return false;
    }

    match transport.submit(WorkspaceRequest::Refresh(snapshot.cursor.clone())) {
        Ok(operation_id) => {
            *pending = Some(PendingOperation::PeriodicRefresh { operation_id });
            false
        }
        Err(error) => {
            *last_refresh = now;
            degrade_for_refresh(
                snapshot,
                state,
                safety,
                "workspace refresh failed",
                &error.to_string(),
            )
        }
    }
}

enum RuntimeEffect {
    Continue(bool),
    Exit(WorkspaceExit),
}

#[cfg(test)]
fn complete_request<T: WorkspaceTransport>(
    transport: &mut T,
    request: &WorkspaceRequest,
) -> Result<WorkspaceCompletion, DriverError> {
    let operation_id = transport.submit(request.clone())?;
    let completion = transport
        .try_completion()?
        .ok_or_else(|| DriverError::new("workspace transport did not complete admitted request"))?;
    if completion.matches(operation_id, request) {
        Ok(completion)
    } else {
        Err(DriverError::new(
            "workspace transport returned a mismatched completion",
        ))
    }
}

#[cfg(test)]
fn refresh_from_transport<T: WorkspaceTransport>(
    transport: &mut T,
    cursor: WorkspaceCursor,
) -> Result<WorkspaceSnapshot, DriverError> {
    match complete_request(transport, &WorkspaceRequest::Refresh(cursor))? {
        WorkspaceCompletion::Refresh { result, .. } => result.map(|snapshot| *snapshot),
        _ => Err(DriverError::new(
            "workspace transport returned a non-refresh completion",
        )),
    }
}

fn start_selection<T: WorkspaceTransport>(
    prepared: PreparedSelection,
    selection_checkpoint: SelectionCheckpoint,
    context: &mut RuntimeContext<'_, T>,
) -> bool {
    debug_assert_eq!(context.state.selected_task(), prepared.task_id.as_deref());
    if context.snapshot.read_only_reason.is_some() {
        return true;
    }
    match context
        .transport
        .submit(WorkspaceRequest::SelectionChanged(prepared.task_id.clone()))
    {
        Ok(operation_id) => {
            let composer_checkpoint = context.state.composer_checkpoint();
            *context.pending = Some(PendingOperation::Selection {
                operation_id,
                prepared,
                selection_checkpoint,
                composer_checkpoint,
            });
            true
        }
        Err(error) => {
            context.state.restore_selection(selection_checkpoint);
            *context.last_refresh = context.now;
            degrade_for_refresh(
                context.snapshot,
                context.state,
                context.safety,
                "selection persistence admission failed",
                &error.to_string(),
            )
        }
    }
}

fn apply_local_effect(
    effect: UiEffect,
    state: &mut WorkspaceState,
    safety: &mut RuntimeSafety,
) -> bool {
    match effect {
        UiEffect::None => false,
        UiEffect::Redraw => true,
        UiEffect::Feedback(feedback) => set_authoritative_feedback(state, safety, feedback),
        UiEffect::Dispatch(_) | UiEffect::PersistSelection(_) => {
            debug_assert!(false, "paste handling must never dispatch");
            false
        }
    }
}

fn apply_runtime_effect<T: WorkspaceTransport>(
    effect: UiEffect,
    context: &mut RuntimeContext<'_, T>,
) -> RuntimeEffect {
    match effect {
        UiEffect::None => RuntimeEffect::Continue(false),
        UiEffect::Redraw => RuntimeEffect::Continue(true),
        UiEffect::PersistSelection(_) => {
            debug_assert!(
                false,
                "selection persistence must run from the key event path"
            );
            RuntimeEffect::Continue(false)
        }
        UiEffect::Feedback(feedback)
            if matches!(
                context.pending,
                Some(PendingOperation::InitialRefresh { .. })
            ) && feedback == ActionFeedback::info(INITIAL_REFRESH_PENDING_REASON) =>
        {
            RuntimeEffect::Continue(set_runtime_transient_feedback(
                context.state,
                context.safety,
                feedback,
            ))
        }
        UiEffect::Feedback(feedback) => RuntimeEffect::Continue(set_authoritative_feedback(
            context.state,
            context.safety,
            feedback,
        )),
        UiEffect::Dispatch(PreparedAction {
            action: WorkspaceAction::Quit,
            ..
        }) => RuntimeEffect::Exit(WorkspaceExit::Quit),
        UiEffect::Dispatch(PreparedAction {
            action: WorkspaceAction::OpenAdministration { task_id, intent },
            clear_composer_on_success,
        }) => {
            if clear_composer_on_success {
                context.state.clear_composer();
            }
            RuntimeEffect::Exit(WorkspaceExit::Administration { task_id, intent })
        }
        UiEffect::Dispatch(prepared) => {
            let request = WorkspaceRequest::Dispatch(prepared.action.clone());
            match context.transport.submit(request) {
                Ok(operation_id) => {
                    let composer_checkpoint = context.state.composer_checkpoint();
                    *context.pending = Some(PendingOperation::Dispatch {
                        operation_id,
                        prepared,
                        composer_checkpoint,
                    });
                    RuntimeEffect::Continue(false)
                }
                Err(error) => {
                    *context.last_refresh = context.now;
                    RuntimeEffect::Continue(degrade_for_refresh(
                        context.snapshot,
                        context.state,
                        context.safety,
                        "dispatch admission failed",
                        &error.to_string(),
                    ))
                }
            }
        }
    }
}

#[cfg(test)]
fn refresh_snapshot_with_completion<T, F>(
    transport: &mut T,
    snapshot: &mut WorkspaceSnapshot,
    state: &mut WorkspaceState,
    last_refresh: &mut Instant,
    safety: &mut RuntimeSafety,
    completion_time: F,
) -> bool
where
    T: WorkspaceTransport,
    F: FnOnce(&WorkspaceSnapshot, &WorkspaceState) -> Instant,
{
    let result = refresh_from_transport(transport, snapshot.cursor.clone());
    let dirty = apply_refresh_result(result, snapshot, state, safety);
    *last_refresh = completion_time(snapshot, state);
    dirty
}

fn apply_refresh_result(
    result: Result<WorkspaceSnapshot, DriverError>,
    snapshot: &mut WorkspaceSnapshot,
    state: &mut WorkspaceState,
    safety: &mut RuntimeSafety,
) -> bool {
    match result {
        Ok(candidate) => match presentation_workspace_snapshot(candidate) {
            Ok(presentation) => {
                let previous_snapshot = snapshot.clone();
                let previous_state = state.clone();
                let _ = clear_runtime_transient_feedback(state, safety);
                *snapshot = presentation.snapshot;
                let recovered_writable = previous_snapshot.read_only_reason.is_some()
                    && snapshot.read_only_reason.is_none()
                    && safety.mutation_uncertain.is_none();
                if recovered_writable {
                    state.reconcile_presented_writable_recovery(
                        snapshot,
                        presentation.review_fingerprints,
                    );
                } else {
                    state.reconcile_presented_snapshot(snapshot, presentation.review_fingerprints);
                }
                if let Some(degradation) = safety.mutation_uncertain.as_ref() {
                    reapply_degradation_preserving_dirty_quit(snapshot, state, degradation);
                } else if let Some(degradation) = safety.refresh_degradation.take() {
                    clear_recovered_feedback(state, &degradation);
                }
                *snapshot != previous_snapshot || *state != previous_state
            }
            Err(error) => degrade_for_refresh(
                snapshot,
                state,
                safety,
                "refreshed workspace validation failed",
                &error.to_string(),
            ),
        },
        Err(error) => degrade_for_refresh(
            snapshot,
            state,
            safety,
            "workspace refresh failed",
            &error.to_string(),
        ),
    }
}

struct PresentationWorkspaceSnapshot {
    snapshot: WorkspaceSnapshot,
    review_fingerprints: crate::chat::ReviewFingerprints,
}

fn presentation_workspace_snapshot(
    mut source: WorkspaceSnapshot,
) -> Result<PresentationWorkspaceSnapshot, WorkspaceModelError> {
    source.validate()?;
    let review_fingerprints = crate::chat::review_fingerprints(&source);
    source.sanitize_terminal_text();
    Ok(PresentationWorkspaceSnapshot {
        snapshot: source,
        review_fingerprints,
    })
}

#[derive(Clone)]
struct LocalDegradation {
    feedback: ActionFeedback,
    read_only_reason: String,
}

impl LocalDegradation {
    fn sticky_mutation(context: &str, detail: &str) -> Self {
        Self {
            feedback: ActionFeedback::error(format!("{context}: {detail}")),
            read_only_reason: format!(
                "{context}: {detail}; controls are disabled for this TUI session; exit and re-enter to reconcile authoritative state"
            ),
        }
    }

    fn recoverable_refresh(context: &str, detail: &str) -> Self {
        Self {
            feedback: ActionFeedback::error(format!("{context}: {detail}")),
            read_only_reason: format!(
                "{context}: {detail}; controls are disabled until a valid refresh succeeds"
            ),
        }
    }
}

#[derive(Default)]
struct RuntimeSafety {
    refresh_degradation: Option<LocalDegradation>,
    mutation_uncertain: Option<LocalDegradation>,
    feedback_generation: u64,
    transient_feedback: Option<RuntimeTransientFeedback>,
}

struct RuntimeTransientFeedback {
    generation: u64,
    feedback: ActionFeedback,
    displaced_feedback: Option<ActionFeedback>,
}

fn advance_feedback_generation(safety: &mut RuntimeSafety) -> Option<u64> {
    let Some(generation) = safety.feedback_generation.checked_add(1) else {
        safety.transient_feedback = None;
        return None;
    };
    safety.feedback_generation = generation;
    Some(generation)
}

fn set_runtime_transient_feedback(
    state: &mut WorkspaceState,
    safety: &mut RuntimeSafety,
    feedback: ActionFeedback,
) -> bool {
    let displaced_feedback = match safety.transient_feedback.take() {
        Some(transient)
            if transient.generation == safety.feedback_generation
                && state.feedback() == Some(&transient.feedback) =>
        {
            transient.displaced_feedback
        }
        Some(_) | None => state.feedback().cloned(),
    };
    let changed = state.set_feedback_changed(feedback);
    safety.transient_feedback = advance_feedback_generation(safety).and_then(|generation| {
        state
            .feedback()
            .cloned()
            .map(|feedback| RuntimeTransientFeedback {
                generation,
                feedback,
                displaced_feedback,
            })
    });
    changed
}

fn set_authoritative_feedback(
    state: &mut WorkspaceState,
    safety: &mut RuntimeSafety,
    feedback: ActionFeedback,
) -> bool {
    revoke_runtime_transient_feedback(safety);
    state.set_feedback_changed(feedback)
}

fn revoke_runtime_transient_feedback(safety: &mut RuntimeSafety) {
    safety.transient_feedback = None;
    let _ = advance_feedback_generation(safety);
}

fn clear_runtime_transient_feedback(
    state: &mut WorkspaceState,
    safety: &mut RuntimeSafety,
) -> bool {
    let Some(transient) = safety.transient_feedback.take() else {
        return false;
    };
    if transient.generation != safety.feedback_generation {
        return false;
    }
    if state.feedback() != Some(&transient.feedback) {
        let _ = advance_feedback_generation(safety);
        return false;
    }
    let restored = match transient.displaced_feedback {
        Some(feedback) => state.set_feedback_changed(feedback),
        None => state.clear_feedback_if(&transient.feedback),
    };
    let _ = advance_feedback_generation(safety);
    restored
}

fn latch_mutation_uncertainty(
    snapshot: &mut WorkspaceSnapshot,
    state: &mut WorkspaceState,
    safety: &mut RuntimeSafety,
    context: &str,
    detail: &str,
) -> bool {
    revoke_runtime_transient_feedback(safety);
    safety.refresh_degradation = None;
    let degradation = safety
        .mutation_uncertain
        .get_or_insert_with(|| LocalDegradation::sticky_mutation(context, detail));
    apply_degradation(snapshot, state, degradation)
}

fn degrade_for_refresh(
    snapshot: &mut WorkspaceSnapshot,
    state: &mut WorkspaceState,
    safety: &mut RuntimeSafety,
    context: &str,
    detail: &str,
) -> bool {
    if safety.mutation_uncertain.is_some() {
        // Mutation uncertainty is latched and already applied when it is
        // created, then explicitly reapplied after every valid snapshot. An
        // unavailable worker can make each scheduled refresh fail admission;
        // rewriting the same degradation here would continuously disarm and
        // replace the visible two-press dirty-draft quit warning.
        return false;
    }
    revoke_runtime_transient_feedback(safety);
    let degradation = LocalDegradation::recoverable_refresh(context, detail);
    let dirty = if safety.refresh_degradation.is_some() {
        reapply_degradation_preserving_dirty_quit(snapshot, state, &degradation)
    } else {
        apply_degradation(snapshot, state, &degradation)
    };
    safety.refresh_degradation = Some(degradation);
    dirty
}

fn apply_degradation(
    snapshot: &mut WorkspaceSnapshot,
    state: &mut WorkspaceState,
    degradation: &LocalDegradation,
) -> bool {
    let previous_snapshot = snapshot.clone();
    let previous_state = state.clone();
    snapshot.degrade_local(degradation.read_only_reason.clone());
    state.reconcile_snapshot(snapshot);
    state.set_feedback(degradation.feedback.clone());
    *snapshot != previous_snapshot || *state != previous_state
}

fn reapply_degradation_preserving_dirty_quit(
    snapshot: &mut WorkspaceSnapshot,
    state: &mut WorkspaceState,
    degradation: &LocalDegradation,
) -> bool {
    let previous_snapshot = snapshot.clone();
    let previous_state = state.clone();
    let dirty_quit_warning = state
        .dirty_draft_quit_confirmation_armed()
        .then(|| state.feedback().cloned())
        .flatten();
    snapshot.degrade_local(degradation.read_only_reason.clone());
    state.reconcile_snapshot(snapshot);
    if let Some(warning) = dirty_quit_warning {
        let _ = state.restore_dirty_draft_quit_warning(warning);
    } else {
        state.set_feedback(degradation.feedback.clone());
    }
    *snapshot != previous_snapshot || *state != previous_state
}

fn clear_recovered_feedback(state: &mut WorkspaceState, degradation: &LocalDegradation) {
    let obsolete = state
        .feedback()
        .filter(|feedback| {
            **feedback == degradation.feedback || feedback.message == degradation.read_only_reason
        })
        .cloned();
    if let Some(feedback) = obsolete {
        let _ = state.clear_feedback_if(&feedback);
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        io,
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
    use ratatui::{
        Terminal, TerminalOptions, Viewport,
        backend::{Backend, ClearType, CrosstermBackend, TestBackend, WindowSize},
        buffer::Cell,
        layout::{Position, Rect, Size},
    };

    use super::{
        EventSource, INITIAL_REFRESH_PENDING_REASON, INPUT_POLL_INTERVAL, ImmediateTransport,
        LocalDegradation, OPERATION_PENDING_RETRY, REFRESH_PENDING_RETRY, RuntimeSafety,
        WorkspaceExit, apply_local_effect, apply_refresh_result, clear_runtime_transient_feedback,
        degrade_for_refresh, latch_mutation_uncertainty, presentation_workspace_snapshot,
        refresh_snapshot_with_completion, run_loop, run_loop_with_state, run_loop_with_transport,
        set_authoritative_feedback, set_runtime_transient_feedback,
    };
    use crate::chat::DriverError;
    use crate::chat::{
        ActionFeedback, AdministrationIntent, ComposerTarget, DaemonConnectivity, DispatchOutcome,
        FeedbackLevel, FocusPane, IntegrationApprovalCard, IntegrationSourceSummary, Overlay,
        PlanApprovalCard, PlanNodeSummary, TaskPrimaryControl, TaskSummary, TimelineEntry,
        UiEffect, WorkspaceAction, WorkspaceCompletion, WorkspaceCursor, WorkspaceDriver,
        WorkspaceOperationId, WorkspaceRequest, WorkspaceSnapshot, WorkspaceState,
        WorkspaceTransport,
    };

    const HOSTILE_DRIVER_TEXT: &str = "driver \u{1b}]52;c;secret\u{7}\u{9b}\u{202e}\u{2066}\u{206a}\u{206b}\u{206c}\u{206d}\u{206e}\u{206f}";
    const ESCAPED_DRIVER_TEXT: &str = "driver [U+001B]]52;c;secret[U+0007][U+009B][U+202E][U+2066][U+206A][U+206B][U+206C][U+206D][U+206E][U+206F]";

    struct FakeDriver {
        snapshot: WorkspaceSnapshot,
        refreshes: usize,
        actions: Vec<WorkspaceAction>,
        fail_dispatch: bool,
    }

    impl WorkspaceDriver for FakeDriver {
        fn refresh(&mut self, _cursor: &WorkspaceCursor) -> Result<WorkspaceSnapshot, DriverError> {
            self.refreshes += 1;
            Ok(self.snapshot.clone())
        }

        fn dispatch(&mut self, action: WorkspaceAction) -> Result<DispatchOutcome, DriverError> {
            if self.fail_dispatch {
                self.fail_dispatch = false;
                return Err(DriverError::new("scripted dispatch failure"));
            }
            self.actions.push(action);
            Ok(DispatchOutcome::Accepted(ActionFeedback::info("accepted")))
        }
    }

    struct ScriptedEvents {
        events: VecDeque<Event>,
        clock: VirtualClock,
    }

    struct ScriptedDispatchDriver {
        snapshot: WorkspaceSnapshot,
        outcomes: VecDeque<Result<DispatchOutcome, DriverError>>,
        actions: Vec<WorkspaceAction>,
    }

    struct QueuedDriver {
        fallback_snapshot: WorkspaceSnapshot,
        refreshes: VecDeque<Result<WorkspaceSnapshot, DriverError>>,
        refresh_count: usize,
        dispatches: VecDeque<Result<DispatchOutcome, DriverError>>,
        actions: Vec<WorkspaceAction>,
        selection_results: VecDeque<Result<(), DriverError>>,
        selection_calls: Vec<Option<String>>,
    }

    impl QueuedDriver {
        fn new(snapshot: WorkspaceSnapshot) -> Self {
            Self {
                fallback_snapshot: snapshot.clone(),
                refreshes: [Ok(snapshot)].into_iter().collect(),
                refresh_count: 0,
                dispatches: VecDeque::new(),
                actions: Vec::new(),
                selection_results: VecDeque::new(),
                selection_calls: Vec::new(),
            }
        }
    }

    impl WorkspaceDriver for QueuedDriver {
        fn refresh(&mut self, _cursor: &WorkspaceCursor) -> Result<WorkspaceSnapshot, DriverError> {
            self.refresh_count += 1;
            self.refreshes
                .pop_front()
                .unwrap_or_else(|| Ok(self.fallback_snapshot.clone()))
        }

        fn dispatch(&mut self, action: WorkspaceAction) -> Result<DispatchOutcome, DriverError> {
            self.actions.push(action);
            self.dispatches
                .pop_front()
                .unwrap_or_else(|| Ok(DispatchOutcome::Accepted(ActionFeedback::info("accepted"))))
        }

        fn selection_changed(&mut self, task_id: Option<&str>) -> Result<(), DriverError> {
            self.selection_calls.push(task_id.map(str::to_owned));
            self.selection_results.pop_front().unwrap_or(Ok(()))
        }
    }

    #[derive(Clone)]
    struct VirtualClock {
        started_at: Instant,
        elapsed: Arc<Mutex<Duration>>,
    }

    impl VirtualClock {
        fn new() -> Self {
            Self {
                started_at: Instant::now(),
                elapsed: Arc::new(Mutex::new(Duration::ZERO)),
            }
        }

        fn advance(&self, elapsed: Duration) {
            let mut clock_elapsed = self.elapsed_guard();
            *clock_elapsed = clock_elapsed.saturating_add(elapsed);
        }

        fn elapsed(&self) -> Duration {
            *self.elapsed_guard()
        }

        fn now(&self) -> Instant {
            self.started_at + self.elapsed()
        }

        fn elapsed_guard(&self) -> std::sync::MutexGuard<'_, Duration> {
            match self.elapsed.lock() {
                Ok(elapsed) => elapsed,
                Err(poisoned) => poisoned.into_inner(),
            }
        }
    }

    struct ManualTransport {
        clock: VirtualClock,
        operation_ids: crate::chat::WorkspaceOperationIdAllocator,
        completions: VecDeque<(Duration, Duration, Result<WorkspaceCompletion, DriverError>)>,
        submissions: Vec<(Duration, WorkspaceOperationId, WorkspaceRequest)>,
        submission_attempts: usize,
        submission_rejections: VecDeque<(usize, DriverError)>,
    }

    impl ManualTransport {
        fn new(clock: VirtualClock) -> Self {
            Self {
                clock,
                operation_ids: crate::chat::WorkspaceOperationIdAllocator::default(),
                completions: VecDeque::new(),
                submissions: Vec::new(),
                submission_attempts: 0,
                submission_rejections: VecDeque::new(),
            }
        }

        fn reject_submission_number(&mut self, attempt: usize, error: DriverError) {
            self.submission_rejections.push_back((attempt, error));
        }

        fn schedule_at(&mut self, deadline: Duration, completion: WorkspaceCompletion) {
            self.schedule_at_with_clock_advance(deadline, Duration::ZERO, completion);
        }

        fn schedule_at_with_clock_advance(
            &mut self,
            deadline: Duration,
            clock_advance: Duration,
            completion: WorkspaceCompletion,
        ) {
            self.schedule_result_at_with_clock_advance(deadline, clock_advance, Ok(completion));
        }

        fn schedule_error_at(&mut self, deadline: Duration, error: DriverError) {
            self.schedule_result_at_with_clock_advance(deadline, Duration::ZERO, Err(error));
        }

        fn schedule_result_at_with_clock_advance(
            &mut self,
            deadline: Duration,
            clock_advance: Duration,
            completion: Result<WorkspaceCompletion, DriverError>,
        ) {
            assert!(
                self.completions
                    .back()
                    .is_none_or(|(previous_deadline, _, _)| *previous_deadline <= deadline),
                "manual completions must be scheduled in deadline order"
            );
            self.completions
                .push_back((deadline, clock_advance, completion));
        }
    }

    impl WorkspaceTransport for ManualTransport {
        fn submit(
            &mut self,
            request: WorkspaceRequest,
        ) -> Result<crate::chat::WorkspaceOperationId, DriverError> {
            self.submission_attempts = self.submission_attempts.saturating_add(1);
            if self
                .submission_rejections
                .front()
                .is_some_and(|(attempt, _)| *attempt == self.submission_attempts)
            {
                let Some((_, error)) = self.submission_rejections.pop_front() else {
                    unreachable!("matching submission rejection disappeared")
                };
                return Err(error);
            }
            let operation_id = self
                .operation_ids
                .allocate()
                .ok_or_else(|| DriverError::new("workspace operation ID space exhausted"))?;
            self.submissions
                .push((self.clock.elapsed(), operation_id, request));
            Ok(operation_id)
        }

        fn try_completion(&mut self) -> Result<Option<WorkspaceCompletion>, DriverError> {
            if self
                .completions
                .front()
                .is_some_and(|(deadline, _, _)| *deadline <= self.clock.elapsed())
            {
                let Some((_, clock_advance, completion)) = self.completions.pop_front() else {
                    unreachable!("ready completion disappeared")
                };
                self.clock.advance(clock_advance);
                completion.map(Some)
            } else {
                Ok(None)
            }
        }
    }

    struct ScheduledEvents {
        events: VecDeque<(Duration, Event)>,
        timeouts: Arc<Mutex<Vec<Duration>>>,
        clock: VirtualClock,
    }

    impl ScheduledEvents {
        fn new(events: impl IntoIterator<Item = (Duration, Event)>) -> Self {
            Self::with_clock(VirtualClock::new(), events)
        }

        fn with_clock(
            clock: VirtualClock,
            events: impl IntoIterator<Item = (Duration, Event)>,
        ) -> Self {
            Self {
                events: events.into_iter().collect(),
                timeouts: Arc::new(Mutex::new(Vec::new())),
                clock,
            }
        }
    }

    impl EventSource for ScheduledEvents {
        fn poll(&mut self, timeout: Duration) -> io::Result<bool> {
            self.timeouts
                .lock()
                .map_err(|_| io::Error::other("scheduled timeout log was poisoned"))?
                .push(timeout);
            let Some((remaining, _)) = self.events.front_mut() else {
                self.clock.advance(timeout);
                return Ok(false);
            };
            let elapsed = timeout.min(*remaining);
            self.clock.advance(elapsed);
            *remaining = remaining.saturating_sub(elapsed);
            Ok(remaining.is_zero())
        }

        fn read(&mut self) -> io::Result<Event> {
            self.events
                .pop_front()
                .map(|(_, event)| event)
                .ok_or_else(|| io::Error::other("scheduled events exhausted"))
        }

        fn now(&self) -> Instant {
            self.clock.now()
        }
    }

    struct CountingBackend {
        inner: TestBackend,
        frames: Arc<Mutex<usize>>,
    }

    struct RecordingBackend {
        inner: TestBackend,
        clock: VirtualClock,
        frames: Arc<Mutex<Vec<(Duration, Size, String)>>>,
        draw_size: Size,
    }

    struct SizeFailingBackend {
        inner: TestBackend,
    }

    impl CountingBackend {
        fn new(width: u16, height: u16, frames: Arc<Mutex<usize>>) -> Self {
            Self {
                inner: TestBackend::new(width, height),
                frames,
            }
        }
    }

    impl RecordingBackend {
        fn new(
            width: u16,
            height: u16,
            clock: VirtualClock,
            frames: Arc<Mutex<Vec<(Duration, Size, String)>>>,
        ) -> Self {
            Self {
                inner: TestBackend::new(width, height),
                clock,
                frames,
                draw_size: Size::new(width, height),
            }
        }
    }

    impl Backend for RecordingBackend {
        fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
        where
            I: Iterator<Item = (u16, u16, &'a Cell)>,
        {
            let mut draw_size = Size::new(0, 0);
            let inspected = content.inspect(|(x, y, _)| {
                draw_size.width = draw_size.width.max(x.saturating_add(1));
                draw_size.height = draw_size.height.max(y.saturating_add(1));
            });
            self.inner.draw(inspected)?;
            if draw_size.width > 0 && draw_size.height > 0 {
                self.draw_size = draw_size;
            }
            Ok(())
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

        fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
            self.inner.clear_region(clear_type)
        }

        fn size(&self) -> io::Result<Size> {
            self.inner.size()
        }

        fn window_size(&mut self) -> io::Result<WindowSize> {
            self.inner.window_size()
        }

        fn flush(&mut self) -> io::Result<()> {
            let rendered = self
                .inner
                .buffer()
                .content()
                .iter()
                .map(Cell::symbol)
                .collect::<String>();
            self.frames
                .lock()
                .map_err(|_| io::Error::other("frame log was poisoned"))?
                .push((self.clock.elapsed(), self.draw_size, rendered));
            self.inner.flush()
        }
    }

    impl Backend for CountingBackend {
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
                .map_err(|_| io::Error::other("frame counter was poisoned"))? += 1;
            self.inner.flush()
        }
    }

    impl Backend for SizeFailingBackend {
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
            Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "host terminal size is unavailable",
            ))
        }

        fn window_size(&mut self) -> io::Result<WindowSize> {
            self.inner.window_size()
        }

        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }

    impl WorkspaceDriver for ScriptedDispatchDriver {
        fn refresh(&mut self, _cursor: &WorkspaceCursor) -> Result<WorkspaceSnapshot, DriverError> {
            Ok(self.snapshot.clone())
        }

        fn dispatch(&mut self, action: WorkspaceAction) -> Result<DispatchOutcome, DriverError> {
            self.actions.push(action);
            self.outcomes
                .pop_front()
                .ok_or_else(|| DriverError::new("scripted dispatch outcomes exhausted"))?
        }
    }

    impl EventSource for ScriptedEvents {
        fn poll(&mut self, _timeout: Duration) -> io::Result<bool> {
            Ok(!self.events.is_empty())
        }

        fn read(&mut self) -> io::Result<Event> {
            self.events.pop_front().ok_or_else(|| {
                io::Error::new(io::ErrorKind::UnexpectedEof, "scripted events exhausted")
            })
        }

        fn now(&self) -> Instant {
            self.clock.now()
        }
    }

    fn valid_snapshot() -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            repository: "colay".to_owned(),
            session_id: "session-01".to_owned(),
            session_title: "chat".to_owned(),
            session_state: "drafting".to_owned(),
            daemon: DaemonConnectivity::Online,
            ..WorkspaceSnapshot::default()
        }
    }

    fn hostile_display_snapshot() -> WorkspaceSnapshot {
        let hostile = "\u{d55c}\u{ae00}\u{1f642}\u{1b}]52;c;secret\u{7}\u{9b}[31m\u{202e}\u{202d}\u{2066}\u{2067}\u{2068}\u{2069}\u{206a}\u{206b}\u{206c}\u{206d}\u{206e}\u{206f}";
        WorkspaceSnapshot {
            repository: hostile.to_owned(),
            session_title: hostile.to_owned(),
            messages: vec![TimelineEntry {
                ordinal: 1,
                message_id: "message-safe".to_owned(),
                role: hostile.to_owned(),
                kind: hostile.to_owned(),
                state: hostile.to_owned(),
                content: hostile.to_owned(),
                created_at: hostile.to_owned(),
                ..TimelineEntry::default()
            }],
            ..valid_snapshot()
        }
    }

    fn key(code: KeyCode, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(code, modifiers))
    }

    fn key_with_kind(code: KeyCode, modifiers: KeyModifiers, kind: KeyEventKind) -> Event {
        Event::Key(KeyEvent::new_with_kind(code, modifiers, kind))
    }

    fn rendered(terminal: &Terminal<TestBackend>) -> String {
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect()
    }

    fn snapshot_with_two_tasks() -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            tasks: ["task-a", "task-b"]
                .into_iter()
                .map(|task_id| TaskSummary {
                    task_id: task_id.to_owned(),
                    title: task_id.to_owned(),
                    state: "running".to_owned(),
                    state_symbol: "*".to_owned(),
                    dependency_status: "ready".to_owned(),
                    needs_attention: false,
                    primary_control: None,
                })
                .collect(),
            ..valid_snapshot()
        }
    }

    fn approval_snapshot() -> WorkspaceSnapshot {
        let mut snapshot = snapshot_with_two_tasks();
        snapshot.plan_approval = Some(PlanApprovalCard {
            revision_id: "revision-01".to_owned(),
            proposal_hash: "a".repeat(64),
            objective: "review exact plan authority ".repeat(30),
            nodes: vec![PlanNodeSummary {
                key: "node-01".to_owned(),
                title: "Runtime safety".to_owned(),
                objective: "Fail closed before input".to_owned(),
                provider: "fake".to_owned(),
                profile: "test".to_owned(),
                parallel_safety: "isolated".to_owned(),
                ..PlanNodeSummary::default()
            }],
            proposed_parallelism: 1,
            ..PlanApprovalCard::default()
        });
        snapshot
    }

    #[derive(Clone, Copy)]
    enum CollisionReview {
        Plan,
        Integration,
    }

    fn collision_review_snapshot(review: CollisionReview, raw_control: bool) -> WorkspaceSnapshot {
        let collision = if raw_control { "\u{1b}" } else { "[U+001B]" };
        let mut snapshot = snapshot_with_two_tasks();
        match review {
            CollisionReview::Plan => {
                snapshot.plan_approval = Some(PlanApprovalCard {
                    revision_id: "revision-collision-01".to_owned(),
                    proposal_hash: "d".repeat(64),
                    objective: format!("{collision}{}", " exact plan review".repeat(80)),
                    nodes: vec![PlanNodeSummary {
                        key: "node-collision-01".to_owned(),
                        title: "Review collision".to_owned(),
                        objective: "Reset stale readiness".to_owned(),
                        provider: "fake".to_owned(),
                        profile: "test".to_owned(),
                        parallel_safety: "isolated".to_owned(),
                        ..PlanNodeSummary::default()
                    }],
                    proposed_parallelism: 1,
                    ..PlanApprovalCard::default()
                });
            }
            CollisionReview::Integration => {
                snapshot.integration_approval = Some(IntegrationApprovalCard {
                    batch_id: "batch-collision-01".to_owned(),
                    preview_hash: "e".repeat(64),
                    base_revision: "f".repeat(40),
                    destination: format!(
                        ".colay/integration/{collision}{}",
                        "exact-preview".repeat(80)
                    ),
                    sources: vec![IntegrationSourceSummary {
                        task_id: "task-a".to_owned(),
                        checkpoint_id: "checkpoint-collision-01".to_owned(),
                        verification_id: "verification-collision-01".to_owned(),
                        diff_sha256: "a".repeat(64),
                        changed_files: vec!["src/collision.rs".to_owned()],
                    }],
                    blockers: Vec::new(),
                    approvable: true,
                    resolution_available: false,
                });
            }
        }
        snapshot
    }

    fn submit_then_quit_events() -> ScriptedEvents {
        ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                key(KeyCode::Enter, KeyModifiers::NONE),
                key(KeyCode::Tab, KeyModifiers::NONE),
                key(KeyCode::Char('q'), KeyModifiers::NONE),
            ]
            .into_iter()
            .collect(),
        }
    }

    fn run_raw_feedback_dispatch<B: Backend>(
        terminal: &mut Terminal<B>,
        outcome: DispatchOutcome,
    ) -> Result<WorkspaceState, Box<dyn std::error::Error>> {
        let mut driver = ScriptedDispatchDriver {
            snapshot: valid_snapshot(),
            outcomes: [Ok(outcome)].into_iter().collect(),
            actions: Vec::new(),
        };
        let mut state = WorkspaceState::default();
        state.set_composer("submit raw feedback");

        assert_eq!(
            run_loop_with_state(
                &mut driver,
                terminal,
                &mut submit_then_quit_events(),
                &mut state,
            )?,
            WorkspaceExit::Quit
        );
        assert_eq!(driver.actions.len(), 1);
        Ok(state)
    }

    #[test]
    fn scheduled_events_advance_an_exact_virtual_refresh_clock() -> Result<(), io::Error> {
        let mut events = ScheduledEvents::new([(
            Duration::from_millis(205),
            key(KeyCode::Char('q'), KeyModifiers::NONE),
        )]);
        let started_at = events.now();

        for expected_elapsed in [50, 100, 150, 200] {
            assert!(!events.poll(INPUT_POLL_INTERVAL)?);
            assert_eq!(
                events.now().saturating_duration_since(started_at),
                Duration::from_millis(expected_elapsed)
            );
        }
        assert!(events.poll(INPUT_POLL_INTERVAL)?);
        assert_eq!(
            events.now().saturating_duration_since(started_at),
            Duration::from_millis(205)
        );
        assert!(matches!(events.read()?, Event::Key(_)));
        Ok(())
    }

    #[test]
    fn scripted_events_use_an_owned_fixed_virtual_clock() -> Result<(), io::Error> {
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [Event::FocusGained].into_iter().collect(),
        };
        let fixed_now = events.now();

        assert!(events.poll(Duration::from_secs(7))?);
        assert_eq!(events.read()?, Event::FocusGained);
        assert!(!events.poll(Duration::from_secs(11))?);
        assert_eq!(events.now(), fixed_now);
        events.clock.advance(Duration::from_hours(1));
        assert_eq!(events.now(), fixed_now + Duration::from_hours(1));
        Ok(())
    }

    #[test]
    fn manual_transport_withholds_completion_until_its_virtual_deadline()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        let request = WorkspaceRequest::Dispatch(WorkspaceAction::RequestIntegration);
        let operation_id = transport.submit(request)?;
        let expected_result =
            DispatchOutcome::Rejected(ActionFeedback::warning("integration is blocked"));
        transport.schedule_at(
            Duration::from_millis(200),
            WorkspaceCompletion::Dispatch {
                operation_id,
                result: Ok(expected_result.clone()),
            },
        );

        assert_eq!(transport.try_completion()?, None);
        clock.advance(Duration::from_millis(199));
        assert_eq!(transport.try_completion()?, None);
        clock.advance(Duration::from_millis(1));
        assert_eq!(
            transport.try_completion()?,
            Some(WorkspaceCompletion::Dispatch {
                operation_id,
                result: Ok(expected_result),
            })
        );
        assert_eq!(transport.try_completion()?, None);
        Ok(())
    }

    #[test]
    fn manual_transport_immediate_adapter_preserves_id_kind_and_result()
    -> Result<(), Box<dyn std::error::Error>> {
        let expected = DispatchOutcome::Rejected(ActionFeedback::warning("policy blocked"));
        let mut driver = ScriptedDispatchDriver {
            snapshot: valid_snapshot(),
            outcomes: [Ok(expected.clone())].into_iter().collect(),
            actions: Vec::new(),
        };
        let mut transport = ImmediateTransport::new(&mut driver);
        let request = WorkspaceRequest::Dispatch(WorkspaceAction::RequestIntegration);

        let operation_id = transport.submit(request.clone())?;
        let completion = transport
            .try_completion()?
            .ok_or("immediate completion is missing")?;

        assert!(completion.matches(operation_id, &request));
        assert_eq!(
            completion,
            WorkspaceCompletion::Dispatch {
                operation_id,
                result: Ok(expected),
            }
        );
        Ok(())
    }

    #[test]
    fn manual_transport_scheduled_events_advance_virtual_time_without_input()
    -> Result<(), io::Error> {
        let clock = VirtualClock::new();
        let mut events = ScheduledEvents::with_clock(clock.clone(), []);

        assert!(!events.poll(INPUT_POLL_INTERVAL)?);
        assert_eq!(clock.elapsed(), INPUT_POLL_INTERVAL);
        assert_eq!(events.now(), clock.now());
        Ok(())
    }

    #[test]
    fn pending_initial_refresh_renders_resizes_and_quits_without_waiting()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::from_millis(500),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        let frames = Arc::new(Mutex::new(Vec::new()));
        let mut terminal = Terminal::with_options(
            RecordingBackend::new(110, 30, clock.clone(), Arc::clone(&frames)),
            TerminalOptions {
                viewport: Viewport::Fixed(Rect::new(0, 0, 110, 30)),
            },
        )?;
        let mut events = ScheduledEvents::with_clock(
            clock.clone(),
            [
                (Duration::from_millis(100), Event::Resize(80, 20)),
                (
                    Duration::from_millis(25),
                    Event::Paste(" pasted".to_owned()),
                ),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.set_composer("retained draft");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );

        assert_eq!(clock.elapsed(), Duration::from_millis(175));
        assert_eq!(state.composer(), "retained draft pasted");
        assert_eq!(transport.submissions.len(), 1);
        assert_eq!(
            transport.submissions[0],
            (
                Duration::ZERO,
                WorkspaceOperationId::new(1),
                WorkspaceRequest::Refresh(WorkspaceCursor::default()),
            )
        );
        let frames = frames
            .lock()
            .map_err(|_| io::Error::other("frame log was poisoned"))?;
        assert!(
            frames.iter().any(|(at, size, _)| {
                *at == Duration::from_millis(100) && *size == Size::new(80, 20)
            }),
            "frames: {frames:?}"
        );
        assert_eq!(terminal.get_frame().area(), Rect::new(0, 0, 80, 20));
        let output = terminal
            .backend()
            .inner
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect::<String>();
        assert!(output.contains("Loading workspace"), "{output}");
        Ok(())
    }

    #[test]
    fn pending_periodic_refresh_keeps_focus_resize_and_redraw_live()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(500),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        let frames = Arc::new(Mutex::new(Vec::new()));
        let mut terminal = Terminal::with_options(
            RecordingBackend::new(110, 30, clock.clone(), Arc::clone(&frames)),
            TerminalOptions {
                viewport: Viewport::Fixed(Rect::new(0, 0, 110, 30)),
            },
        )?;
        let mut events = ScheduledEvents::with_clock(
            clock.clone(),
            [
                (
                    Duration::from_millis(225),
                    key(KeyCode::Enter, KeyModifiers::NONE),
                ),
                (
                    Duration::ZERO,
                    key_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat),
                ),
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (
                    Duration::ZERO,
                    key_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat),
                ),
                (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
                (Duration::from_millis(25), Event::Resize(80, 20)),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
                (
                    Duration::ZERO,
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.set_composer("never dispatch while refresh is pending");
        let initial_focus = state.focus();

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );

        assert_eq!(clock.elapsed(), Duration::from_millis(275));
        assert_ne!(state.focus(), initial_focus);
        assert_eq!(state.composer(), "never dispatch while refresh is pending");
        assert_eq!(transport.submission_attempts, 2);
        assert_eq!(transport.submissions.len(), 2);
        assert_eq!(transport.submissions[1].0, Duration::from_millis(200));
        let frames = frames
            .lock()
            .map_err(|_| io::Error::other("frame log was poisoned"))?;
        assert!(
            frames.iter().any(|(at, size, _)| {
                *at == Duration::from_millis(250) && *size == Size::new(80, 20)
            }),
            "frames: {frames:?}"
        );
        assert_eq!(terminal.get_frame().area(), Rect::new(0, 0, 80, 20));
        Ok(())
    }

    #[test]
    fn pending_dispatch_keeps_edit_resize_navigation_and_quit_live()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(500),
            WorkspaceCompletion::Dispatch {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(DispatchOutcome::Accepted(ActionFeedback::info(
                    "accepted after quit",
                ))),
            },
        );
        let frames = Arc::new(Mutex::new(Vec::new()));
        let mut terminal = Terminal::with_options(
            RecordingBackend::new(110, 30, clock.clone(), Arc::clone(&frames)),
            TerminalOptions {
                viewport: Viewport::Fixed(Rect::new(0, 0, 110, 30)),
            },
        )?;
        let mut events = ScheduledEvents::with_clock(
            clock.clone(),
            [
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('!'), KeyModifiers::NONE),
                ),
                (Duration::from_millis(25), Event::Resize(80, 20)),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Tab, KeyModifiers::NONE),
                ),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('q'), KeyModifiers::NONE),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.set_composer("send once");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );

        assert_eq!(clock.elapsed(), Duration::from_millis(100));
        assert_eq!(state.composer(), "send once!");
        assert_eq!(state.focus(), FocusPane::Tasks);
        assert_eq!(terminal.get_frame().area(), Rect::new(0, 0, 80, 20));
        let frames = frames
            .lock()
            .map_err(|_| io::Error::other("frame log was poisoned"))?;
        assert!(
            frames.iter().any(|(at, size, _)| {
                *at == Duration::from_millis(50) && *size == Size::new(80, 20)
            }),
            "frames: {frames:?}"
        );
        assert_eq!(
            transport.submissions,
            [
                (
                    Duration::ZERO,
                    WorkspaceOperationId::new(1),
                    WorkspaceRequest::Refresh(WorkspaceCursor::default()),
                ),
                (
                    Duration::ZERO,
                    WorkspaceOperationId::new(2),
                    WorkspaceRequest::Dispatch(WorkspaceAction::SubmitMessage {
                        target: ComposerTarget::Orchestrator,
                        content: "send once".to_owned(),
                    }),
                ),
            ]
        );
        let output = terminal
            .backend()
            .inner
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect::<String>();
        assert!(!output.contains("READ ONLY"), "{output}");
        Ok(())
    }

    #[test]
    fn repeat_enter_during_pending_dispatch_is_admitted_once()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(500),
            WorkspaceCompletion::Dispatch {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(DispatchOutcome::Accepted(ActionFeedback::info(
                    "accepted after quit",
                ))),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (
                    Duration::from_millis(25),
                    key_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat),
                ),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Tab, KeyModifiers::NONE),
                ),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('q'), KeyModifiers::NONE),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.set_composer("send once");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );

        assert_eq!(
            transport.submissions,
            [
                (
                    Duration::ZERO,
                    WorkspaceOperationId::new(1),
                    WorkspaceRequest::Refresh(WorkspaceCursor::default()),
                ),
                (
                    Duration::ZERO,
                    WorkspaceOperationId::new(2),
                    WorkspaceRequest::Dispatch(WorkspaceAction::SubmitMessage {
                        target: ComposerTarget::Orchestrator,
                        content: "send once".to_owned(),
                    }),
                ),
            ]
        );
        assert_eq!(state.composer(), "send once");
        assert_eq!(state.feedback(), None);
        Ok(())
    }

    #[test]
    fn late_dispatch_acceptance_preserves_newer_composer_edits()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(100),
            WorkspaceCompletion::Dispatch {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(DispatchOutcome::Accepted(ActionFeedback::info(
                    "accepted original",
                ))),
            },
        );
        transport.schedule_at(
            Duration::from_millis(150),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(3),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('!'), KeyModifiers::NONE),
                ),
                (Duration::from_millis(150), Event::FocusGained),
                (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Char('q'), KeyModifiers::NONE)),
            ],
        );
        let mut state = WorkspaceState::default();
        state.set_composer("original");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );

        assert_eq!(state.composer(), "original!");
        assert_eq!(
            state.feedback(),
            Some(&ActionFeedback::info("accepted original"))
        );
        assert_eq!(
            transport
                .submissions
                .iter()
                .map(|(_, _, request)| request.clone())
                .collect::<Vec<_>>(),
            [
                WorkspaceRequest::Refresh(WorkspaceCursor::default()),
                WorkspaceRequest::Dispatch(WorkspaceAction::SubmitMessage {
                    target: ComposerTarget::Orchestrator,
                    content: "original".to_owned(),
                }),
                WorkspaceRequest::Refresh(WorkspaceCursor::default()),
            ]
        );
        assert!(!rendered(&terminal).contains("READ ONLY"));
        Ok(())
    }

    #[test]
    fn unchanged_composer_clears_only_after_acceptance() -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(100),
            WorkspaceCompletion::Dispatch {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(DispatchOutcome::Accepted(ActionFeedback::info("accepted"))),
            },
        );
        transport.schedule_at(
            Duration::from_millis(100),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(3),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock.clone(),
            [
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (
                    Duration::from_millis(50),
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
                (
                    Duration::from_millis(75),
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.set_composer("clear after acceptance");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );

        assert_eq!(clock.elapsed(), Duration::from_millis(125));
        assert_eq!(state.composer(), "");
        assert_eq!(transport.submissions.len(), 3);
        Ok(())
    }

    #[test]
    fn accepted_dispatch_keeps_mutations_blocked_through_post_refresh()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(50),
            WorkspaceCompletion::Dispatch {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(DispatchOutcome::Accepted(ActionFeedback::info(
                    "accepted first",
                ))),
            },
        );
        transport.schedule_at(
            Duration::from_millis(200),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(3),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(500),
            WorkspaceCompletion::Dispatch {
                operation_id: WorkspaceOperationId::new(4),
                result: Ok(DispatchOutcome::Accepted(ActionFeedback::info(
                    "accepted second",
                ))),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (
                    Duration::from_millis(75),
                    key(KeyCode::Char('s'), KeyModifiers::NONE),
                ),
                (Duration::ZERO, key(KeyCode::Char('e'), KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Char('c'), KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Char('o'), KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Char('n'), KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Char('d'), KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (Duration::from_millis(150), Event::FocusGained),
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Char('q'), KeyModifiers::NONE)),
            ],
        );
        let mut state = WorkspaceState::default();
        state.set_composer("first");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );

        assert_eq!(state.composer(), "second");
        assert_eq!(
            transport
                .submissions
                .iter()
                .map(|(_, _, request)| request.clone())
                .collect::<Vec<_>>(),
            [
                WorkspaceRequest::Refresh(WorkspaceCursor::default()),
                WorkspaceRequest::Dispatch(WorkspaceAction::SubmitMessage {
                    target: ComposerTarget::Orchestrator,
                    content: "first".to_owned(),
                }),
                WorkspaceRequest::Refresh(WorkspaceCursor::default()),
                WorkspaceRequest::Dispatch(WorkspaceAction::SubmitMessage {
                    target: ComposerTarget::Orchestrator,
                    content: "second".to_owned(),
                }),
            ]
        );
        Ok(())
    }

    #[test]
    fn pending_post_dispatch_refresh_keeps_paste_resize_and_quit_live()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(50),
            WorkspaceCompletion::Dispatch {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(DispatchOutcome::Accepted(ActionFeedback::info("accepted"))),
            },
        );
        transport.schedule_at(
            Duration::from_millis(500),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(3),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        let frames = Arc::new(Mutex::new(Vec::new()));
        let mut terminal = Terminal::with_options(
            RecordingBackend::new(110, 30, clock.clone(), Arc::clone(&frames)),
            TerminalOptions {
                viewport: Viewport::Fixed(Rect::new(0, 0, 110, 30)),
            },
        )?;
        let mut events = ScheduledEvents::with_clock(
            clock.clone(),
            [
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('!'), KeyModifiers::NONE),
                ),
                (
                    Duration::from_millis(50),
                    Event::Paste(" pasted".to_owned()),
                ),
                (Duration::from_millis(25), Event::Resize(80, 20)),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Tab, KeyModifiers::NONE),
                ),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('q'), KeyModifiers::NONE),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.set_composer("submitted");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(clock.elapsed(), Duration::from_millis(150));
        assert_eq!(state.composer(), "submitted! pasted");
        assert_eq!(terminal.get_frame().area(), Rect::new(0, 0, 80, 20));
        assert_eq!(transport.submissions.len(), 3);
        assert_eq!(transport.completions.len(), 1);
        let frames = frames
            .lock()
            .map_err(|_| io::Error::other("frame log was poisoned"))?;
        assert!(
            frames.iter().any(|(at, size, output)| {
                *at == Duration::from_millis(100)
                    && *size == Size::new(80, 20)
                    && output.contains("submitted! pasted")
            }),
            "frames: {frames:?}"
        );
        Ok(())
    }

    #[test]
    fn post_dispatch_completion_is_applied_before_a_ready_quit_event()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        let mut recovered = valid_snapshot();
        recovered.repository = "post-dispatch-completion-applied".to_owned();
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(snapshot_with_two_tasks())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(50),
            WorkspaceCompletion::Dispatch {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(DispatchOutcome::Accepted(ActionFeedback::info("accepted"))),
            },
        );
        transport.schedule_at(
            Duration::from_millis(100),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(3),
                result: Ok(Box::new(recovered)),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (
                    Duration::from_millis(100),
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.set_composer("submitted");
        state.select_task(Some("task-a".to_owned()));

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.selected_task(), None);
        assert_eq!(transport.completions.len(), 0);
        Ok(())
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn post_accept_refresh_failure_degrades_before_another_submit()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(50),
            WorkspaceCompletion::Dispatch {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(DispatchOutcome::Accepted(ActionFeedback::info(
                    "accepted first",
                ))),
            },
        );
        transport.schedule_at(
            Duration::from_millis(100),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(3),
                result: Err(DriverError::new("post-accept projection unavailable")),
            },
        );
        transport.schedule_at(
            Duration::from_millis(325),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(4),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(500),
            WorkspaceCompletion::Dispatch {
                operation_id: WorkspaceOperationId::new(5),
                result: Ok(DispatchOutcome::Accepted(ActionFeedback::info(
                    "accepted second",
                ))),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (
                    Duration::from_millis(125),
                    key(KeyCode::Char('s'), KeyModifiers::NONE),
                ),
                (Duration::ZERO, key(KeyCode::Char('e'), KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Char('c'), KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Char('o'), KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Char('n'), KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Char('d'), KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (Duration::from_millis(225), Event::FocusGained),
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Char('q'), KeyModifiers::NONE)),
            ],
        );
        let mut state = WorkspaceState::default();
        state.set_composer("first");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );

        assert_eq!(state.composer(), "second");
        assert_eq!(
            transport
                .submissions
                .iter()
                .filter_map(|(at, _, request)| {
                    matches!(request, WorkspaceRequest::Dispatch(_)).then_some(*at)
                })
                .collect::<Vec<_>>(),
            [Duration::ZERO, Duration::from_millis(350)]
        );
        assert_eq!(
            transport
                .submissions
                .iter()
                .filter_map(|(_, _, request)| match request {
                    WorkspaceRequest::Dispatch(action) => Some(action.clone()),
                    WorkspaceRequest::Refresh(_) | WorkspaceRequest::SelectionChanged(_) => None,
                })
                .collect::<Vec<_>>(),
            [
                WorkspaceAction::SubmitMessage {
                    target: ComposerTarget::Orchestrator,
                    content: "first".to_owned(),
                },
                WorkspaceAction::SubmitMessage {
                    target: ComposerTarget::Orchestrator,
                    content: "second".to_owned(),
                },
            ]
        );
        assert!(!rendered(&terminal).contains("READ ONLY"));
        Ok(())
    }

    #[test]
    fn rejected_dispatch_allows_an_explicit_retry() -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(50),
            WorkspaceCompletion::Dispatch {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(DispatchOutcome::Rejected(ActionFeedback::warning(
                    "policy rejected",
                ))),
            },
        );
        transport.schedule_at(
            Duration::from_millis(100),
            WorkspaceCompletion::Dispatch {
                operation_id: WorkspaceOperationId::new(3),
                result: Ok(DispatchOutcome::Accepted(ActionFeedback::info(
                    "accepted on retry",
                ))),
            },
        );
        transport.schedule_at(
            Duration::from_millis(100),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(4),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (
                    Duration::from_millis(75),
                    key(KeyCode::Enter, KeyModifiers::NONE),
                ),
                (Duration::from_millis(50), Event::FocusGained),
                (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Char('q'), KeyModifiers::NONE)),
            ],
        );
        let mut state = WorkspaceState::default();
        state.set_composer("retry this exact draft");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );

        assert_eq!(state.composer(), "");
        assert_eq!(
            state.feedback(),
            Some(&ActionFeedback::info("accepted on retry"))
        );
        assert_eq!(
            transport
                .submissions
                .iter()
                .filter_map(|(_, _, request)| match request {
                    WorkspaceRequest::Dispatch(action) => Some(action.clone()),
                    WorkspaceRequest::Refresh(_) | WorkspaceRequest::SelectionChanged(_) => None,
                })
                .collect::<Vec<_>>(),
            [
                WorkspaceAction::SubmitMessage {
                    target: ComposerTarget::Orchestrator,
                    content: "retry this exact draft".to_owned(),
                },
                WorkspaceAction::SubmitMessage {
                    target: ComposerTarget::Orchestrator,
                    content: "retry this exact draft".to_owned(),
                },
            ]
        );
        assert_eq!(transport.submissions.len(), 4);
        Ok(())
    }

    #[test]
    fn accepted_feedback_provenance_survives_the_mandatory_refresh()
    -> Result<(), Box<dyn std::error::Error>> {
        for authoritative_feedback in [
            ActionFeedback::info(INITIAL_REFRESH_PENDING_REASON),
            ActionFeedback::warning(REFRESH_PENDING_RETRY),
            ActionFeedback::warning(OPERATION_PENDING_RETRY),
        ] {
            let clock = VirtualClock::new();
            let mut transport = ManualTransport::new(clock.clone());
            transport.schedule_at(
                Duration::ZERO,
                WorkspaceCompletion::Refresh {
                    operation_id: WorkspaceOperationId::new(1),
                    result: Ok(Box::new(valid_snapshot())),
                },
            );
            transport.schedule_at(
                Duration::from_millis(50),
                WorkspaceCompletion::Dispatch {
                    operation_id: WorkspaceOperationId::new(2),
                    result: Ok(DispatchOutcome::Accepted(authoritative_feedback.clone())),
                },
            );
            transport.schedule_at(
                Duration::from_millis(100),
                WorkspaceCompletion::Refresh {
                    operation_id: WorkspaceOperationId::new(3),
                    result: Ok(Box::new(valid_snapshot())),
                },
            );
            let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
            let mut events = ScheduledEvents::with_clock(
                clock,
                [
                    (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                    (Duration::from_millis(125), Event::FocusGained),
                    (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
                    (Duration::ZERO, key(KeyCode::Char('q'), KeyModifiers::NONE)),
                ],
            );
            let mut state = WorkspaceState::default();
            state.set_composer("accepted feedback collision");

            assert_eq!(
                run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
                WorkspaceExit::Quit
            );
            assert_eq!(
                state.feedback(),
                Some(&authoritative_feedback),
                "accepted feedback lost across mandatory refresh: {authoritative_feedback:?}"
            );
            assert_eq!(transport.submissions.len(), 3);
        }
        Ok(())
    }

    #[test]
    fn post_dispatch_busy_notice_restores_distinct_authoritative_feedback()
    -> Result<(), Box<dyn std::error::Error>> {
        let authoritative_feedback = ActionFeedback::info("durably accepted");
        assert_post_dispatch_busy_notice_restores(&authoritative_feedback)
    }

    #[test]
    fn post_dispatch_busy_notice_does_not_steal_same_value_authoritative_feedback()
    -> Result<(), Box<dyn std::error::Error>> {
        let authoritative_feedback = ActionFeedback::warning(REFRESH_PENDING_RETRY);
        assert_post_dispatch_busy_notice_restores(&authoritative_feedback)
    }

    fn assert_post_dispatch_busy_notice_restores(
        authoritative_feedback: &ActionFeedback,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(50),
            WorkspaceCompletion::Dispatch {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(DispatchOutcome::Accepted(authoritative_feedback.clone())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(100),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(3),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('x'), KeyModifiers::NONE),
                ),
                (
                    Duration::from_millis(50),
                    key(KeyCode::Enter, KeyModifiers::NONE),
                ),
                (Duration::from_millis(50), Event::FocusGained),
                (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Char('q'), KeyModifiers::NONE)),
            ],
        );
        let mut state = WorkspaceState::default();
        state.set_composer("retain draft");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.feedback(), Some(authoritative_feedback));
        assert_eq!(state.composer(), "retain draftx");
        assert_eq!(
            transport
                .submissions
                .iter()
                .filter(|(_, _, request)| matches!(request, WorkspaceRequest::Dispatch(_)))
                .count(),
            1
        );
        Ok(())
    }

    #[test]
    fn repeated_transient_feedback_restores_original_and_never_replaces_newer_authority() {
        let original = ActionFeedback::info("original authoritative feedback");
        let newer = ActionFeedback::error("newer authoritative feedback");
        let first_notice = ActionFeedback::warning(REFRESH_PENDING_RETRY);
        let repeated_notice = ActionFeedback::warning(OPERATION_PENDING_RETRY);
        let mut state = WorkspaceState::default();
        let mut safety = RuntimeSafety::default();
        state.set_feedback(original.clone());

        assert!(set_runtime_transient_feedback(
            &mut state,
            &mut safety,
            first_notice
        ));
        assert!(set_runtime_transient_feedback(
            &mut state,
            &mut safety,
            repeated_notice
        ));
        assert!(clear_runtime_transient_feedback(&mut state, &mut safety));
        assert_eq!(state.feedback(), Some(&original));

        assert!(set_runtime_transient_feedback(
            &mut state,
            &mut safety,
            ActionFeedback::warning(REFRESH_PENDING_RETRY)
        ));
        assert!(set_authoritative_feedback(
            &mut state,
            &mut safety,
            newer.clone()
        ));
        assert!(!clear_runtime_transient_feedback(&mut state, &mut safety));
        assert_eq!(state.feedback(), Some(&newer));
    }

    #[test]
    fn rejected_feedback_provenance_survives_the_periodic_refresh()
    -> Result<(), Box<dyn std::error::Error>> {
        for authoritative_feedback in [
            ActionFeedback::info(INITIAL_REFRESH_PENDING_REASON),
            ActionFeedback::warning(REFRESH_PENDING_RETRY),
            ActionFeedback::warning(OPERATION_PENDING_RETRY),
        ] {
            let clock = VirtualClock::new();
            let mut transport = ManualTransport::new(clock.clone());
            transport.schedule_at(
                Duration::ZERO,
                WorkspaceCompletion::Refresh {
                    operation_id: WorkspaceOperationId::new(1),
                    result: Ok(Box::new(valid_snapshot())),
                },
            );
            transport.schedule_at(
                Duration::from_millis(50),
                WorkspaceCompletion::Dispatch {
                    operation_id: WorkspaceOperationId::new(2),
                    result: Ok(DispatchOutcome::Rejected(authoritative_feedback.clone())),
                },
            );
            transport.schedule_at(
                Duration::from_millis(250),
                WorkspaceCompletion::Refresh {
                    operation_id: WorkspaceOperationId::new(3),
                    result: Ok(Box::new(valid_snapshot())),
                },
            );
            let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
            let mut events = ScheduledEvents::with_clock(
                clock,
                [
                    (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                    (Duration::from_millis(275), Event::FocusGained),
                    (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
                    (Duration::ZERO, key(KeyCode::Char('q'), KeyModifiers::NONE)),
                ],
            );
            let mut state = WorkspaceState::default();
            state.set_composer("rejected feedback collision");

            assert_eq!(
                run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
                WorkspaceExit::Quit
            );
            assert_eq!(
                state.feedback(),
                Some(&authoritative_feedback),
                "rejected feedback lost across periodic refresh: {authoritative_feedback:?}"
            );
            assert_eq!(transport.submissions.len(), 3);
        }
        Ok(())
    }

    #[test]
    fn dispatch_disconnect_is_sticky_across_valid_refreshes()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        transport.schedule_error_at(
            Duration::from_millis(50),
            DriverError::new("completion channel disconnected"),
        );
        transport.schedule_at(
            Duration::from_millis(250),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(3),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(500),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(4),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (
                    Duration::from_millis(525),
                    key(KeyCode::Enter, KeyModifiers::NONE),
                ),
                (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Char('q'), KeyModifiers::NONE)),
            ],
        );
        let mut state = WorkspaceState::default();
        state.set_composer("preserve this exact draft");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );

        assert_eq!(state.composer(), "preserve this exact draft");
        assert_eq!(
            transport
                .submissions
                .iter()
                .map(|(_, _, request)| request.clone())
                .collect::<Vec<_>>(),
            [
                WorkspaceRequest::Refresh(WorkspaceCursor::default()),
                WorkspaceRequest::Dispatch(WorkspaceAction::SubmitMessage {
                    target: ComposerTarget::Orchestrator,
                    content: "preserve this exact draft".to_owned(),
                }),
                WorkspaceRequest::Refresh(WorkspaceCursor::default()),
                WorkspaceRequest::Refresh(WorkspaceCursor::default()),
            ]
        );
        assert!(state.feedback().is_some_and(|feedback| {
            feedback.message.contains("completion channel disconnected")
        }));
        assert!(rendered(&terminal).contains("READ ONLY"));
        Ok(())
    }

    #[test]
    fn repeated_sticky_refresh_failure_cannot_starve_dirty_draft_quit_warning()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut snapshot = valid_snapshot();
        let mut state = WorkspaceState::default();
        state.set_composer("preserve this uncertain draft");
        let mut safety = RuntimeSafety::default();

        assert!(latch_mutation_uncertainty(
            &mut snapshot,
            &mut state,
            &mut safety,
            "dispatch acceptance is uncertain",
            "completion channel disconnected",
        ));
        let first_quit = state.handle_key(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &snapshot,
            Rect::new(0, 0, 110, 30),
        );
        let UiEffect::Feedback(warning) = first_quit else {
            return Err(
                io::Error::other("first dirty-draft quit press did not produce a warning").into(),
            );
        };
        assert!(set_authoritative_feedback(
            &mut state,
            &mut safety,
            warning.clone()
        ));
        assert!(state.dirty_draft_quit_confirmation_armed());

        assert!(!degrade_for_refresh(
            &mut snapshot,
            &mut state,
            &mut safety,
            "workspace refresh failed",
            "workspace transport is unavailable",
        ));
        assert_eq!(state.feedback(), Some(&warning));
        assert!(state.dirty_draft_quit_confirmation_armed());
        assert!(matches!(
            state.handle_key(
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                &snapshot,
                Rect::new(0, 0, 110, 30),
            ),
            UiEffect::Dispatch(super::PreparedAction {
                action: WorkspaceAction::Quit,
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn repeated_recoverable_refresh_failure_cannot_starve_dirty_draft_quit_warning()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut snapshot = valid_snapshot();
        let mut state = WorkspaceState::default();
        state.set_composer("preserve this offline draft");
        let mut safety = RuntimeSafety::default();

        assert!(degrade_for_refresh(
            &mut snapshot,
            &mut state,
            &mut safety,
            "workspace refresh failed",
            "completion channel disconnected",
        ));
        let first_quit = state.handle_key(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &snapshot,
            Rect::new(0, 0, 110, 30),
        );
        let UiEffect::Feedback(warning) = first_quit else {
            return Err(
                io::Error::other("first dirty-draft quit press did not produce a warning").into(),
            );
        };
        assert!(set_authoritative_feedback(
            &mut state,
            &mut safety,
            warning.clone()
        ));

        assert!(degrade_for_refresh(
            &mut snapshot,
            &mut state,
            &mut safety,
            "workspace refresh failed",
            "workspace transport is unavailable",
        ));
        assert_eq!(state.feedback(), Some(&warning));
        assert!(state.dirty_draft_quit_confirmation_armed());
        assert!(matches!(
            state.handle_key(
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                &snapshot,
                Rect::new(0, 0, 110, 30),
            ),
            UiEffect::Dispatch(super::PreparedAction {
                action: WorkspaceAction::Quit,
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn successful_refresh_under_sticky_uncertainty_preserves_dirty_draft_quit_warning()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut snapshot = valid_snapshot();
        let mut state = WorkspaceState::default();
        state.set_composer("preserve this uncertain draft");
        let mut safety = RuntimeSafety::default();

        assert!(latch_mutation_uncertainty(
            &mut snapshot,
            &mut state,
            &mut safety,
            "dispatch acceptance is uncertain",
            "completion channel disconnected",
        ));
        let first_quit = state.handle_key(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &snapshot,
            Rect::new(0, 0, 110, 30),
        );
        let UiEffect::Feedback(warning) = first_quit else {
            return Err(
                io::Error::other("first dirty-draft quit press did not produce a warning").into(),
            );
        };
        assert!(set_authoritative_feedback(
            &mut state,
            &mut safety,
            warning.clone()
        ));

        assert!(!apply_refresh_result(
            Ok(valid_snapshot()),
            &mut snapshot,
            &mut state,
            &mut safety,
        ));
        assert_eq!(state.feedback(), Some(&warning));
        assert!(state.dirty_draft_quit_confirmation_armed());
        assert!(snapshot.read_only_reason.is_some());
        assert!(matches!(
            state.handle_key(
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                &snapshot,
                Rect::new(0, 0, 110, 30),
            ),
            UiEffect::Dispatch(super::PreparedAction {
                action: WorkspaceAction::Quit,
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn pending_selection_keeps_resize_composer_and_quit_live()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(snapshot_with_two_tasks())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(500),
            WorkspaceCompletion::SelectionChanged {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(()),
            },
        );
        let frames = Arc::new(Mutex::new(Vec::new()));
        let mut terminal = Terminal::with_options(
            RecordingBackend::new(110, 30, clock.clone(), Arc::clone(&frames)),
            TerminalOptions {
                viewport: Viewport::Fixed(Rect::new(0, 0, 110, 30)),
            },
        )?;
        let mut events = ScheduledEvents::with_clock(
            clock.clone(),
            [
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Down, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (
                    Duration::ZERO,
                    key_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat),
                ),
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (
                    Duration::ZERO,
                    key_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat),
                ),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('!'), KeyModifiers::NONE),
                ),
                (Duration::from_millis(25), Event::Resize(80, 20)),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
            ],
        );
        let snapshot = snapshot_with_two_tasks();
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-a".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_composer("/tasks");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );

        assert_eq!(clock.elapsed(), Duration::from_millis(100));
        assert_eq!(state.selected_task(), Some("task-b"));
        assert_eq!(state.composer(), "/tasks!");
        assert_eq!(terminal.get_frame().area(), Rect::new(0, 0, 80, 20));
        assert_eq!(transport.submission_attempts, 2);
        assert_eq!(
            transport
                .submissions
                .iter()
                .map(|(_, _, request)| request.clone())
                .collect::<Vec<_>>(),
            [
                WorkspaceRequest::Refresh(WorkspaceCursor::default()),
                WorkspaceRequest::SelectionChanged(Some("task-b".to_owned())),
            ]
        );
        let frames = frames
            .lock()
            .map_err(|_| io::Error::other("frame log was poisoned"))?;
        assert!(
            frames.iter().any(|(at, size, _)| {
                *at == Duration::from_millis(50) && *size == Size::new(80, 20)
            }),
            "frames: {frames:?}"
        );
        Ok(())
    }

    #[test]
    fn selection_success_clears_only_the_unchanged_tasks_command()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = snapshot_with_two_tasks();
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(snapshot.clone())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(100),
            WorkspaceCompletion::SelectionChanged {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(()),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Down, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (
                    Duration::from_millis(125),
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
                (
                    Duration::ZERO,
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-a".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_composer("/tasks");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.selected_task(), Some("task-b"));
        assert_eq!(state.composer(), "");

        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(snapshot.clone())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(100),
            WorkspaceCompletion::SelectionChanged {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(()),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Down, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('!'), KeyModifiers::NONE),
                ),
                (Duration::from_millis(100), Event::FocusGained),
                (
                    Duration::ZERO,
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
                (
                    Duration::ZERO,
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-a".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_composer("/tasks");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.selected_task(), Some("task-b"));
        assert_eq!(state.composer(), "/tasks!");
        Ok(())
    }

    #[test]
    fn selection_success_clears_runtime_owned_busy_feedback()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = snapshot_with_two_tasks();
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(snapshot.clone())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(100),
            WorkspaceCompletion::SelectionChanged {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(()),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock.clone(),
            [
                (Duration::ZERO, key(KeyCode::Down, KeyModifiers::NONE)),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Down, KeyModifiers::NONE),
                ),
                (
                    Duration::from_millis(100),
                    key(KeyCode::Char('q'), KeyModifiers::NONE),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-a".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_focus(FocusPane::Tasks);

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(clock.elapsed(), Duration::from_millis(125));
        assert_eq!(state.selected_task(), Some("task-b"));
        assert_eq!(state.feedback(), None);
        assert_eq!(
            transport
                .submissions
                .iter()
                .filter_map(|(_, _, request)| match request {
                    WorkspaceRequest::SelectionChanged(task_id) => Some(task_id.clone()),
                    WorkspaceRequest::Refresh(_) | WorkspaceRequest::Dispatch(_) => None,
                })
                .collect::<Vec<_>>(),
            [Some("task-b".to_owned())]
        );
        Ok(())
    }

    #[test]
    fn selection_failure_restores_task_but_preserves_newer_draft_and_target()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        let snapshot = snapshot_with_two_tasks();
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(snapshot.clone())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(100),
            WorkspaceCompletion::SelectionChanged {
                operation_id: WorkspaceOperationId::new(2),
                result: Err(DriverError::new("selection response lost")),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Down, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('!'), KeyModifiers::NONE),
                ),
                (
                    Duration::ZERO,
                    key(KeyCode::Char('t'), KeyModifiers::CONTROL),
                ),
                (Duration::ZERO, key(KeyCode::Char('a'), KeyModifiers::NONE)),
                (Duration::from_millis(100), Event::FocusGained),
                (
                    Duration::ZERO,
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
                (
                    Duration::ZERO,
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-a".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_composer("/tasks");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.selected_task(), Some("task-a"));
        assert_eq!(state.composer(), "/tasks!");
        assert_eq!(state.composer_target(), &ComposerTarget::AllRunning);
        assert!(rendered(&terminal).contains("READ ONLY"));
        Ok(())
    }

    #[test]
    fn busy_refresh_rejects_mutation_without_losing_the_draft()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(500),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [
                (
                    Duration::from_millis(225),
                    key(KeyCode::Enter, KeyModifiers::NONE),
                ),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
                (
                    Duration::ZERO,
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.set_composer("do not queue this draft");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.composer(), "do not queue this draft");
        assert_eq!(
            transport
                .submissions
                .iter()
                .map(|(_, _, request)| request.clone())
                .collect::<Vec<_>>(),
            [
                WorkspaceRequest::Refresh(WorkspaceCursor::default()),
                WorkspaceRequest::Refresh(WorkspaceCursor::default()),
            ]
        );
        Ok(())
    }

    #[test]
    fn busy_operation_blocks_administration_but_not_local_overlays()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        let snapshot = snapshot_with_two_tasks();
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(snapshot.clone())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(500),
            WorkspaceCompletion::SelectionChanged {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(()),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [
                (Duration::ZERO, key(KeyCode::Down, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::F(1), KeyModifiers::NONE)),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
                (
                    Duration::ZERO,
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-a".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_focus(FocusPane::Tasks);
        state.set_composer("/admin");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.overlay(), Some(&Overlay::Help));
        assert_eq!(state.composer(), "/admin");
        assert_eq!(
            transport
                .submissions
                .iter()
                .map(|(_, _, request)| request.clone())
                .collect::<Vec<_>>(),
            [
                WorkspaceRequest::Refresh(WorkspaceCursor::default()),
                WorkspaceRequest::SelectionChanged(Some("task-b".to_owned())),
            ]
        );
        Ok(())
    }

    #[test]
    fn worker_disconnect_classifies_read_and_mutation_failures_separately()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        transport.schedule_error_at(
            Duration::from_millis(225),
            DriverError::new("read worker disconnected"),
        );
        transport.schedule_at(
            Duration::from_millis(450),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(3),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [(
                Duration::from_millis(460),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            )],
        );
        let mut state = WorkspaceState::default();

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.feedback(), None);
        assert!(!rendered(&terminal).contains("READ ONLY"));
        assert_eq!(transport.submissions.len(), 3);

        let snapshot = snapshot_with_two_tasks();
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(snapshot.clone())),
            },
        );
        transport.schedule_error_at(
            Duration::from_millis(100),
            DriverError::new("mutation worker disconnected"),
        );
        transport.schedule_at(
            Duration::from_millis(200),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(3),
                result: Ok(Box::new(snapshot.clone())),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [
                (Duration::ZERO, key(KeyCode::Down, KeyModifiers::NONE)),
                (
                    Duration::from_millis(250),
                    key(KeyCode::Char('q'), KeyModifiers::NONE),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-a".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_focus(FocusPane::Tasks);

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.selected_task(), Some("task-a"));
        assert!(rendered(&terminal).contains("READ ONLY"));
        assert_eq!(transport.submissions.len(), 3);
        Ok(())
    }

    #[test]
    fn wrong_operation_id_or_kind_fails_closed() -> Result<(), Box<dyn std::error::Error>> {
        enum ProtocolFault {
            WrongId,
            WrongKind,
        }

        for fault in [ProtocolFault::WrongId, ProtocolFault::WrongKind] {
            let snapshot = snapshot_with_two_tasks();
            let clock = VirtualClock::new();
            let mut transport = ManualTransport::new(clock.clone());
            transport.schedule_at(
                Duration::ZERO,
                WorkspaceCompletion::Refresh {
                    operation_id: WorkspaceOperationId::new(1),
                    result: Ok(Box::new(snapshot.clone())),
                },
            );
            let completion = match fault {
                ProtocolFault::WrongId => WorkspaceCompletion::SelectionChanged {
                    operation_id: WorkspaceOperationId::new(99),
                    result: Ok(()),
                },
                ProtocolFault::WrongKind => WorkspaceCompletion::Dispatch {
                    operation_id: WorkspaceOperationId::new(2),
                    result: Ok(DispatchOutcome::Accepted(ActionFeedback::info(
                        "must not be applied",
                    ))),
                },
            };
            transport.schedule_at(Duration::from_millis(100), completion);
            let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
            let mut events = ScheduledEvents::with_clock(
                clock,
                [
                    (Duration::ZERO, key(KeyCode::Down, KeyModifiers::NONE)),
                    (
                        Duration::from_millis(125),
                        key(KeyCode::Char('q'), KeyModifiers::NONE),
                    ),
                ],
            );
            let mut state = WorkspaceState::default();
            state.select_task(Some("task-a".to_owned()));
            state.reconcile_snapshot(&snapshot);
            state.set_focus(FocusPane::Tasks);

            assert_eq!(
                run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
                WorkspaceExit::Quit
            );
            assert_eq!(state.selected_task(), Some("task-a"));
            assert!(rendered(&terminal).contains("READ ONLY"));
            assert_eq!(transport.submissions.len(), 2);
        }
        Ok(())
    }

    #[test]
    fn periodic_refresh_wrong_id_or_kind_recovers_after_valid_refresh()
    -> Result<(), Box<dyn std::error::Error>> {
        #[derive(Debug)]
        enum ProtocolFault {
            WrongId,
            WrongKind,
        }

        for fault in [ProtocolFault::WrongId, ProtocolFault::WrongKind] {
            let snapshot = snapshot_with_two_tasks();
            let mut recovery_snapshot = snapshot.clone();
            recovery_snapshot.session_title = "read-recovered".to_owned();
            let clock = VirtualClock::new();
            let mut transport = ManualTransport::new(clock.clone());
            transport.schedule_at(
                Duration::ZERO,
                WorkspaceCompletion::Refresh {
                    operation_id: WorkspaceOperationId::new(1),
                    result: Ok(Box::new(snapshot.clone())),
                },
            );
            let malformed_completion = match fault {
                ProtocolFault::WrongId => WorkspaceCompletion::Refresh {
                    operation_id: WorkspaceOperationId::new(99),
                    result: Ok(Box::new(snapshot.clone())),
                },
                ProtocolFault::WrongKind => WorkspaceCompletion::SelectionChanged {
                    operation_id: WorkspaceOperationId::new(2),
                    result: Ok(()),
                },
            };
            transport.schedule_at(Duration::from_millis(225), malformed_completion);
            transport.schedule_at(
                Duration::from_millis(450),
                WorkspaceCompletion::Refresh {
                    operation_id: WorkspaceOperationId::new(3),
                    result: Ok(Box::new(recovery_snapshot)),
                },
            );
            let frames = Arc::new(Mutex::new(Vec::new()));
            let mut terminal = Terminal::with_options(
                RecordingBackend::new(110, 30, clock.clone(), Arc::clone(&frames)),
                TerminalOptions {
                    viewport: Viewport::Fixed(Rect::new(0, 0, 110, 30)),
                },
            )?;
            let mut events = ScheduledEvents::with_clock(
                clock,
                [(
                    Duration::from_millis(550),
                    key(KeyCode::Char('q'), KeyModifiers::NONE),
                )],
            );
            let mut state = WorkspaceState::default();
            state.select_task(Some("task-a".to_owned()));
            state.reconcile_snapshot(&snapshot);
            state.set_focus(FocusPane::Tasks);

            assert_eq!(
                run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
                WorkspaceExit::Quit
            );
            assert_eq!(state.feedback(), None, "{fault:?}");
            assert_eq!(transport.completions.len(), 0, "{fault:?}");
            let output = terminal
                .backend()
                .inner
                .buffer()
                .content()
                .iter()
                .map(Cell::symbol)
                .collect::<String>();
            assert!(!output.contains("READ ONLY"), "{fault:?}: {output}");
            assert!(output.contains("read-recovered"), "{fault:?}: {output}");
            let frames = frames
                .lock()
                .map_err(|_| io::Error::other("frame log was poisoned"))?;
            assert!(
                frames.iter().any(|(at, _, output)| {
                    *at >= Duration::from_millis(225)
                        && *at < Duration::from_millis(450)
                        && output.contains("READ ONLY")
                }),
                "{fault:?}: degraded frame missing: {frames:?}"
            );
            assert_eq!(transport.submissions.len(), 3, "{fault:?}");
            assert!(
                transport
                    .submissions
                    .iter()
                    .all(|(_, _, request)| matches!(request, WorkspaceRequest::Refresh(_))),
                "{fault:?}: {:?}",
                transport.submissions
            );
        }
        Ok(())
    }

    #[test]
    fn dispatch_wrong_id_or_kind_stays_sticky_after_valid_refresh()
    -> Result<(), Box<dyn std::error::Error>> {
        #[derive(Debug)]
        enum ProtocolFault {
            WrongId,
            WrongKind,
        }

        for fault in [ProtocolFault::WrongId, ProtocolFault::WrongKind] {
            let snapshot = snapshot_with_two_tasks();
            let mut recovery_snapshot = snapshot.clone();
            recovery_snapshot.session_title = "mutation-applied".to_owned();
            let clock = VirtualClock::new();
            let mut transport = ManualTransport::new(clock.clone());
            transport.schedule_at(
                Duration::ZERO,
                WorkspaceCompletion::Refresh {
                    operation_id: WorkspaceOperationId::new(1),
                    result: Ok(Box::new(snapshot.clone())),
                },
            );
            let malformed_completion = match fault {
                ProtocolFault::WrongId => WorkspaceCompletion::Dispatch {
                    operation_id: WorkspaceOperationId::new(99),
                    result: Ok(DispatchOutcome::Accepted(ActionFeedback::info(
                        "must not be applied",
                    ))),
                },
                ProtocolFault::WrongKind => WorkspaceCompletion::SelectionChanged {
                    operation_id: WorkspaceOperationId::new(2),
                    result: Ok(()),
                },
            };
            transport.schedule_at(Duration::from_millis(100), malformed_completion);
            transport.schedule_at(
                Duration::from_millis(200),
                WorkspaceCompletion::Refresh {
                    operation_id: WorkspaceOperationId::new(3),
                    result: Ok(Box::new(recovery_snapshot)),
                },
            );
            let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
            let mut events = ScheduledEvents::with_clock(
                clock,
                [
                    (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                    (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
                    (
                        Duration::from_millis(300),
                        key(KeyCode::Char('q'), KeyModifiers::NONE),
                    ),
                ],
            );
            let mut state = WorkspaceState::default();
            state.set_composer("keep this draft");

            assert_eq!(
                run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
                WorkspaceExit::Quit
            );
            assert_eq!(state.composer(), "keep this draft", "{fault:?}");
            assert_eq!(transport.completions.len(), 0, "{fault:?}");
            let Some(feedback) = state.feedback() else {
                return Err(io::Error::other(format!(
                    "{fault:?}: sticky fault feedback was missing"
                ))
                .into());
            };
            assert!(
                feedback
                    .message
                    .contains("dispatch acceptance is uncertain"),
                "{fault:?}: {feedback:?}"
            );
            assert!(
                !feedback.message.contains("must not be applied"),
                "{fault:?}"
            );
            let output = rendered(&terminal);
            assert!(output.contains("READ ONLY"), "{fault:?}: {output}");
            assert!(output.contains("mutation-applied"), "{fault:?}: {output}");
            assert_eq!(transport.submissions.len(), 3, "{fault:?}");
            assert!(matches!(
                transport.submissions[0].2,
                WorkspaceRequest::Refresh(_)
            ));
            assert!(matches!(
                transport.submissions[1].2,
                WorkspaceRequest::Dispatch(_)
            ));
            assert!(matches!(
                transport.submissions[2].2,
                WorkspaceRequest::Refresh(_)
            ));
        }
        Ok(())
    }

    #[test]
    fn quit_drops_pending_completion_authority_without_waiting()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        let snapshot = snapshot_with_two_tasks();
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(snapshot.clone())),
            },
        );
        transport.schedule_error_at(
            Duration::from_millis(500),
            DriverError::new("late completion receiver disconnect"),
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock.clone(),
            [
                (Duration::ZERO, key(KeyCode::Down, KeyModifiers::NONE)),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('q'), KeyModifiers::NONE),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-a".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_focus(FocusPane::Tasks);

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(clock.elapsed(), Duration::from_millis(25));
        assert_eq!(state.selected_task(), Some("task-b"));
        assert!(!rendered(&terminal).contains("READ ONLY"));
        assert_eq!(transport.completions.len(), 1);
        Ok(())
    }

    #[test]
    fn selection_admission_failure_restores_selection_without_acceptance_uncertainty()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        let snapshot = snapshot_with_two_tasks();
        transport.reject_submission_number(
            2,
            DriverError::new("selection mailbox unavailable before admission"),
        );
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(snapshot.clone())),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [
                (Duration::ZERO, key(KeyCode::Down, KeyModifiers::NONE)),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('q'), KeyModifiers::NONE),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-a".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_focus(FocusPane::Tasks);

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.selected_task(), Some("task-a"));
        assert!(state.feedback().is_some_and(|feedback| {
            feedback
                .message
                .contains("selection persistence admission failed")
                && !feedback.message.contains("uncertain")
        }));
        assert!(rendered(&terminal).contains("READ ONLY"));

        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        let snapshot = snapshot_with_two_tasks();
        transport.reject_submission_number(
            2,
            DriverError::new("selection mailbox unavailable before admission"),
        );
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(snapshot.clone())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(200),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(Box::new(snapshot.clone())),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [
                (Duration::ZERO, key(KeyCode::Down, KeyModifiers::NONE)),
                (
                    Duration::from_millis(225),
                    key(KeyCode::Char('q'), KeyModifiers::NONE),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-a".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_focus(FocusPane::Tasks);

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.selected_task(), None);
        assert!(!rendered(&terminal).contains("READ ONLY"));
        assert_eq!(transport.submission_attempts, 3);
        assert_eq!(
            transport
                .submissions
                .iter()
                .map(|(_, _, request)| request.clone())
                .collect::<Vec<_>>(),
            [
                WorkspaceRequest::Refresh(WorkspaceCursor::default()),
                WorkspaceRequest::Refresh(WorkspaceCursor::default()),
            ]
        );
        Ok(())
    }

    #[test]
    fn initial_error_ready_with_quit_is_applied_before_the_event()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::from_millis(50),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Err(DriverError::new("initial refresh failed")),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock.clone(),
            [(
                Duration::from_millis(50),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            )],
        );

        let error = match run_loop_with_transport(
            &mut transport,
            &mut terminal,
            &mut events,
            &mut WorkspaceState::default(),
        ) {
            Err(error) => error,
            Ok(exit) => {
                return Err(format!(
                    "ready initial error must win over simultaneous Quit, got {exit:?}"
                )
                .into());
            }
        };

        assert!(error.to_string().contains("initial refresh failed"));
        assert_eq!(clock.elapsed(), Duration::from_millis(50));
        Ok(())
    }

    #[test]
    fn initial_success_ready_with_action_is_applied_before_the_event()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::from_millis(50),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock.clone(),
            [
                (
                    Duration::from_millis(50),
                    key(KeyCode::Enter, KeyModifiers::NONE),
                ),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
                (
                    Duration::ZERO,
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.set_composer("/admin");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Administration {
                task_id: None,
                intent: AdministrationIntent::Dashboard,
            }
        );
        assert_eq!(clock.elapsed(), Duration::from_millis(50));
        Ok(())
    }

    #[test]
    fn refresh_cadence_starts_after_completion_processing_clock_advance()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        transport.schedule_at_with_clock_advance(
            Duration::from_millis(250),
            Duration::from_millis(100),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [(
                Duration::from_millis(551),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            )],
        );

        assert_eq!(
            run_loop_with_transport(
                &mut transport,
                &mut terminal,
                &mut events,
                &mut WorkspaceState::default(),
            )?,
            WorkspaceExit::Quit
        );
        assert_eq!(
            transport
                .submissions
                .iter()
                .map(|(at, _, _)| *at)
                .collect::<Vec<_>>(),
            [
                Duration::ZERO,
                Duration::from_millis(200),
                Duration::from_millis(550),
            ]
        );
        Ok(())
    }

    #[test]
    fn identical_periodic_success_clears_pending_feedback_and_redraws()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let snapshot = valid_snapshot();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(snapshot.clone())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(250),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(Box::new(snapshot)),
            },
        );
        let frames = Arc::new(Mutex::new(Vec::new()));
        let mut terminal = Terminal::with_options(
            RecordingBackend::new(110, 30, clock.clone(), Arc::clone(&frames)),
            TerminalOptions {
                viewport: Viewport::Fixed(Rect::new(0, 0, 110, 30)),
            },
        )?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [
                (
                    Duration::from_millis(225),
                    key(KeyCode::Enter, KeyModifiers::NONE),
                ),
                (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
                (Duration::from_millis(25), Event::FocusGained),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('q'), KeyModifiers::NONE),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.set_composer("/admin");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.feedback(), None);
        let frames = frames
            .lock()
            .map_err(|_| io::Error::other("frame log was poisoned"))?;
        assert!(
            frames
                .iter()
                .any(|(at, _, _)| *at == Duration::from_millis(250)),
            "frames: {frames:?}"
        );
        Ok(())
    }

    #[test]
    fn initial_success_clears_loading_feedback() -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::from_millis(50),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [
                (
                    Duration::from_millis(25),
                    key(KeyCode::Enter, KeyModifiers::NONE),
                ),
                (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
                (Duration::from_millis(25), Event::FocusGained),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('q'), KeyModifiers::NONE),
                ),
            ],
        );
        let mut state = WorkspaceState::default();
        state.set_composer("blocked while loading");

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.feedback(), None);
        Ok(())
    }

    #[test]
    fn successful_refresh_preserves_unrelated_feedback() -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::from_millis(50),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [
                (Duration::from_millis(50), Event::FocusGained),
                (
                    Duration::from_millis(25),
                    key(KeyCode::Char('q'), KeyModifiers::NONE),
                ),
            ],
        );
        let unrelated = ActionFeedback::warning("keep unrelated feedback");
        let mut state = WorkspaceState::default();
        state.set_focus(FocusPane::Tasks);
        state.set_feedback(unrelated.clone());

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.feedback(), Some(&unrelated));
        Ok(())
    }

    #[test]
    fn refresh_ticks_are_single_flight_and_restart_from_completion_time()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(350),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock.clone(),
            [
                (Duration::from_millis(551), Event::FocusGained),
                (
                    Duration::ZERO,
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
            ],
        );

        assert_eq!(
            run_loop_with_transport(
                &mut transport,
                &mut terminal,
                &mut events,
                &mut WorkspaceState::default(),
            )?,
            WorkspaceExit::Quit
        );
        assert_eq!(
            transport
                .submissions
                .iter()
                .map(|(at, _, _)| *at)
                .collect::<Vec<_>>(),
            [
                Duration::ZERO,
                Duration::from_millis(200),
                Duration::from_millis(550),
            ]
        );
        assert!(
            transport
                .submissions
                .iter()
                .all(|(_, _, request)| matches!(request, WorkspaceRequest::Refresh(_)))
        );
        Ok(())
    }

    #[test]
    fn initial_refresh_error_is_escaped_after_terminal_progress()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::from_millis(100),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Err(DriverError::new(HOSTILE_DRIVER_TEXT)),
            },
        );
        let frames = Arc::new(Mutex::new(Vec::new()));
        let mut terminal = Terminal::with_options(
            RecordingBackend::new(110, 30, clock.clone(), Arc::clone(&frames)),
            TerminalOptions {
                viewport: Viewport::Fixed(Rect::new(0, 0, 110, 30)),
            },
        )?;
        let mut events = ScheduledEvents::with_clock(
            clock.clone(),
            [(Duration::from_millis(50), Event::Resize(80, 20))],
        );

        let error = match run_loop_with_transport(
            &mut transport,
            &mut terminal,
            &mut events,
            &mut WorkspaceState::default(),
        ) {
            Err(error) => error,
            Ok(exit) => {
                return Err(
                    format!("initial refresh error must fail session entry, got {exit:?}").into(),
                );
            }
        };

        assert_eq!(clock.elapsed(), Duration::from_millis(100));
        let displayed = error.to_string();
        assert!(displayed.contains(ESCAPED_DRIVER_TEXT), "{displayed}");
        assert!(!displayed.contains("\u{1b}]52;"));
        assert!(!displayed.contains('\u{7}'));
        let frames = frames
            .lock()
            .map_err(|_| io::Error::other("frame log was poisoned"))?;
        assert!(
            frames.iter().any(|(at, size, _)| {
                *at == Duration::from_millis(50) && *size == Size::new(80, 20)
            }),
            "frames: {frames:?}"
        );
        assert_eq!(terminal.get_frame().area(), Rect::new(0, 0, 80, 20));
        Ok(())
    }

    #[test]
    fn invalid_periodic_completion_degrades_the_last_valid_snapshot()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = VirtualClock::new();
        let mut invalid = valid_snapshot();
        invalid.repository.clear();
        let mut transport = ManualTransport::new(clock.clone());
        transport.schedule_at(
            Duration::ZERO,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(valid_snapshot())),
            },
        );
        transport.schedule_at(
            Duration::from_millis(250),
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(Box::new(invalid)),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::with_clock(
            clock,
            [(
                Duration::from_millis(300),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            )],
        );
        let mut state = WorkspaceState::default();

        assert_eq!(
            run_loop_with_transport(&mut transport, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        let output = rendered(&terminal);
        assert!(output.contains("session: chat"), "{output}");
        assert!(output.contains("READ ONLY"), "{output}");
        assert!(state.feedback().is_some_and(|feedback| {
            feedback
                .message
                .contains("refreshed workspace validation failed")
        }));
        Ok(())
    }

    #[test]
    fn fixed_viewport_runtime_does_not_requery_the_host_terminal_size()
    -> Result<(), Box<dyn std::error::Error>> {
        let backend = SizeFailingBackend {
            inner: TestBackend::new(110, 30),
        };
        let mut terminal = Terminal::with_options(
            backend,
            TerminalOptions {
                viewport: Viewport::Fixed(Rect::new(0, 0, 110, 30)),
            },
        )?;
        let mut driver = FakeDriver {
            snapshot: valid_snapshot(),
            refreshes: 0,
            actions: Vec::new(),
            fail_dispatch: false,
        };
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [key(KeyCode::Char('c'), KeyModifiers::CONTROL)]
                .into_iter()
                .collect(),
        };

        assert_eq!(
            run_loop(&mut driver, &mut terminal, &mut events)?,
            WorkspaceExit::Quit
        );
        Ok(())
    }

    #[test]
    fn inline_viewport_resize_reconciles_the_actual_frame_area()
    -> Result<(), Box<dyn std::error::Error>> {
        let backend = TestBackend::new(110, 30);
        let mut terminal = Terminal::with_options(
            backend,
            TerminalOptions {
                viewport: Viewport::Inline(5),
            },
        )?;
        let mut driver = FakeDriver {
            snapshot: valid_snapshot(),
            refreshes: 0,
            actions: Vec::new(),
            fail_dispatch: false,
        };
        let mut state = WorkspaceState::default();
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                Event::Resize(120, 40),
                Event::Paste("must remain hidden".to_owned()),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ]
            .into_iter()
            .collect(),
        };

        assert_eq!(
            run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.composer(), "");
        Ok(())
    }

    #[test]
    fn feedback_dirty_comparison_uses_the_sanitized_representation() {
        let mut state = WorkspaceState::default();
        let mut safety = RuntimeSafety::default();
        state.set_feedback(ActionFeedback::error(HOSTILE_DRIVER_TEXT));

        assert!(!apply_local_effect(
            UiEffect::Feedback(ActionFeedback {
                level: FeedbackLevel::Error,
                message: HOSTILE_DRIVER_TEXT.to_owned(),
            }),
            &mut state,
            &mut safety,
        ));
        assert_eq!(
            state.feedback().map(|feedback| feedback.message.as_str()),
            Some(ESCAPED_DRIVER_TEXT)
        );
    }

    #[test]
    fn raw_accepted_and_rejected_feedback_never_reaches_test_or_crossterm_backends()
    -> Result<(), Box<dyn std::error::Error>> {
        for outcome in [
            DispatchOutcome::Accepted(ActionFeedback {
                level: FeedbackLevel::Info,
                message: HOSTILE_DRIVER_TEXT.to_owned(),
            }),
            DispatchOutcome::Rejected(ActionFeedback {
                level: FeedbackLevel::Error,
                message: HOSTILE_DRIVER_TEXT.to_owned(),
            }),
        ] {
            let mut terminal = Terminal::new(TestBackend::new(240, 50))?;
            let state = run_raw_feedback_dispatch(&mut terminal, outcome.clone())?;
            let output = rendered(&terminal);
            assert!(output.contains(ESCAPED_DRIVER_TEXT), "{output}");
            assert_eq!(
                state.feedback().map(|feedback| feedback.message.as_str()),
                Some(ESCAPED_DRIVER_TEXT)
            );
            assert!(!output.contains('\u{7}'));
            assert!(!output.contains('\u{202e}'));

            let mut backend_bytes = Vec::new();
            {
                let backend = CrosstermBackend::new(&mut backend_bytes);
                let mut terminal = Terminal::with_options(
                    backend,
                    TerminalOptions {
                        viewport: Viewport::Fixed(Rect::new(0, 0, 240, 50)),
                    },
                )?;
                let state = run_raw_feedback_dispatch(&mut terminal, outcome)?;
                assert_eq!(
                    state.feedback().map(|feedback| feedback.message.as_str()),
                    Some(ESCAPED_DRIVER_TEXT)
                );
            }
            let backend_text = String::from_utf8_lossy(&backend_bytes);
            assert!(
                backend_text.contains("[U+0007][U+009B][U+202E][U+2066]"),
                "{backend_text}"
            );
            assert!(
                backend_text.contains("[U+206A][U+206B][U+206C][U+206D][U+206E][U+206F]"),
                "{backend_text}"
            );
            assert!(!backend_bytes.windows(5).any(|window| window == b"\x1b]52;"));
            assert!(!backend_bytes.contains(&b'\x07'));
            for forbidden in [
                '\u{9b}', '\u{202e}', '\u{2066}', '\u{206a}', '\u{206b}', '\u{206c}', '\u{206d}',
                '\u{206e}', '\u{206f}',
            ] {
                let mut encoded = [0; 4];
                let bytes = forbidden.encode_utf8(&mut encoded).as_bytes();
                assert!(
                    !backend_bytes
                        .windows(bytes.len())
                        .any(|window| window == bytes)
                );
            }
        }
        Ok(())
    }

    #[test]
    fn mutation_uncertainty_copy_requires_reentry_instead_of_promising_refresh_recovery() {
        let degradation = LocalDegradation::sticky_mutation("dispatch uncertain", "response lost");
        assert!(degradation.read_only_reason.contains("exit and re-enter"));
        assert!(
            !degradation
                .read_only_reason
                .contains("until a valid refresh succeeds")
        );
    }

    #[test]
    fn composer_clears_only_after_durable_dispatch_acceptance()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut driver = ScriptedDispatchDriver {
            snapshot: valid_snapshot(),
            outcomes: [
                Ok(DispatchOutcome::Rejected(ActionFeedback::warning(
                    "policy rejected",
                ))),
                Err(DriverError::new("storage unavailable")),
                Ok(DispatchOutcome::Accepted(ActionFeedback::info("accepted"))),
            ]
            .into_iter()
            .collect(),
            actions: Vec::new(),
        };
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut state = WorkspaceState::default();
        state.set_composer("draft survives until accepted");

        run_loop_with_state(
            &mut driver,
            &mut terminal,
            &mut submit_then_quit_events(),
            &mut state,
        )?;
        assert_eq!(state.composer(), "draft survives until accepted");

        state.set_focus(crate::chat::FocusPane::Composer);
        run_loop_with_state(
            &mut driver,
            &mut terminal,
            &mut submit_then_quit_events(),
            &mut state,
        )?;
        assert_eq!(state.composer(), "draft survives until accepted");

        state.set_focus(crate::chat::FocusPane::Composer);
        run_loop_with_state(
            &mut driver,
            &mut terminal,
            &mut submit_then_quit_events(),
            &mut state,
        )?;
        assert_eq!(state.composer(), "");
        assert_eq!(driver.actions.len(), 3);
        Ok(())
    }

    #[test]
    fn runtime_dispatches_message_and_keeps_loop_alive_until_quit()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut driver = FakeDriver {
            snapshot: valid_snapshot(),
            refreshes: 0,
            actions: Vec::new(),
            fail_dispatch: false,
        };
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                key(KeyCode::Char('h'), KeyModifiers::NONE),
                key(KeyCode::Char('i'), KeyModifiers::NONE),
                key(KeyCode::Enter, KeyModifiers::NONE),
                key(KeyCode::Tab, KeyModifiers::NONE),
                key(KeyCode::Char('q'), KeyModifiers::NONE),
            ]
            .into_iter()
            .collect(),
        };
        assert_eq!(
            run_loop(&mut driver, &mut terminal, &mut events)?,
            WorkspaceExit::Quit
        );
        assert_eq!(
            driver.actions,
            vec![WorkspaceAction::SubmitMessage {
                target: ComposerTarget::Orchestrator,
                content: "hi".to_owned(),
            }]
        );
        assert!(driver.refreshes >= 2);
        Ok(())
    }

    #[test]
    fn runtime_refreshes_after_two_hundred_milliseconds_without_input()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut driver = FakeDriver {
            snapshot: valid_snapshot(),
            refreshes: 0,
            actions: Vec::new(),
            fail_dispatch: false,
        };
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::new([(
            Duration::from_millis(210),
            key(KeyCode::Char('c'), KeyModifiers::CONTROL),
        )]);
        assert_eq!(
            run_loop(&mut driver, &mut terminal, &mut events)?,
            WorkspaceExit::Quit
        );
        assert!(driver.refreshes >= 2);
        Ok(())
    }

    #[test]
    fn initial_snapshot_is_validated_then_sanitized_without_mutating_driver_source()
    -> Result<(), Box<dyn std::error::Error>> {
        let source = hostile_display_snapshot();
        let source_before = source.clone();
        let mut driver = FakeDriver {
            snapshot: source,
            refreshes: 0,
            actions: Vec::new(),
            fail_dispatch: false,
        };
        let mut terminal = Terminal::new(TestBackend::new(200, 50))?;
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [key(KeyCode::Char('c'), KeyModifiers::CONTROL)]
                .into_iter()
                .collect(),
        };

        assert_eq!(
            run_loop(&mut driver, &mut terminal, &mut events)?,
            WorkspaceExit::Quit
        );
        let output = rendered(&terminal);
        assert!(
            output.contains("[U+001B]]52;c;secret[U+0007][U+009B]"),
            "{output}"
        );
        assert!(!output.contains('\u{202e}'));
        assert!(!output.contains('\u{7}'));
        assert_eq!(driver.snapshot, source_before);
        Ok(())
    }

    #[test]
    fn accepting_an_owned_safe_snapshot_preserves_its_field_allocations()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut source = valid_snapshot();
        source.messages = vec![TimelineEntry {
            ordinal: 1,
            message_id: "message-01".to_owned(),
            role: "worker".to_owned(),
            kind: "status".to_owned(),
            state: "running".to_owned(),
            content: "safe multiline content\n".repeat(8_192),
            created_at: "2026-08-09T00:00:00Z".to_owned(),
            ..TimelineEntry::default()
        }];
        let content_pointer = source.messages[0].content.as_ptr();

        let presentation = presentation_workspace_snapshot(source)?.snapshot;

        assert_eq!(presentation.messages[0].content.as_ptr(), content_pointer);
        assert_eq!(
            presentation.messages[0].content,
            "safe multiline content\n".repeat(8_192)
        );
        Ok(())
    }

    #[test]
    fn refresh_timestamp_is_recorded_after_acceptance_and_degradation_processing() {
        let initial = valid_snapshot();
        let mut accepted_driver = QueuedDriver::new(hostile_display_snapshot());
        let mut accepted_snapshot = initial.clone();
        let mut accepted_state = WorkspaceState::default();
        let mut accepted_safety = RuntimeSafety::default();
        let accepted_completion = Instant::now();
        let mut last_refresh = accepted_completion;

        let mut accepted_transport = ImmediateTransport::new(&mut accepted_driver);
        refresh_snapshot_with_completion(
            &mut accepted_transport,
            &mut accepted_snapshot,
            &mut accepted_state,
            &mut last_refresh,
            &mut accepted_safety,
            |snapshot, _state| {
                assert!(snapshot.repository.contains("[U+001B]"));
                assert!(!snapshot.repository.contains('\u{1b}'));
                accepted_completion
            },
        );
        assert_eq!(last_refresh, accepted_completion);

        let mut invalid = snapshot_with_two_tasks();
        invalid.tasks[0].task_id = "task\u{202e}".to_owned();
        let mut degraded_driver = QueuedDriver::new(invalid);
        let mut degraded_snapshot = initial;
        let mut degraded_state = WorkspaceState::default();
        let mut degraded_safety = RuntimeSafety::default();
        let degraded_completion = accepted_completion + Duration::from_secs(1);

        let mut degraded_transport = ImmediateTransport::new(&mut degraded_driver);
        refresh_snapshot_with_completion(
            &mut degraded_transport,
            &mut degraded_snapshot,
            &mut degraded_state,
            &mut last_refresh,
            &mut degraded_safety,
            |snapshot, state| {
                assert_eq!(snapshot.daemon, DaemonConnectivity::Offline);
                assert!(snapshot.read_only_reason.is_some());
                assert!(state.feedback().is_some());
                degraded_completion
            },
        );
        assert_eq!(last_refresh, degraded_completion);
    }

    #[test]
    fn refreshed_snapshot_is_sanitized_before_storage_and_render()
    -> Result<(), Box<dyn std::error::Error>> {
        let initial = valid_snapshot();
        let candidate = hostile_display_snapshot();
        let candidate_before = candidate.clone();
        let mut driver = QueuedDriver::new(initial.clone());
        driver.refreshes = [Ok(initial), Ok(candidate.clone())].into_iter().collect();
        let mut terminal = Terminal::new(TestBackend::new(200, 50))?;
        let mut events = ScheduledEvents::new([
            (
                Duration::from_millis(205),
                key(KeyCode::Tab, KeyModifiers::NONE),
            ),
            (
                Duration::ZERO,
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ),
        ]);

        assert_eq!(
            run_loop(&mut driver, &mut terminal, &mut events)?,
            WorkspaceExit::Quit
        );
        let output = rendered(&terminal);
        assert!(output.contains("[U+001B]]52;c;secret[U+0007]"), "{output}");
        assert!(!output.contains('\u{202e}'));
        assert_eq!(candidate, candidate_before);
        Ok(())
    }

    #[test]
    fn unsafe_authority_candidate_fails_validation_and_degrades_before_render()
    -> Result<(), Box<dyn std::error::Error>> {
        let initial = valid_snapshot();
        let mut invalid = snapshot_with_two_tasks();
        invalid.tasks[0].task_id = "task\u{1b}]52;c;secret".to_owned();
        let mut driver = QueuedDriver::new(initial.clone());
        driver.refreshes = [Ok(initial), Ok(invalid)].into_iter().collect();
        let mut terminal = Terminal::new(TestBackend::new(160, 40))?;
        let mut events = ScheduledEvents::new([
            (
                Duration::from_millis(205),
                key(KeyCode::Tab, KeyModifiers::NONE),
            ),
            (
                Duration::ZERO,
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ),
        ]);

        assert_eq!(
            run_loop(&mut driver, &mut terminal, &mut events)?,
            WorkspaceExit::Quit
        );
        let output = rendered(&terminal);
        assert!(output.contains("READ ONLY"), "{output}");
        assert!(output.contains("task ID contains unsafe"), "{output}");
        assert!(!output.contains("\u{1b}]52;"));
        Ok(())
    }

    #[test]
    fn invalid_initial_authority_is_rejected_before_the_first_frame() -> Result<(), io::Error> {
        let mut invalid = snapshot_with_two_tasks();
        invalid.tasks[0].task_id = "task\u{202e}".to_owned();
        let mut driver = FakeDriver {
            snapshot: invalid,
            refreshes: 0,
            actions: Vec::new(),
            fail_dispatch: false,
        };
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: VecDeque::new(),
        };

        let Err(error) = run_loop(&mut driver, &mut terminal, &mut events) else {
            return Err(io::Error::other("invalid identity was accepted"));
        };

        assert!(error.to_string().contains("unsafe terminal text"));
        assert!(!rendered(&terminal).contains('\u{202e}'));
        Ok(())
    }

    #[test]
    fn initial_refresh_error_is_escaped_before_tui_error_display() -> Result<(), io::Error> {
        let mut driver = QueuedDriver::new(valid_snapshot());
        driver.refreshes = [Err(DriverError::new(HOSTILE_DRIVER_TEXT))]
            .into_iter()
            .collect();
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: VecDeque::new(),
        };

        let Err(error) = run_loop(&mut driver, &mut terminal, &mut events) else {
            return Err(io::Error::other("initial refresh error was accepted"));
        };
        let displayed = error.to_string();
        assert!(displayed.contains(ESCAPED_DRIVER_TEXT), "{displayed}");
        assert!(!displayed.contains("\u{1b}]52;"));
        assert!(!displayed.contains('\u{7}'));
        for forbidden in [
            '\u{9b}', '\u{202e}', '\u{2066}', '\u{206a}', '\u{206b}', '\u{206c}', '\u{206d}',
            '\u{206e}', '\u{206f}',
        ] {
            assert!(!displayed.contains(forbidden));
        }
        Ok(())
    }

    #[test]
    fn runtime_degradation_reason_escapes_driver_control_text()
    -> Result<(), Box<dyn std::error::Error>> {
        let initial = valid_snapshot();
        let mut driver = QueuedDriver::new(initial.clone());
        driver.refreshes = [
            Ok(initial),
            Err(DriverError::new("lost \u{1b}]52;c;secret\u{7}\u{202e}")),
        ]
        .into_iter()
        .collect();
        let mut terminal = Terminal::new(TestBackend::new(200, 50))?;
        let mut events = ScheduledEvents::new([
            (
                Duration::from_millis(205),
                key(KeyCode::Tab, KeyModifiers::NONE),
            ),
            (
                Duration::ZERO,
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ),
        ]);

        assert_eq!(
            run_loop(&mut driver, &mut terminal, &mut events)?,
            WorkspaceExit::Quit
        );
        let output = rendered(&terminal);
        assert!(
            output.contains("[U+001B]]52;c;secret[U+0007][U+202E]"),
            "{output}"
        );
        assert!(!output.contains("\u{1b}]52;"));
        assert!(!output.contains('\u{7}'));
        Ok(())
    }

    #[test]
    fn refresh_transport_or_validation_uncertainty_blocks_a_queued_submit_then_recovers()
    -> Result<(), Box<dyn std::error::Error>> {
        let invalid = {
            let mut snapshot = valid_snapshot();
            snapshot.repository.clear();
            snapshot
        };
        for failed_refresh in [
            Err(DriverError::new("refresh transport unavailable")),
            Ok(invalid),
        ] {
            let online = valid_snapshot();
            let mut driver = QueuedDriver::new(online.clone());
            driver.refreshes = [
                Ok(online.clone()),
                failed_refresh,
                Ok(online.clone()),
                Ok(online.clone()),
            ]
            .into_iter()
            .collect();
            driver
                .dispatches
                .push_back(Ok(DispatchOutcome::Accepted(ActionFeedback::info(
                    "accepted after recovery",
                ))));
            let mut state = WorkspaceState::default();
            state.set_composer("must not submit from stale online state");
            let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
            let mut events = ScheduledEvents::new([
                (
                    Duration::from_millis(205),
                    key(KeyCode::Enter, KeyModifiers::NONE),
                ),
                (
                    Duration::from_millis(205),
                    key(KeyCode::Enter, KeyModifiers::NONE),
                ),
                (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
                (Duration::ZERO, key(KeyCode::Char('q'), KeyModifiers::NONE)),
            ]);

            assert_eq!(
                run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
                WorkspaceExit::Quit
            );
            assert_eq!(driver.actions.len(), 1);
            assert_eq!(state.composer(), "");
            assert!(!rendered(&terminal).contains("READ ONLY"));
            assert!(rendered(&terminal).contains("accepted after recovery"));
            let timeouts = events
                .timeouts
                .lock()
                .map_err(|_| io::Error::other("scheduled timeout log was poisoned"))?;
            assert!(
                timeouts
                    .iter()
                    .all(|timeout| *timeout <= INPUT_POLL_INTERVAL)
            );
            assert!(
                timeouts
                    .iter()
                    .any(|timeout| *timeout < INPUT_POLL_INTERVAL)
            );
        }
        Ok(())
    }

    #[test]
    fn degradation_reconciliation_closes_plan_and_cancel_authority()
    -> Result<(), Box<dyn std::error::Error>> {
        for command in ["/approve", "/cancel"] {
            let online = approval_snapshot();
            let mut driver = QueuedDriver::new(online.clone());
            driver.refreshes = [
                Ok(online),
                Err(DriverError::new(
                    "refresh failed while confirmation was open",
                )),
            ]
            .into_iter()
            .collect();
            let mut state = WorkspaceState::default();
            state.select_task(Some("task-a".to_owned()));
            state.set_composer(command);
            let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
            let mut events = ScheduledEvents::new([
                (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
                (
                    Duration::from_millis(205),
                    key(KeyCode::Char('y'), KeyModifiers::NONE),
                ),
                (
                    Duration::ZERO,
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
                (
                    Duration::ZERO,
                    key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                ),
            ]);

            assert_eq!(
                run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
                WorkspaceExit::Quit
            );
            assert!(driver.actions.is_empty());
            assert_eq!(state.overlay(), None);
            assert!(rendered(&terminal).contains("READ ONLY"));
        }
        Ok(())
    }

    #[test]
    fn rejected_dispatch_stays_online_and_can_be_retried_immediately()
    -> Result<(), Box<dyn std::error::Error>> {
        let online = valid_snapshot();
        let mut driver = QueuedDriver::new(online.clone());
        driver.refreshes = [Ok(online.clone()), Ok(online)].into_iter().collect();
        driver.dispatches = [
            Ok(DispatchOutcome::Rejected(ActionFeedback::warning(
                "policy rejected",
            ))),
            Ok(DispatchOutcome::Accepted(ActionFeedback::info(
                "accepted on retry",
            ))),
        ]
        .into_iter()
        .collect();
        let mut state = WorkspaceState::default();
        state.set_composer("retry this exact draft");
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                key(KeyCode::Enter, KeyModifiers::NONE),
                key(KeyCode::Enter, KeyModifiers::NONE),
                key(KeyCode::Tab, KeyModifiers::NONE),
                key(KeyCode::Char('q'), KeyModifiers::NONE),
            ]
            .into_iter()
            .collect(),
        };

        run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?;
        assert_eq!(driver.actions.len(), 2);
        assert_eq!(state.composer(), "");
        assert!(!rendered(&terminal).contains("READ ONLY"));
        Ok(())
    }

    #[test]
    fn post_accept_refresh_transport_or_validation_failure_degrades_before_another_submit()
    -> Result<(), Box<dyn std::error::Error>> {
        let invalid = {
            let mut snapshot = valid_snapshot();
            snapshot.session_id.clear();
            snapshot
        };
        for failed_refresh in [
            Err(DriverError::new("post-accept refresh transport failed")),
            Ok(invalid),
        ] {
            let online = valid_snapshot();
            let mut driver = QueuedDriver::new(online.clone());
            driver.refreshes = [Ok(online), failed_refresh].into_iter().collect();
            driver
                .dispatches
                .push_back(Ok(DispatchOutcome::Accepted(ActionFeedback::info(
                    "durably accepted",
                ))));
            let mut state = WorkspaceState::default();
            state.set_composer("first");
            let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
            let mut events = ScriptedEvents {
                clock: VirtualClock::new(),
                events: [
                    key(KeyCode::Enter, KeyModifiers::NONE),
                    key(KeyCode::Char('n'), KeyModifiers::NONE),
                    key(KeyCode::Char('e'), KeyModifiers::NONE),
                    key(KeyCode::Char('x'), KeyModifiers::NONE),
                    key(KeyCode::Char('t'), KeyModifiers::NONE),
                    key(KeyCode::Enter, KeyModifiers::NONE),
                    key(KeyCode::Tab, KeyModifiers::NONE),
                    key(KeyCode::Char('q'), KeyModifiers::NONE),
                ]
                .into_iter()
                .collect(),
            };

            run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?;
            assert_eq!(driver.actions.len(), 1);
            assert_eq!(state.composer(), "next");
            assert!(rendered(&terminal).contains("READ ONLY"));
        }
        Ok(())
    }

    #[test]
    fn read_only_snapshot_suppresses_message_dispatch() -> Result<(), Box<dyn std::error::Error>> {
        let mut snapshot = valid_snapshot();
        snapshot.read_only_reason = Some("daemon offline".to_owned());
        let mut driver = FakeDriver {
            snapshot,
            refreshes: 0,
            actions: Vec::new(),
            fail_dispatch: false,
        };
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                key(KeyCode::Char('x'), KeyModifiers::NONE),
                key(KeyCode::Enter, KeyModifiers::NONE),
                key(KeyCode::Tab, KeyModifiers::NONE),
                key(KeyCode::Char('q'), KeyModifiers::NONE),
            ]
            .into_iter()
            .collect(),
        };
        assert_eq!(
            run_loop(&mut driver, &mut terminal, &mut events)?,
            WorkspaceExit::Quit
        );
        assert!(driver.actions.is_empty());
        assert!(rendered(&terminal).contains("daemon offline"));
        Ok(())
    }

    #[test]
    fn dispatch_error_becomes_feedback_without_abandoning_terminal()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut driver = FakeDriver {
            snapshot: valid_snapshot(),
            refreshes: 0,
            actions: Vec::new(),
            fail_dispatch: true,
        };
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut state = WorkspaceState::default();
        state.set_focus(crate::chat::FocusPane::Composer);
        state.set_composer("draft survives");
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                key(KeyCode::Enter, KeyModifiers::NONE),
                key(KeyCode::Tab, KeyModifiers::NONE),
                key(KeyCode::Char('q'), KeyModifiers::NONE),
            ]
            .into_iter()
            .collect(),
        };
        run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?;
        assert!(driver.actions.is_empty());
        assert_eq!(state.composer(), "draft survives");
        let output = rendered(&terminal);
        assert!(output.contains("[ERROR]"), "{output}");
        assert!(rendered(&terminal).contains("READ ONLY"));
        Ok(())
    }

    #[test]
    fn dispatch_error_blocks_a_second_queued_submit() -> Result<(), Box<dyn std::error::Error>> {
        let mut driver = FakeDriver {
            snapshot: valid_snapshot(),
            refreshes: 0,
            actions: Vec::new(),
            fail_dispatch: true,
        };
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut state = WorkspaceState::default();
        state.set_composer("draft survives");
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                key(KeyCode::Enter, KeyModifiers::NONE),
                key(KeyCode::Enter, KeyModifiers::NONE),
                key(KeyCode::Tab, KeyModifiers::NONE),
                key(KeyCode::Char('q'), KeyModifiers::NONE),
            ]
            .into_iter()
            .collect(),
        };

        run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?;
        assert!(driver.actions.is_empty());
        assert_eq!(state.composer(), "draft survives");
        assert!(rendered(&terminal).contains("READ ONLY"));
        Ok(())
    }

    #[test]
    fn dispatch_uncertainty_stays_read_only_across_any_valid_refreshes()
    -> Result<(), Box<dyn std::error::Error>> {
        let online = valid_snapshot();
        let mut driver = QueuedDriver::new(online.clone());
        driver.fallback_snapshot = online;
        driver
            .dispatches
            .push_back(Err(DriverError::new("response lost after dispatch")));
        let mut state = WorkspaceState::default();
        state.set_composer("preserve this exact draft");
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::new([
            (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
            (
                Duration::from_millis(610),
                key(KeyCode::Enter, KeyModifiers::NONE),
            ),
            (Duration::from_millis(205), Event::FocusGained),
            (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
            (Duration::ZERO, key(KeyCode::Char('q'), KeyModifiers::NONE)),
        ]);

        assert_eq!(
            run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(driver.actions.len(), 1);
        assert_eq!(state.composer(), "preserve this exact draft");
        let output = rendered(&terminal);
        assert!(output.contains("READ ONLY"), "{output}");
        assert!(output.contains("[ERROR]"), "{output}");
        Ok(())
    }

    #[test]
    fn dispatch_uncertainty_blocks_queued_administration_after_valid_refreshes()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut online = snapshot_with_two_tasks();
        online.tasks[0].primary_control = Some(TaskPrimaryControl::Pause);
        let mut driver = QueuedDriver::new(online.clone());
        driver.fallback_snapshot = online;
        driver
            .dispatches
            .push_back(Err(DriverError::new("response lost after task control")));
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-a".to_owned()));
        state.set_composer("/admin");
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::new([
            (
                Duration::ZERO,
                key(KeyCode::Char(' '), KeyModifiers::CONTROL),
            ),
            (
                Duration::from_millis(410),
                key(KeyCode::Enter, KeyModifiers::NONE),
            ),
            (
                Duration::ZERO,
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ),
            (
                Duration::ZERO,
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ),
        ]);

        assert_eq!(
            run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(driver.actions.len(), 1);
        assert_eq!(state.composer(), "/admin");
        assert!(rendered(&terminal).contains("READ ONLY"));
        Ok(())
    }

    #[test]
    fn selection_persistence_error_restores_exact_selection_and_target_then_degrades()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = snapshot_with_two_tasks();
        let mut driver = QueuedDriver::new(snapshot.clone());
        driver
            .selection_results
            .push_back(Err(DriverError::new("selection persistence failed")));
        let mut state = WorkspaceState::default();
        state.handle_key(
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
            &snapshot,
            Rect::new(0, 0, 110, 30),
        );
        state.handle_key(
            KeyEvent::new(KeyCode::End, KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 110, 30),
        );
        state.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 110, 30),
        );
        assert_eq!(
            state.composer_target(),
            &ComposerTarget::Task("task-b".to_owned())
        );
        state.select_task(Some("task-a".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_focus(FocusPane::Tasks);
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                key(KeyCode::Down, KeyModifiers::NONE),
                key(KeyCode::Char('q'), KeyModifiers::NONE),
            ]
            .into_iter()
            .collect(),
        };

        run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?;
        assert_eq!(driver.selection_calls, vec![Some("task-b".to_owned())]);
        assert_eq!(state.selected_task(), Some("task-a"));
        assert_eq!(
            state.composer_target(),
            &ComposerTarget::Task("task-b".to_owned())
        );
        assert!(rendered(&terminal).contains("[ERROR]"));
        assert!(rendered(&terminal).contains("READ ONLY"));
        Ok(())
    }

    #[test]
    fn tasks_command_clears_after_selection_persistence_succeeds()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = snapshot_with_two_tasks();
        let mut driver = QueuedDriver::new(snapshot);
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-a".to_owned()));
        state.set_composer("/tasks");
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                key(KeyCode::Enter, KeyModifiers::NONE),
                key(KeyCode::Down, KeyModifiers::NONE),
                key(KeyCode::Enter, KeyModifiers::NONE),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ]
            .into_iter()
            .collect(),
        };

        assert_eq!(
            run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(driver.selection_calls, vec![Some("task-b".to_owned())]);
        assert_eq!(state.selected_task(), Some("task-b"));
        assert_eq!(state.composer(), "");
        Ok(())
    }

    #[test]
    fn refresh_feedback_replacement_requires_a_new_two_press_quit_sequence()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = valid_snapshot();
        let mut driver = QueuedDriver::new(snapshot);
        driver
            .refreshes
            .push_back(Err(DriverError::new("refresh failed after quit warning")));
        let mut state = WorkspaceState::default();
        state.set_composer("preserve this draft");
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::new([
            (
                Duration::ZERO,
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ),
            (Duration::from_millis(210), Event::FocusGained),
            (
                Duration::ZERO,
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ),
            (
                Duration::ZERO,
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ),
        ]);

        assert_eq!(
            run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.composer(), "preserve this draft");
        assert!(state.feedback().is_some_and(|feedback| {
            feedback.message == "draft is not empty; press Ctrl+C again to quit without sending"
        }));
        Ok(())
    }

    #[test]
    fn resize_requires_a_fresh_visible_dirty_draft_quit_confirmation()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut driver = QueuedDriver::new(valid_snapshot());
        let mut state = WorkspaceState::default();
        state.set_composer("preserve this resized draft");
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                Event::Resize(59, 7),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ]
            .into_iter()
            .collect(),
        };

        assert_eq!(
            run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert!(
            events.events.is_empty(),
            "the resize must consume the old quit confirmation"
        );
        assert_eq!(state.composer(), "preserve this resized draft");
        assert!(rendered(&terminal).contains("Ctrl+C again: discard draft"));
        Ok(())
    }

    #[test]
    fn tasks_command_restores_exact_draft_when_selection_persistence_fails()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = snapshot_with_two_tasks();
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-a".to_owned()));
        state.set_composer("/tasks");
        state.handle_key(
            KeyEvent::new(KeyCode::Home, KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 110, 30),
        );
        let exact_draft = state.composer_viewport(80);
        let mut driver = QueuedDriver::new(snapshot);
        driver
            .selection_results
            .push_back(Err(DriverError::new("selection persistence failed")));
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                key(KeyCode::Enter, KeyModifiers::NONE),
                key(KeyCode::Down, KeyModifiers::NONE),
                key(KeyCode::Enter, KeyModifiers::NONE),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ]
            .into_iter()
            .collect(),
        };

        assert_eq!(
            run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(driver.selection_calls, vec![Some("task-b".to_owned())]);
        assert_eq!(state.selected_task(), Some("task-a"));
        assert_eq!(state.composer(), "/tasks");
        assert_eq!(state.composer_viewport(80), exact_draft);
        assert!(rendered(&terminal).contains("READ ONLY"));
        Ok(())
    }

    #[test]
    fn tasks_command_clears_when_committing_the_already_selected_task()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = snapshot_with_two_tasks();
        let mut driver = QueuedDriver::new(snapshot);
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-a".to_owned()));
        state.set_composer("/tasks");
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                key(KeyCode::Enter, KeyModifiers::NONE),
                key(KeyCode::Enter, KeyModifiers::NONE),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ]
            .into_iter()
            .collect(),
        };

        assert_eq!(
            run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(driver.selection_calls, vec![Some("task-a".to_owned())]);
        assert_eq!(state.selected_task(), Some("task-a"));
        assert_eq!(state.composer(), "");
        Ok(())
    }

    #[test]
    fn read_only_tasks_command_keeps_its_draft_without_selection_persistence()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut snapshot = snapshot_with_two_tasks();
        snapshot.read_only_reason = Some("offline projection".to_owned());
        let mut driver = QueuedDriver::new(snapshot);
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-a".to_owned()));
        state.set_composer("/tasks");
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                key(KeyCode::Enter, KeyModifiers::NONE),
                key(KeyCode::Down, KeyModifiers::NONE),
                key(KeyCode::Enter, KeyModifiers::NONE),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ]
            .into_iter()
            .collect(),
        };

        assert_eq!(
            run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert!(driver.selection_calls.is_empty());
        assert_eq!(state.selected_task(), Some("task-b"));
        assert_eq!(state.composer(), "/tasks");
        Ok(())
    }

    #[test]
    fn selection_uncertainty_blocks_more_persistence_and_administration_after_refreshes()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = snapshot_with_two_tasks();
        let mut driver = QueuedDriver::new(snapshot.clone());
        driver.fallback_snapshot = snapshot;
        driver
            .selection_results
            .push_back(Err(DriverError::new("selection response lost")));
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-a".to_owned()));
        state.reconcile_snapshot(&driver.fallback_snapshot);
        state.set_composer("/provider");
        state.set_focus(FocusPane::Tasks);
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::new([
            (Duration::ZERO, key(KeyCode::Down, KeyModifiers::NONE)),
            (
                Duration::from_millis(410),
                key(KeyCode::Down, KeyModifiers::NONE),
            ),
            (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
            (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
            (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
            (Duration::ZERO, key(KeyCode::Enter, KeyModifiers::NONE)),
            (
                Duration::ZERO,
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ),
            (
                Duration::ZERO,
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ),
        ]);

        assert_eq!(
            run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(driver.selection_calls, vec![Some("task-b".to_owned())]);
        assert_eq!(state.composer(), "/provider");
        assert!(rendered(&terminal).contains("READ ONLY"));
        Ok(())
    }

    #[test]
    fn refresh_degradation_blocks_queued_administration() -> Result<(), Box<dyn std::error::Error>>
    {
        let online = valid_snapshot();
        let mut driver = QueuedDriver::new(online.clone());
        driver.refreshes = [
            Ok(online.clone()),
            Err(DriverError::new("refresh unavailable")),
        ]
        .into_iter()
        .collect();
        driver.fallback_snapshot = online;
        let mut state = WorkspaceState::default();
        state.set_composer("/handover");
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::new([
            (
                Duration::from_millis(205),
                key(KeyCode::Enter, KeyModifiers::NONE),
            ),
            (
                Duration::ZERO,
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ),
            (
                Duration::ZERO,
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ),
        ]);

        assert_eq!(
            run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert!(driver.actions.is_empty());
        assert_eq!(state.composer(), "/handover");
        assert!(rendered(&terminal).contains("READ ONLY"));
        Ok(())
    }

    #[test]
    fn valid_refresh_clears_recoverable_guard_feedback_after_a_blocked_action()
    -> Result<(), Box<dyn std::error::Error>> {
        let online = valid_snapshot();
        let mut driver = QueuedDriver::new(online.clone());
        driver.refreshes = [
            Ok(online.clone()),
            Err(DriverError::new("brief refresh outage")),
            Ok(online.clone()),
        ]
        .into_iter()
        .collect();
        driver.fallback_snapshot = online;
        let mut state = WorkspaceState::default();
        state.set_composer("blocked while offline");
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::new([
            (
                Duration::from_millis(205),
                key(KeyCode::Enter, KeyModifiers::NONE),
            ),
            (Duration::from_millis(205), Event::FocusGained),
            (Duration::ZERO, key(KeyCode::Tab, KeyModifiers::NONE)),
            (Duration::ZERO, key(KeyCode::Char('q'), KeyModifiers::NONE)),
        ]);

        assert_eq!(
            run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.feedback(), None);
        let output = rendered(&terminal);
        assert!(!output.contains("READ ONLY"), "{output}");
        assert!(!output.contains("controls are disabled"), "{output}");
        Ok(())
    }

    #[test]
    fn locally_read_only_navigation_never_persists_selection()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut snapshot = snapshot_with_two_tasks();
        snapshot.daemon = DaemonConnectivity::Offline;
        snapshot.read_only_reason = Some("local projection is read-only".to_owned());
        let mut driver = QueuedDriver::new(snapshot.clone());
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-a".to_owned()));
        state.reconcile_snapshot(&snapshot);
        state.set_focus(FocusPane::Tasks);
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                key(KeyCode::Down, KeyModifiers::NONE),
                key(KeyCode::Char('q'), KeyModifiers::NONE),
            ]
            .into_iter()
            .collect(),
        };

        run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?;
        assert_eq!(state.selected_task(), Some("task-b"));
        assert!(driver.selection_calls.is_empty());
        Ok(())
    }

    #[test]
    fn writable_recovery_restores_authoritative_inspector_selection_without_persisting()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut offline = snapshot_with_two_tasks();
        offline.daemon = DaemonConnectivity::Offline;
        offline.read_only_reason = Some("projection refresh pending".to_owned());
        offline.inspector = Some(crate::chat::TaskInspector {
            task_id: "task-a".to_owned(),
            state: "running".to_owned(),
            ..crate::chat::TaskInspector::default()
        });
        let mut recovered = offline.clone();
        recovered.daemon = DaemonConnectivity::Online;
        recovered.read_only_reason = None;

        let mut driver = QueuedDriver::new(offline.clone());
        driver.fallback_snapshot = recovered.clone();
        driver.refreshes = [Ok(offline.clone()), Ok(recovered)].into_iter().collect();
        let mut state = WorkspaceState::default();
        state.handle_key(
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
            &offline,
            Rect::new(0, 0, 110, 30),
        );
        for _ in 0..3 {
            state.handle_key(
                KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
                &offline,
                Rect::new(0, 0, 110, 30),
            );
        }
        state.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &offline,
            Rect::new(0, 0, 110, 30),
        );
        assert_eq!(
            state.composer_target(),
            &ComposerTarget::Task("task-b".to_owned())
        );
        state.select_task(Some("task-a".to_owned()));
        state.reconcile_snapshot(&offline);
        state.set_focus(FocusPane::Tasks);
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScheduledEvents::new([
            (Duration::ZERO, key(KeyCode::Down, KeyModifiers::NONE)),
            (Duration::from_millis(205), Event::FocusGained),
            (Duration::ZERO, key(KeyCode::Char('q'), KeyModifiers::NONE)),
        ]);

        assert_eq!(
            run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.selected_task(), Some("task-a"));
        assert_eq!(
            state.composer_target(),
            &ComposerTarget::Task("task-b".to_owned())
        );
        assert!(driver.selection_calls.is_empty());
        Ok(())
    }

    #[test]
    fn writable_recovery_without_an_inspector_restores_authoritative_no_selection() {
        let mut offline = snapshot_with_two_tasks();
        offline.daemon = DaemonConnectivity::Offline;
        offline.read_only_reason = Some("projection refresh pending".to_owned());
        let mut recovered = offline.clone();
        recovered.daemon = DaemonConnectivity::Online;
        recovered.read_only_reason = None;
        let mut driver = QueuedDriver::new(recovered);
        let mut snapshot = offline;
        let mut state = WorkspaceState::default();
        state.select_task(Some("task-b".to_owned()));
        state.reconcile_snapshot(&snapshot);
        let mut safety = RuntimeSafety::default();
        let mut last_refresh = Instant::now();

        let mut transport = ImmediateTransport::new(&mut driver);
        refresh_snapshot_with_completion(
            &mut transport,
            &mut snapshot,
            &mut state,
            &mut last_refresh,
            &mut safety,
            |_, _| Instant::now(),
        );

        drop(transport);
        assert_eq!(state.selected_task(), None);
        assert!(driver.selection_calls.is_empty());
        state.set_focus(FocusPane::Tasks);
        assert_eq!(
            state.handle_key(
                KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
                &snapshot,
                Rect::new(0, 0, 110, 30),
            ),
            UiEffect::PersistSelection(crate::chat::PreparedSelection {
                task_id: Some("task-b".to_owned()),
                clear_composer_on_success: false,
            })
        );
        assert_eq!(state.selected_task(), Some("task-b"));
    }

    #[test]
    fn paste_event_uses_the_editor_path_and_never_submits() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut driver = QueuedDriver::new(valid_snapshot());
        let mut state = WorkspaceState::default();
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                Event::Paste("hello\nworld".to_owned()),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ]
            .into_iter()
            .collect(),
        };

        run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?;
        assert_eq!(state.composer(), "hello world");
        assert!(driver.actions.is_empty());
        Ok(())
    }

    #[test]
    fn too_small_runtime_paste_preserves_the_hidden_draft_without_dispatch()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut driver = QueuedDriver::new(valid_snapshot());
        let mut state = WorkspaceState::default();
        state.set_composer("exact hidden runtime draft");
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                Event::Resize(59, 7),
                Event::Paste(" must not be inserted".to_owned()),
                Event::Resize(110, 30),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ]
            .into_iter()
            .collect(),
        };

        assert_eq!(
            run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.composer(), "exact hidden runtime draft");
        assert!(driver.actions.is_empty());
        Ok(())
    }

    fn assert_raw_review_sanitizer_collision_resets_readiness(
        review: CollisionReview,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let area = Rect::new(0, 0, 110, 30);
        let initial_source = collision_review_snapshot(review, true);
        let refreshed_source = collision_review_snapshot(review, false);
        let presentation = presentation_workspace_snapshot(initial_source)?;
        let mut snapshot = presentation.snapshot;
        let mut state = WorkspaceState::default();
        state.reconcile_presented_snapshot(&snapshot, presentation.review_fingerprints);
        let initial_visible_content = match review {
            CollisionReview::Plan => snapshot
                .plan_approval
                .as_ref()
                .map(|plan| plan.objective.clone()),
            CollisionReview::Integration => snapshot
                .integration_approval
                .as_ref()
                .map(|card| card.destination.clone()),
        }
        .ok_or("initial review card is missing")?;
        assert!(initial_visible_content.contains("[U+001B]"));
        assert!(!initial_visible_content.contains('\u{1b}'));
        state.set_composer("/approve");
        assert_eq!(
            state.handle_key(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                &snapshot,
                area,
            ),
            UiEffect::Redraw
        );
        state.handle_key(
            KeyEvent::new(KeyCode::End, KeyModifiers::NONE),
            &snapshot,
            area,
        );
        assert!(state.confirmation_ready(&snapshot, area));

        let mut driver = QueuedDriver::new(refreshed_source);
        let mut safety = RuntimeSafety::default();
        let mut last_refresh = Instant::now();
        let mut transport = ImmediateTransport::new(&mut driver);
        refresh_snapshot_with_completion(
            &mut transport,
            &mut snapshot,
            &mut state,
            &mut last_refresh,
            &mut safety,
            |_, _| Instant::now(),
        );

        match review {
            CollisionReview::Plan => {
                let Some(plan) = snapshot.plan_approval.as_ref() else {
                    return Err("refreshed plan card is missing".into());
                };
                assert_eq!(plan.revision_id, "revision-collision-01");
                assert_eq!(plan.proposal_hash, "d".repeat(64));
                assert!(plan.objective.starts_with("[U+001B]"));
                assert_eq!(plan.objective, initial_visible_content);
            }
            CollisionReview::Integration => {
                let Some(card) = snapshot.integration_approval.as_ref() else {
                    return Err("refreshed integration card is missing".into());
                };
                assert_eq!(card.batch_id, "batch-collision-01");
                assert_eq!(card.preview_hash, "e".repeat(64));
                assert!(card.destination.contains("[U+001B]"));
                assert_eq!(card.destination, initial_visible_content);
            }
        }
        assert!(!state.confirmation_ready(&snapshot, area));
        assert!(matches!(
            state.handle_key(
                KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
                &snapshot,
                area,
            ),
            UiEffect::Feedback(_)
        ));
        assert!(driver.actions.is_empty());
        Ok(())
    }

    #[test]
    fn raw_plan_review_sanitizer_collision_resets_readiness()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_raw_review_sanitizer_collision_resets_readiness(CollisionReview::Plan)
    }

    #[test]
    fn raw_integration_review_sanitizer_collision_resets_readiness()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_raw_review_sanitizer_collision_resets_readiness(CollisionReview::Integration)
    }

    #[test]
    fn partial_truncated_paste_draws_once_even_when_warning_is_unchanged()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut driver = QueuedDriver::new(valid_snapshot());
        let frames = Arc::new(Mutex::new(0));
        let mut terminal = Terminal::new(CountingBackend::new(110, 30, Arc::clone(&frames)))?;
        let mut state = WorkspaceState::default();
        state.set_composer("x".repeat(4095));
        state.set_feedback(ActionFeedback::warning(
            "composer input was truncated at the 4096-byte limit",
        ));
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                Event::Paste("yz".to_owned()),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ]
            .into_iter()
            .collect(),
        };

        assert_eq!(
            run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.composer(), format!("{}y", "x".repeat(4095)));
        assert_eq!(
            *frames
                .lock()
                .map_err(|_| io::Error::other("frame counter was poisoned"))?,
            3
        );
        Ok(())
    }

    #[test]
    fn full_truncated_paste_replaces_quit_warning_and_requires_new_confirmation()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut driver = QueuedDriver::new(valid_snapshot());
        let frames = Arc::new(Mutex::new(0));
        let mut terminal = Terminal::new(CountingBackend::new(110, 30, Arc::clone(&frames)))?;
        let mut state = WorkspaceState::default();
        state.set_composer("x".repeat(4096));
        let UiEffect::Feedback(quit_warning) = state.handle_key(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &valid_snapshot(),
            Rect::new(0, 0, 110, 30),
        ) else {
            return Err("first Ctrl+C did not arm dirty-draft confirmation".into());
        };
        state.set_feedback(quit_warning);
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                Event::Paste("y".to_owned()),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ]
            .into_iter()
            .collect(),
        };

        assert_eq!(
            run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.composer(), "x".repeat(4096));
        assert_eq!(
            *frames
                .lock()
                .map_err(|_| io::Error::other("frame counter was poisoned"))?,
            3
        );
        Ok(())
    }

    #[test]
    fn resize_events_reconcile_the_review_latch_across_a_b_a()
    -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = approval_snapshot();
        let mut driver = QueuedDriver::new(snapshot.clone());
        let mut state = WorkspaceState::default();
        state.set_composer("/approve");
        state.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 110, 30),
        );
        state.handle_key(
            KeyEvent::new(KeyCode::End, KeyModifiers::NONE),
            &snapshot,
            Rect::new(0, 0, 110, 30),
        );
        assert!(state.confirmation_ready(&snapshot, Rect::new(0, 0, 110, 30)));
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                Event::Resize(60, 20),
                Event::Resize(110, 30),
                key(KeyCode::Char('y'), KeyModifiers::NONE),
                key(KeyCode::Esc, KeyModifiers::NONE),
                key(KeyCode::Tab, KeyModifiers::NONE),
                key(KeyCode::Char('q'), KeyModifiers::NONE),
            ]
            .into_iter()
            .collect(),
        };

        run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?;
        assert!(driver.actions.is_empty());
        Ok(())
    }

    #[test]
    fn identical_refreshes_do_not_draw_but_a_changed_snapshot_draws_once()
    -> Result<(), Box<dyn std::error::Error>> {
        let initial = valid_snapshot();
        let mut changed = initial.clone();
        changed.session_title = "changed title".to_owned();
        let mut driver = QueuedDriver::new(initial.clone());
        driver.fallback_snapshot = changed.clone();
        driver.refreshes = [
            Ok(initial.clone()),
            Ok(initial.clone()),
            Ok(initial),
            Ok(changed.clone()),
            Ok(changed),
        ]
        .into_iter()
        .collect();
        let frames = Arc::new(Mutex::new(0));
        let mut terminal = Terminal::new(CountingBackend::new(110, 30, Arc::clone(&frames)))?;
        let mut events = ScheduledEvents::new([
            (Duration::from_millis(810), Event::FocusGained),
            (
                Duration::ZERO,
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ),
        ]);

        assert_eq!(
            run_loop(&mut driver, &mut terminal, &mut events)?,
            WorkspaceExit::Quit
        );
        assert!(driver.refresh_count >= 5);
        assert_eq!(
            *frames
                .lock()
                .map_err(|_| io::Error::other("frame counter was poisoned"))?,
            2
        );
        Ok(())
    }

    #[test]
    fn ignored_events_do_not_schedule_draws() -> Result<(), Box<dyn std::error::Error>> {
        let mut driver = QueuedDriver::new(valid_snapshot());
        let frames = Arc::new(Mutex::new(0));
        let mut terminal = Terminal::new(CountingBackend::new(110, 30, Arc::clone(&frames)))?;
        let mut state = WorkspaceState::default();
        state.set_focus(FocusPane::Tasks);
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                key_with_kind(KeyCode::F(1), KeyModifiers::NONE, KeyEventKind::Release),
                key_with_kind(KeyCode::Tab, KeyModifiers::NONE, KeyEventKind::Repeat),
                Event::Paste("ignored outside editor".to_owned()),
                Event::FocusGained,
                key(KeyCode::Char('q'), KeyModifiers::NONE),
            ]
            .into_iter()
            .collect(),
        };

        run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?;
        assert_eq!(
            *frames
                .lock()
                .map_err(|_| io::Error::other("frame counter was poisoned"))?,
            1
        );
        assert_eq!(state.focus(), FocusPane::Tasks);
        Ok(())
    }

    #[test]
    fn ignored_key_that_disarms_quit_warning_schedules_clear_draw()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut driver = QueuedDriver::new(valid_snapshot());
        let frames = Arc::new(Mutex::new(0));
        let mut terminal = Terminal::new(CountingBackend::new(110, 30, Arc::clone(&frames)))?;
        let mut state = WorkspaceState::default();
        state.set_composer("unsent draft");
        state.set_focus(FocusPane::Tasks);
        let mut events = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                key(KeyCode::Char('c'), KeyModifiers::CONTROL),
                key(KeyCode::Char('x'), KeyModifiers::NONE),
                key(KeyCode::Char('q'), KeyModifiers::NONE),
            ]
            .into_iter()
            .collect(),
        };

        assert_eq!(
            run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.feedback(), None);
        assert_eq!(
            *frames
                .lock()
                .map_err(|_| io::Error::other("frame counter was poisoned"))?,
            3
        );
        let output = terminal
            .backend()
            .inner
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect::<String>();
        assert!(!output.contains("press Ctrl+C again"), "{output}");
        Ok(())
    }

    #[test]
    fn administration_exit_preserves_explicit_composer_target()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut driver = FakeDriver {
            snapshot: valid_snapshot(),
            refreshes: 0,
            actions: Vec::new(),
            fail_dispatch: false,
        };
        let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
        let mut state = WorkspaceState::default();
        let mut administration = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                key(KeyCode::Char('t'), KeyModifiers::CONTROL),
                key(KeyCode::Char('a'), KeyModifiers::NONE),
                key(KeyCode::Char('/'), KeyModifiers::NONE),
                key(KeyCode::Char('a'), KeyModifiers::NONE),
                key(KeyCode::Char('d'), KeyModifiers::NONE),
                key(KeyCode::Char('m'), KeyModifiers::NONE),
                key(KeyCode::Char('i'), KeyModifiers::NONE),
                key(KeyCode::Char('n'), KeyModifiers::NONE),
                key(KeyCode::Enter, KeyModifiers::NONE),
            ]
            .into_iter()
            .collect(),
        };
        assert_eq!(
            run_loop_with_state(&mut driver, &mut terminal, &mut administration, &mut state)?,
            WorkspaceExit::Administration {
                task_id: None,
                intent: AdministrationIntent::Dashboard,
            }
        );
        assert_eq!(state.composer(), "");
        assert_eq!(state.composer_target(), &ComposerTarget::AllRunning);
        assert!(driver.actions.is_empty());

        let mut quit = ScriptedEvents {
            clock: VirtualClock::new(),
            events: [
                key(KeyCode::Tab, KeyModifiers::NONE),
                key(KeyCode::Char('q'), KeyModifiers::NONE),
            ]
            .into_iter()
            .collect(),
        };
        assert_eq!(
            run_loop_with_state(&mut driver, &mut terminal, &mut quit, &mut state)?,
            WorkspaceExit::Quit
        );
        assert_eq!(state.composer_target(), &ComposerTarget::AllRunning);
        Ok(())
    }

    #[test]
    fn administration_exit_preserves_exact_selected_task_and_intent()
    -> Result<(), Box<dyn std::error::Error>> {
        for (command, intent) in [
            ("/admin", AdministrationIntent::Dashboard),
            ("/handover", AdministrationIntent::Handover),
            ("/provider", AdministrationIntent::Provider),
        ] {
            let mut driver = FakeDriver {
                snapshot: snapshot_with_two_tasks(),
                refreshes: 0,
                actions: Vec::new(),
                fail_dispatch: false,
            };
            let mut terminal = Terminal::new(TestBackend::new(110, 30))?;
            let mut state = WorkspaceState::default();
            state.select_task(Some("task-b".to_owned()));
            state.set_composer(command);
            let mut events = ScriptedEvents {
                clock: VirtualClock::new(),
                events: [key(KeyCode::Enter, KeyModifiers::NONE)]
                    .into_iter()
                    .collect(),
            };

            assert_eq!(
                run_loop_with_state(&mut driver, &mut terminal, &mut events, &mut state)?,
                WorkspaceExit::Administration {
                    task_id: Some("task-b".to_owned()),
                    intent,
                }
            );
            assert_eq!(state.composer(), "");
            assert!(driver.actions.is_empty());
        }
        Ok(())
    }
}
