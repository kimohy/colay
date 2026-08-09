use thiserror::Error;

use super::{DispatchOutcome, WorkspaceAction, WorkspaceCursor, WorkspaceSnapshot};

/// An opaque identifier assigned to one admitted workspace operation.
///
/// Implementations of [`WorkspaceTransport`] assign these identifiers in
/// monotonically increasing order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorkspaceOperationId(u64);

impl WorkspaceOperationId {
    #[must_use]
    pub fn new(value: u64) -> Self {
        Self(value)
    }
}

/// A checked, monotonically increasing source of workspace operation IDs.
///
/// ```compile_fail
/// use orchestrator_tui::chat::WorkspaceOperationIdAllocator;
///
/// let allocator = WorkspaceOperationIdAllocator::default();
/// let duplicate_source = allocator.clone();
/// ```
#[derive(Debug)]
pub struct WorkspaceOperationIdAllocator {
    next: Option<u64>,
}

impl WorkspaceOperationIdAllocator {
    #[must_use]
    pub const fn new(first: u64) -> Self {
        Self { next: Some(first) }
    }

    /// Allocates one unique operation ID without wrapping or reusing an ID.
    ///
    /// Returns `None` once the `u64` ID space is exhausted.
    #[must_use]
    pub fn allocate(&mut self) -> Option<WorkspaceOperationId> {
        let value = self.next?;
        self.next = value.checked_add(1);
        Some(WorkspaceOperationId::new(value))
    }
}

impl Default for WorkspaceOperationIdAllocator {
    fn default() -> Self {
        Self::new(1)
    }
}

/// A workspace operation that owns all data needed by the worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceRequest {
    Refresh(WorkspaceCursor),
    Dispatch(WorkspaceAction),
    SelectionChanged(Option<String>),
}

/// The typed, single-use result of one workspace operation.
///
/// A transport returns each completion at most once.
#[derive(Debug, PartialEq, Eq)]
pub enum WorkspaceCompletion {
    Refresh {
        operation_id: WorkspaceOperationId,
        result: Result<Box<WorkspaceSnapshot>, DriverError>,
    },
    Dispatch {
        operation_id: WorkspaceOperationId,
        result: Result<DispatchOutcome, DriverError>,
    },
    SelectionChanged {
        operation_id: WorkspaceOperationId,
        result: Result<(), DriverError>,
    },
}

impl WorkspaceCompletion {
    #[must_use]
    pub fn operation_id(&self) -> WorkspaceOperationId {
        match self {
            Self::Refresh { operation_id, .. }
            | Self::Dispatch { operation_id, .. }
            | Self::SelectionChanged { operation_id, .. } => *operation_id,
        }
    }

    #[must_use]
    pub fn matches(&self, operation_id: WorkspaceOperationId, request: &WorkspaceRequest) -> bool {
        self.operation_id() == operation_id
            && matches!(
                (self, request),
                (Self::Refresh { .. }, WorkspaceRequest::Refresh(_))
                    | (Self::Dispatch { .. }, WorkspaceRequest::Dispatch(_))
                    | (
                        Self::SelectionChanged { .. },
                        WorkspaceRequest::SelectionChanged(_)
                    )
            )
    }
}

/// A nonblocking bridge between the terminal thread and a workspace worker.
pub trait WorkspaceTransport {
    /// Attempts to admit `request` without waiting or retrying.
    ///
    /// Returns an operation ID only after the request enters the worker mailbox.
    /// Each successful admission must receive a unique ID that is never reused
    /// by this transport.
    ///
    /// # Errors
    ///
    /// Returns [`DriverError`] when the transport cannot admit the request.
    fn submit(&mut self, request: WorkspaceRequest) -> Result<WorkspaceOperationId, DriverError>;

    /// Attempts to retrieve one completed operation without waiting or retrying.
    ///
    /// Returns `Ok(None)` when no completion is currently available. Each
    /// completion must be returned at most once; implementations must remove it
    /// from their completion source before returning it.
    ///
    /// # Errors
    ///
    /// Returns [`DriverError`] when the transport cannot retrieve completions safely.
    fn try_completion(&mut self) -> Result<Option<WorkspaceCompletion>, DriverError>;
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("{message}")]
pub struct DriverError {
    message: String,
}

impl DriverError {
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

pub trait WorkspaceDriver {
    /// Reads a presentation-safe durable projection after the supplied cursor.
    ///
    /// # Errors
    ///
    /// Returns [`DriverError`] when the backing projection cannot be read safely.
    fn refresh(&mut self, cursor: &WorkspaceCursor) -> Result<WorkspaceSnapshot, DriverError>;

    /// Applies one typed workspace action.
    ///
    /// # Errors
    ///
    /// Returns [`DriverError`] when transport, storage, or other infrastructure prevents the
    /// dispatch attempt from completing. Validation, policy, unavailable, and no-op outcomes are
    /// returned as [`DispatchOutcome::Rejected`].
    fn dispatch(&mut self, action: WorkspaceAction) -> Result<DispatchOutcome, DriverError>;

    /// Persists navigation state without changing the composer target.
    ///
    /// # Errors
    ///
    /// Returns [`DriverError`] when the selected task cannot be stored safely.
    fn selection_changed(&mut self, _task_id: Option<&str>) -> Result<(), DriverError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::{
        DriverError, WorkspaceCompletion, WorkspaceOperationId, WorkspaceRequest,
        WorkspaceTransport,
    };
    use crate::chat::{
        ActionFeedback, ComposerTarget, DispatchOutcome, WorkspaceAction, WorkspaceCursor,
        WorkspaceOperationIdAllocator, WorkspaceSnapshot,
    };

    #[derive(Default)]
    struct ImmediateTransport {
        operation_ids: WorkspaceOperationIdAllocator,
        completions: VecDeque<WorkspaceCompletion>,
    }

    impl WorkspaceTransport for ImmediateTransport {
        fn submit(
            &mut self,
            request: WorkspaceRequest,
        ) -> Result<WorkspaceOperationId, DriverError> {
            let operation_id = self
                .operation_ids
                .allocate()
                .ok_or_else(|| DriverError::new("workspace operation ID space exhausted"))?;
            let completion = match request {
                WorkspaceRequest::Refresh(_) => WorkspaceCompletion::Refresh {
                    operation_id,
                    result: Ok(Box::new(WorkspaceSnapshot::default())),
                },
                WorkspaceRequest::Dispatch(_) => WorkspaceCompletion::Dispatch {
                    operation_id,
                    result: Ok(DispatchOutcome::Accepted(ActionFeedback::info("accepted"))),
                },
                WorkspaceRequest::SelectionChanged(_) => WorkspaceCompletion::SelectionChanged {
                    operation_id,
                    result: Ok(()),
                },
            };
            self.completions.push_back(completion);
            Ok(operation_id)
        }

        fn try_completion(&mut self) -> Result<Option<WorkspaceCompletion>, DriverError> {
            Ok(self.completions.pop_front())
        }
    }

    #[test]
    fn requests_preserve_owned_typed_payloads() {
        let cursor = WorkspaceCursor {
            message_ordinal: 17,
            event_sequence: 29,
        };
        let refresh = WorkspaceRequest::Refresh(cursor.clone());
        assert_eq!(refresh, WorkspaceRequest::Refresh(cursor));

        let dispatch = WorkspaceRequest::Dispatch(WorkspaceAction::SubmitMessage {
            target: ComposerTarget::Task("task-a".to_owned()),
            content: "ship the contract".to_owned(),
        });
        assert_eq!(
            dispatch,
            WorkspaceRequest::Dispatch(WorkspaceAction::SubmitMessage {
                target: ComposerTarget::Task("task-a".to_owned()),
                content: "ship the contract".to_owned(),
            })
        );

        let selection = WorkspaceRequest::SelectionChanged(Some("task-b".to_owned()));
        assert_eq!(
            selection,
            WorkspaceRequest::SelectionChanged(Some("task-b".to_owned()))
        );
    }

    #[test]
    fn operation_id_allocator_issues_unique_ids_without_wrapping_or_reuse() {
        let mut allocator = WorkspaceOperationIdAllocator::new(19);
        let first = allocator.allocate();
        let second = allocator.allocate();
        let third = allocator.allocate();

        assert_eq!(first, Some(WorkspaceOperationId::new(19)));
        assert_eq!(second, Some(WorkspaceOperationId::new(20)));
        assert_eq!(third, Some(WorkspaceOperationId::new(21)));
        assert_ne!(first, second);
        assert_ne!(second, third);

        let mut final_id = WorkspaceOperationIdAllocator::new(u64::MAX);
        assert_eq!(
            final_id.allocate(),
            Some(WorkspaceOperationId::new(u64::MAX))
        );
        assert_eq!(final_id.allocate(), None);
        assert_eq!(final_id.allocate(), None);
    }

    #[test]
    fn transport_assigns_unique_admitted_ids_and_returns_each_completion_once() {
        let mut transport = ImmediateTransport::default();
        let refresh = WorkspaceRequest::Refresh(WorkspaceCursor::default());
        let selection = WorkspaceRequest::SelectionChanged(Some("task-a".to_owned()));

        let refresh_id = transport.submit(refresh.clone()).expect("refresh admitted");
        let selection_id = transport
            .submit(selection.clone())
            .expect("selection admitted");
        assert_ne!(refresh_id, selection_id);

        let refresh_completion = transport
            .try_completion()
            .expect("completion poll succeeds")
            .expect("refresh completion available");
        assert!(refresh_completion.matches(refresh_id, &refresh));

        let selection_completion = transport
            .try_completion()
            .expect("completion poll succeeds")
            .expect("selection completion available");
        assert!(selection_completion.matches(selection_id, &selection));

        assert_eq!(
            transport
                .try_completion()
                .expect("completion poll succeeds"),
            None
        );
    }

    #[test]
    fn completions_preserve_owned_typed_results_and_exact_operation_ids() {
        let refresh_id = WorkspaceOperationId::new(41);
        let refresh = WorkspaceCompletion::Refresh {
            operation_id: refresh_id,
            result: Ok(Box::new(WorkspaceSnapshot::default())),
        };
        assert_eq!(refresh.operation_id(), refresh_id);
        assert_eq!(
            refresh,
            WorkspaceCompletion::Refresh {
                operation_id: refresh_id,
                result: Ok(Box::new(WorkspaceSnapshot::default())),
            }
        );

        let dispatch_id = WorkspaceOperationId::new(42);
        let dispatch = WorkspaceCompletion::Dispatch {
            operation_id: dispatch_id,
            result: Ok(DispatchOutcome::Accepted(ActionFeedback::info("accepted"))),
        };
        assert_eq!(dispatch.operation_id(), dispatch_id);
        assert_eq!(
            dispatch,
            WorkspaceCompletion::Dispatch {
                operation_id: dispatch_id,
                result: Ok(DispatchOutcome::Accepted(ActionFeedback::info("accepted"))),
            }
        );

        let selection_id = WorkspaceOperationId::new(43);
        let selection = WorkspaceCompletion::SelectionChanged {
            operation_id: selection_id,
            result: Ok(()),
        };
        assert_eq!(selection.operation_id(), selection_id);
        assert_eq!(
            selection,
            WorkspaceCompletion::SelectionChanged {
                operation_id: selection_id,
                result: Ok(()),
            }
        );
    }

    #[test]
    fn completion_matches_only_its_exact_operation_id_and_request_kind() {
        let request = WorkspaceRequest::Dispatch(WorkspaceAction::RequestIntegration);
        let completion = WorkspaceCompletion::Dispatch {
            operation_id: WorkspaceOperationId::new(71),
            result: Ok(DispatchOutcome::Rejected(ActionFeedback::warning(
                "blocked",
            ))),
        };

        assert!(completion.matches(WorkspaceOperationId::new(71), &request));
        assert!(!completion.matches(WorkspaceOperationId::new(72), &request));
        assert!(!completion.matches(
            WorkspaceOperationId::new(71),
            &WorkspaceRequest::Refresh(WorkspaceCursor::default())
        ));
        assert!(!completion.matches(
            WorkspaceOperationId::new(71),
            &WorkspaceRequest::SelectionChanged(None)
        ));
    }
}
