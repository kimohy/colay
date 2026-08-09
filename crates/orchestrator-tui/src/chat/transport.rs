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

/// A workspace operation that owns all data needed by the worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceRequest {
    Refresh(WorkspaceCursor),
    Dispatch(WorkspaceAction),
    SelectionChanged(Option<String>),
}

/// The typed result of one workspace operation.
#[derive(Clone, Debug, PartialEq, Eq)]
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
    ///
    /// # Errors
    ///
    /// Returns [`DriverError`] when the transport cannot admit the request.
    fn submit(&mut self, request: WorkspaceRequest) -> Result<WorkspaceOperationId, DriverError>;

    /// Attempts to retrieve one completed operation without waiting or retrying.
    ///
    /// Returns `Ok(None)` when no completion is currently available.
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
    use super::{WorkspaceCompletion, WorkspaceOperationId, WorkspaceRequest};
    use crate::chat::{
        ActionFeedback, ComposerTarget, DispatchOutcome, WorkspaceAction, WorkspaceCursor,
        WorkspaceSnapshot,
    };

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
