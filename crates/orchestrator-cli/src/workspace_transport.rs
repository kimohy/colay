use std::{
    cell::Cell,
    panic,
    sync::Once,
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
    thread,
};

use orchestrator_tui::chat::{
    DriverError, WorkspaceCompletion, WorkspaceDriver, WorkspaceOperationId,
    WorkspaceOperationIdAllocator, WorkspaceRequest, WorkspaceTransport,
};

const WORKSPACE_WORKER_NAME: &str = "colay-workspace-transport";

thread_local! {
    static WORKSPACE_WORKER_PANIC_CONTEXT: Cell<bool> = const { Cell::new(false) };
}

static INSTALL_WORKSPACE_WORKER_PANIC_HOOK: Once = Once::new();

fn should_forward_panic_to_previous_hook() -> bool {
    WORKSPACE_WORKER_PANIC_CONTEXT.with(|context| !context.get())
}

struct WorkspaceWorkerPanicContextGuard {
    previous: bool,
}

impl Drop for WorkspaceWorkerPanicContextGuard {
    fn drop(&mut self) {
        WORKSPACE_WORKER_PANIC_CONTEXT.set(self.previous);
    }
}

fn with_workspace_worker_panic_context<T>(operation: impl FnOnce() -> T) -> T {
    let previous = WORKSPACE_WORKER_PANIC_CONTEXT.replace(true);
    let _guard = WorkspaceWorkerPanicContextGuard { previous };
    operation()
}

pub(crate) fn install_workspace_worker_panic_hook() {
    INSTALL_WORKSPACE_WORKER_PANIC_HOOK.call_once(|| {
        let previous_hook = panic::take_hook();
        panic::set_hook(Box::new(move |panic_info| {
            if should_forward_panic_to_previous_hook() {
                previous_hook(panic_info);
            }
        }));
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkspaceOperationKind {
    Refresh,
    Dispatch,
    SelectionChanged,
}

impl WorkspaceOperationKind {
    fn from_request(request: &WorkspaceRequest) -> Self {
        match request {
            WorkspaceRequest::Refresh(_) => Self::Refresh,
            WorkspaceRequest::Dispatch(_) => Self::Dispatch,
            WorkspaceRequest::SelectionChanged(_) => Self::SelectionChanged,
        }
    }

    fn from_completion(completion: &WorkspaceCompletion) -> Self {
        match completion {
            WorkspaceCompletion::Refresh { .. } => Self::Refresh,
            WorkspaceCompletion::Dispatch { .. } => Self::Dispatch,
            WorkspaceCompletion::SelectionChanged { .. } => Self::SelectionChanged,
        }
    }
}

struct WorkspaceRequestEnvelope {
    operation_id: WorkspaceOperationId,
    request: WorkspaceRequest,
}

#[derive(Clone, Copy)]
struct OutstandingOperation {
    operation_id: WorkspaceOperationId,
    kind: WorkspaceOperationKind,
}

pub(crate) struct WorkspaceTransportActor {
    requests: SyncSender<WorkspaceRequestEnvelope>,
    completions: Receiver<WorkspaceCompletion>,
    operation_ids: WorkspaceOperationIdAllocator,
    outstanding: Option<OutstandingOperation>,
    unavailable: bool,
}

impl WorkspaceTransportActor {
    /// Starts one detached named worker for `driver`.
    ///
    /// The process bootstrap installs the workspace-worker panic hook before it
    /// starts the Tokio runtime or constructs an actor.
    ///
    /// # Errors
    ///
    /// Returns [`DriverError`] if the operating system cannot start the worker.
    pub(crate) fn spawn<D>(mut driver: D) -> Result<Self, DriverError>
    where
        D: WorkspaceDriver + Send + 'static,
    {
        let (request_sender, request_receiver) = mpsc::sync_channel(1);
        let (completion_sender, completion_receiver) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name(WORKSPACE_WORKER_NAME.to_owned())
            .spawn(move || {
                with_workspace_worker_panic_context(|| {
                    while let Ok(envelope) = request_receiver.recv() {
                        let completion = execute_request(&mut driver, envelope);
                        if completion_sender.send(completion).is_err() {
                            break;
                        }
                    }
                });
            })
            .map_err(|error| {
                DriverError::new(format!("cannot start workspace transport worker: {error}"))
            })?;
        drop(worker);
        Ok(Self {
            requests: request_sender,
            completions: completion_receiver,
            operation_ids: WorkspaceOperationIdAllocator::default(),
            outstanding: None,
            unavailable: false,
        })
    }

    fn fail_closed(&mut self, message: &'static str) -> DriverError {
        self.unavailable = true;
        DriverError::new(message)
    }
}

impl WorkspaceTransport for WorkspaceTransportActor {
    fn submit(&mut self, request: WorkspaceRequest) -> Result<WorkspaceOperationId, DriverError> {
        if self.unavailable {
            return Err(DriverError::new("workspace transport is unavailable"));
        }
        if self.outstanding.is_some() {
            return Err(DriverError::new(
                "workspace transport already has an outstanding operation",
            ));
        }
        let operation_id = self.operation_ids.allocate().ok_or_else(|| {
            self.unavailable = true;
            DriverError::new("workspace operation ID space exhausted")
        })?;
        let kind = WorkspaceOperationKind::from_request(&request);
        let envelope = WorkspaceRequestEnvelope {
            operation_id,
            request,
        };
        match self.requests.try_send(envelope) {
            Ok(()) => {
                self.outstanding = Some(OutstandingOperation { operation_id, kind });
                Ok(operation_id)
            }
            Err(TrySendError::Full(_)) => {
                Err(self.fail_closed("workspace transport request mailbox is unexpectedly full"))
            }
            Err(TrySendError::Disconnected(_)) => {
                Err(self.fail_closed("workspace transport worker disconnected"))
            }
        }
    }

    fn try_completion(&mut self) -> Result<Option<WorkspaceCompletion>, DriverError> {
        if self.unavailable {
            return Err(DriverError::new("workspace transport is unavailable"));
        }
        match self.completions.try_recv() {
            Ok(completion) => {
                let Some(outstanding) = self.outstanding else {
                    return Err(self.fail_closed(
                        "workspace transport received a completion without an outstanding operation",
                    ));
                };
                if completion.operation_id() != outstanding.operation_id
                    || WorkspaceOperationKind::from_completion(&completion) != outstanding.kind
                {
                    return Err(self.fail_closed(
                        "workspace transport received a mismatched operation completion",
                    ));
                }
                self.outstanding = None;
                Ok(Some(completion))
            }
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => {
                Err(self.fail_closed("workspace transport worker disconnected"))
            }
        }
    }
}

fn execute_request<D: WorkspaceDriver>(
    driver: &mut D,
    envelope: WorkspaceRequestEnvelope,
) -> WorkspaceCompletion {
    match envelope.request {
        WorkspaceRequest::Refresh(cursor) => WorkspaceCompletion::Refresh {
            operation_id: envelope.operation_id,
            result: driver.refresh(&cursor).map(Box::new),
        },
        WorkspaceRequest::Dispatch(action) => WorkspaceCompletion::Dispatch {
            operation_id: envelope.operation_id,
            result: driver.dispatch(action),
        },
        WorkspaceRequest::SelectionChanged(task_id) => WorkspaceCompletion::SelectionChanged {
            operation_id: envelope.operation_id,
            result: driver.selection_changed(task_id.as_deref()),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::mpsc::{self, Receiver, Sender},
        thread,
        time::{Duration, Instant},
    };

    use anyhow::{Result, anyhow, bail};
    use orchestrator_tui::chat::{
        ActionFeedback, DispatchOutcome, DriverError, WorkspaceAction, WorkspaceCompletion,
        WorkspaceCursor, WorkspaceDriver, WorkspaceOperationId, WorkspaceRequest,
        WorkspaceSnapshot, WorkspaceTransport,
    };

    use super::WorkspaceTransportActor;

    const DEADLOCK_WATCHDOG: Duration = Duration::from_secs(5);

    struct GatedRefreshDriver {
        entered: Sender<()>,
        release: Receiver<()>,
        exited: Option<Sender<()>>,
    }

    impl WorkspaceDriver for GatedRefreshDriver {
        fn refresh(&mut self, cursor: &WorkspaceCursor) -> Result<WorkspaceSnapshot, DriverError> {
            self.entered
                .send(())
                .map_err(|_| DriverError::new("refresh-entry observer disconnected"))?;
            self.release
                .recv()
                .map_err(|_| DriverError::new("refresh-release controller disconnected"))?;
            Ok(WorkspaceSnapshot {
                cursor: cursor.clone(),
                ..WorkspaceSnapshot::default()
            })
        }

        fn dispatch(&mut self, _action: WorkspaceAction) -> Result<DispatchOutcome, DriverError> {
            Err(DriverError::new("gated refresh driver does not dispatch"))
        }
    }

    impl Drop for GatedRefreshDriver {
        fn drop(&mut self) {
            if let Some(exited) = self.exited.take() {
                let _ = exited.send(());
            }
        }
    }

    struct ExactResultDriver;

    impl WorkspaceDriver for ExactResultDriver {
        fn refresh(&mut self, cursor: &WorkspaceCursor) -> Result<WorkspaceSnapshot, DriverError> {
            Ok(WorkspaceSnapshot {
                cursor: cursor.clone(),
                ..WorkspaceSnapshot::default()
            })
        }

        fn dispatch(&mut self, action: WorkspaceAction) -> Result<DispatchOutcome, DriverError> {
            if action == WorkspaceAction::RequestIntegration {
                Ok(DispatchOutcome::Rejected(ActionFeedback::warning(
                    "fixture dispatch rejection",
                )))
            } else {
                Err(DriverError::new("actor changed the dispatch request"))
            }
        }

        fn selection_changed(&mut self, task_id: Option<&str>) -> Result<(), DriverError> {
            if task_id == Some("task-z") {
                Err(DriverError::new("fixture selection failure"))
            } else {
                Err(DriverError::new("actor changed the selection request"))
            }
        }
    }

    struct PanicDriver {
        entered: Sender<()>,
        release: Receiver<()>,
    }

    impl WorkspaceDriver for PanicDriver {
        fn refresh(&mut self, _cursor: &WorkspaceCursor) -> Result<WorkspaceSnapshot, DriverError> {
            self.entered
                .send(())
                .map_err(|_| DriverError::new("panic-entry observer disconnected"))?;
            self.release
                .recv()
                .map_err(|_| DriverError::new("panic-release controller disconnected"))?;
            intentional_worker_panic()
        }

        fn dispatch(&mut self, _action: WorkspaceAction) -> Result<DispatchOutcome, DriverError> {
            Err(DriverError::new("panic driver does not dispatch"))
        }
    }

    #[allow(clippy::panic)]
    fn intentional_worker_panic() -> ! {
        panic!("intentional workspace actor test panic")
    }

    fn receive_with_watchdog<T>(receiver: &Receiver<T>, context: &str) -> Result<T> {
        receiver
            .recv_timeout(DEADLOCK_WATCHDOG)
            .map_err(|error| anyhow!("{context}: {error}"))
    }

    fn next_completion(actor: &mut WorkspaceTransportActor) -> Result<WorkspaceCompletion> {
        let deadline = Instant::now() + DEADLOCK_WATCHDOG;
        loop {
            match actor.try_completion() {
                Ok(Some(completion)) => return Ok(completion),
                Ok(None) if Instant::now() < deadline => thread::yield_now(),
                Ok(None) => bail!("workspace completion watchdog expired"),
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn next_transport_error(actor: &mut WorkspaceTransportActor) -> Result<DriverError> {
        let deadline = Instant::now() + DEADLOCK_WATCHDOG;
        loop {
            match actor.try_completion() {
                Ok(Some(completion)) => {
                    bail!("expected transport disconnect, received {completion:?}")
                }
                Ok(None) if Instant::now() < deadline => thread::yield_now(),
                Ok(None) => bail!("workspace disconnect watchdog expired"),
                Err(error) => return Ok(error),
            }
        }
    }

    fn gated_driver(exited: Option<Sender<()>>) -> (GatedRefreshDriver, Receiver<()>, Sender<()>) {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        (
            GatedRefreshDriver {
                entered: entered_tx,
                release: release_rx,
                exited,
            },
            entered_rx,
            release_tx,
        )
    }

    #[test]
    fn submission_returns_before_a_gated_driver_completion() -> Result<()> {
        let (driver, entered, release) = gated_driver(None);
        let (returned_tx, returned_rx) = mpsc::sync_channel(0);
        let caller = thread::spawn(move || -> Result<(), DriverError> {
            let mut actor = WorkspaceTransportActor::spawn(driver)?;
            let operation_id = actor.submit(WorkspaceRequest::Refresh(WorkspaceCursor {
                message_ordinal: 7,
                event_sequence: 11,
            }))?;
            returned_tx
                .send((actor, operation_id))
                .map_err(|_| DriverError::new("submit-return observer disconnected"))
        });

        receive_with_watchdog(&entered, "gated driver did not start")?;
        let (mut actor, operation_id) =
            receive_with_watchdog(&returned_rx, "submit did not return before release")?;
        caller
            .join()
            .map_err(|_| anyhow!("submit caller panicked"))??;

        release
            .send(())
            .map_err(|_| anyhow!("gated driver release failed"))?;
        assert_eq!(
            next_completion(&mut actor)?,
            WorkspaceCompletion::Refresh {
                operation_id,
                result: Ok(Box::new(WorkspaceSnapshot {
                    cursor: WorkspaceCursor {
                        message_ordinal: 7,
                        event_sequence: 11,
                    },
                    ..WorkspaceSnapshot::default()
                })),
            }
        );
        Ok(())
    }

    #[test]
    fn actor_allows_exactly_one_outstanding_request() -> Result<()> {
        let (driver, entered, release) = gated_driver(None);
        let mut actor = WorkspaceTransportActor::spawn(driver)?;

        let first_id = actor.submit(WorkspaceRequest::Refresh(WorkspaceCursor::default()))?;
        receive_with_watchdog(&entered, "first refresh did not start")?;
        assert_eq!(
            actor.submit(WorkspaceRequest::Refresh(WorkspaceCursor::default())),
            Err(DriverError::new(
                "workspace transport already has an outstanding operation"
            ))
        );

        release
            .send(())
            .map_err(|_| anyhow!("first refresh release failed"))?;
        assert_eq!(next_completion(&mut actor)?.operation_id(), first_id);

        let third_id = actor.submit(WorkspaceRequest::Refresh(WorkspaceCursor {
            message_ordinal: 13,
            event_sequence: 17,
        }))?;
        assert_ne!(third_id, first_id);
        receive_with_watchdog(&entered, "third refresh did not start")?;
        release
            .send(())
            .map_err(|_| anyhow!("third refresh release failed"))?;
        assert_eq!(next_completion(&mut actor)?.operation_id(), third_id);
        Ok(())
    }

    #[test]
    fn actor_preserves_operation_id_kind_and_result() -> Result<()> {
        let mut actor = WorkspaceTransportActor::spawn(ExactResultDriver)?;

        let refresh_cursor = WorkspaceCursor {
            message_ordinal: 23,
            event_sequence: 29,
        };
        let refresh_id = actor.submit(WorkspaceRequest::Refresh(refresh_cursor.clone()))?;
        assert_eq!(refresh_id, WorkspaceOperationId::new(1));
        assert_eq!(
            next_completion(&mut actor)?,
            WorkspaceCompletion::Refresh {
                operation_id: WorkspaceOperationId::new(1),
                result: Ok(Box::new(WorkspaceSnapshot {
                    cursor: refresh_cursor,
                    ..WorkspaceSnapshot::default()
                })),
            }
        );

        let dispatch_id = actor.submit(WorkspaceRequest::Dispatch(
            WorkspaceAction::RequestIntegration,
        ))?;
        assert_eq!(dispatch_id, WorkspaceOperationId::new(2));
        assert_eq!(
            next_completion(&mut actor)?,
            WorkspaceCompletion::Dispatch {
                operation_id: WorkspaceOperationId::new(2),
                result: Ok(DispatchOutcome::Rejected(ActionFeedback::warning(
                    "fixture dispatch rejection"
                ))),
            }
        );

        let selection_id = actor.submit(WorkspaceRequest::SelectionChanged(Some(
            "task-z".to_owned(),
        )))?;
        assert_eq!(selection_id, WorkspaceOperationId::new(3));
        assert_eq!(
            next_completion(&mut actor)?,
            WorkspaceCompletion::SelectionChanged {
                operation_id: WorkspaceOperationId::new(3),
                result: Err(DriverError::new("fixture selection failure")),
            }
        );
        Ok(())
    }

    #[test]
    fn late_result_after_consumer_drop_is_discarded_cleanly() -> Result<()> {
        let (exited_tx, exited_rx) = mpsc::channel();
        let (driver, entered, release) = gated_driver(Some(exited_tx));
        let mut actor = WorkspaceTransportActor::spawn(driver)?;
        let _operation_id = actor.submit(WorkspaceRequest::Refresh(WorkspaceCursor::default()))?;
        receive_with_watchdog(&entered, "refresh did not reach the worker")?;

        drop(actor);
        release
            .send(())
            .map_err(|_| anyhow!("late refresh release failed"))?;
        receive_with_watchdog(&exited_rx, "worker did not exit after consumer drop")?;
        Ok(())
    }

    #[test]
    fn worker_panic_disconnects_without_blocking_the_caller() -> Result<()> {
        super::install_workspace_worker_panic_hook();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let mut actor = WorkspaceTransportActor::spawn(PanicDriver {
            entered: entered_tx,
            release: release_rx,
        })?;
        let _operation_id = actor.submit(WorkspaceRequest::Refresh(WorkspaceCursor::default()))?;
        receive_with_watchdog(&entered_rx, "panic driver did not start")?;
        release_tx
            .send(())
            .map_err(|_| anyhow!("panic driver release failed"))?;

        assert_eq!(
            next_transport_error(&mut actor)?,
            DriverError::new("workspace transport worker disconnected")
        );
        Ok(())
    }

    #[test]
    fn panic_forwarding_is_suppressed_only_inside_workspace_worker_context() {
        assert!(super::should_forward_panic_to_previous_hook());
        super::with_workspace_worker_panic_context(|| {
            assert!(!super::should_forward_panic_to_previous_hook());
        });
        assert!(super::should_forward_panic_to_previous_hook());
    }
}
