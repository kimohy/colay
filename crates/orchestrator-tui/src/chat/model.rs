use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceCursor {
    pub message_ordinal: i64,
    pub event_sequence: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "target", content = "id", rename_all = "snake_case")]
pub enum ComposerTarget {
    #[default]
    Orchestrator,
    Task(String),
    AllRunning,
}

impl ComposerTarget {
    #[must_use]
    pub fn label(&self) -> &str {
        match self {
            Self::Orchestrator => "orchestrator",
            Self::Task(task_id) => task_id,
            Self::AllRunning => "all running",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DaemonConnectivity {
    Online,
    Stale,
    #[default]
    Offline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskPrimaryControl {
    Pause,
    Resume,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSummary {
    pub task_id: String,
    pub title: String,
    pub state: String,
    pub state_symbol: String,
    pub dependency_status: String,
    pub needs_attention: bool,
    #[serde(default)]
    pub primary_control: Option<TaskPrimaryControl>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanNodeSummary {
    pub key: String,
    pub title: String,
    pub objective: String,
    pub dependencies: Vec<String>,
    pub constraints: Vec<String>,
    pub acceptance_criteria: Vec<String>,
    pub provider: String,
    pub profile: String,
    pub write_scopes: Vec<String>,
    pub repository_wide_write_scope: bool,
    pub risks: Vec<String>,
    pub parallel_safety: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanApprovalCard {
    pub revision_id: String,
    pub proposal_hash: String,
    pub objective: String,
    pub in_scope: Vec<String>,
    pub out_of_scope: Vec<String>,
    pub acceptance_criteria: Vec<String>,
    pub verification_commands: Vec<String>,
    pub requirement_revision_id: Option<String>,
    pub validation_hash: Option<String>,
    pub git_root_redacted: Option<String>,
    pub base_commit: Option<String>,
    pub validation_checks: Vec<String>,
    pub required_approvals: Vec<String>,
    pub nodes: Vec<PlanNodeSummary>,
    pub proposed_parallelism: usize,
    pub risks: Vec<String>,
}

impl PlanApprovalCard {
    fn validate(&self) -> Result<(), WorkspaceModelError> {
        require_non_blank(&self.revision_id, "plan revision ID")?;
        if !valid_hex(&self.proposal_hash, 64, 64) {
            return Err(WorkspaceModelError::InvalidProposalHash);
        }
        if self.nodes.is_empty() {
            return Err(WorkspaceModelError::EmptyPlan);
        }
        match (
            self.requirement_revision_id.as_deref(),
            self.validation_hash.as_deref(),
            self.base_commit.as_deref(),
        ) {
            (None, None, None) => {}
            (Some(requirement), Some(validation), Some(base_commit))
                if !requirement.trim().is_empty()
                    && valid_hex(validation, 64, 64)
                    && valid_hex(base_commit, 40, 64)
                    && !self.objective.trim().is_empty()
                    && !self.in_scope.is_empty()
                    && !self.acceptance_criteria.is_empty()
                    && !self.verification_commands.is_empty()
                    && self
                        .git_root_redacted
                        .as_deref()
                        .is_some_and(|root| !root.trim().is_empty())
                    && !self.validation_checks.is_empty()
                    && self
                        .validation_checks
                        .iter()
                        .all(|check| !check.trim().is_empty()) => {}
            _ => return Err(WorkspaceModelError::InvalidPlanValidationAuthority),
        }
        if self
            .in_scope
            .iter()
            .chain(&self.out_of_scope)
            .chain(&self.acceptance_criteria)
            .chain(&self.verification_commands)
            .chain(&self.required_approvals)
            .chain(&self.risks)
            .any(|item| item.trim().is_empty())
        {
            return Err(WorkspaceModelError::InvalidPlanValidationAuthority);
        }
        let mut node_keys = HashSet::with_capacity(self.nodes.len());
        for node in &self.nodes {
            require_non_blank(&node.key, "plan node key")?;
            require_non_blank(&node.title, "plan node title")?;
            require_non_blank(&node.objective, "plan node objective")?;
            require_non_blank(&node.provider, "plan node provider")?;
            require_non_blank(&node.profile, "plan node profile")?;
            if !node_keys.insert(node.key.as_str()) {
                return Err(WorkspaceModelError::DuplicatePlanNode(node.key.clone()));
            }
        }
        if self
            .nodes
            .iter()
            .flat_map(|node| &node.dependencies)
            .any(|dependency| !node_keys.contains(dependency.as_str()))
        {
            return Err(WorkspaceModelError::UnknownPlanDependency);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntegrationSourceSummary {
    pub task_id: String,
    pub checkpoint_id: String,
    pub verification_id: String,
    pub diff_sha256: String,
    pub changed_files: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntegrationApprovalCard {
    pub batch_id: String,
    pub preview_hash: String,
    pub base_revision: String,
    pub destination: String,
    pub sources: Vec<IntegrationSourceSummary>,
    pub blockers: Vec<String>,
    pub approvable: bool,
    pub resolution_available: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineEntry {
    pub ordinal: i64,
    pub message_id: String,
    pub task_id: Option<String>,
    pub role: String,
    pub kind: String,
    pub state: String,
    pub content: String,
    pub created_at: String,
    pub folded: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionSeverity {
    Info,
    #[default]
    Warning,
    Critical,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttentionItem {
    pub key: String,
    pub task_id: Option<String>,
    pub severity: AttentionSeverity,
    pub label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskInspector {
    pub task_id: String,
    pub state: String,
    pub provider: String,
    pub profile: String,
    pub effort: String,
    pub progress: String,
    pub elapsed: String,
    pub dependencies: Vec<String>,
    pub schedule: String,
    pub instructions: Vec<String>,
    pub worktree: String,
    pub changed_files: Vec<String>,
    pub tests: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSnapshot {
    pub repository: String,
    pub session_id: String,
    pub session_title: String,
    pub session_state: String,
    pub daemon: DaemonConnectivity,
    pub running_count: usize,
    pub blocked_count: usize,
    pub tasks: Vec<TaskSummary>,
    pub plan_approval: Option<PlanApprovalCard>,
    pub integration_approval: Option<IntegrationApprovalCard>,
    pub messages: Vec<TimelineEntry>,
    pub has_older_messages: bool,
    pub attention: Vec<AttentionItem>,
    pub inspector: Option<TaskInspector>,
    pub cursor: WorkspaceCursor,
    pub read_only_reason: Option<String>,
}

impl WorkspaceSnapshot {
    /// Conservatively disables local mutation authority while keeping the last
    /// valid projection readable until a later authoritative refresh succeeds.
    pub fn degrade_local(&mut self, reason: impl Into<String>) {
        self.daemon = DaemonConnectivity::Offline;
        self.read_only_reason = Some(reason.into());
        self.plan_approval = None;
        self.integration_approval = None;
    }

    /// Validates presentation identity and cross-row references.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceModelError`] when required strings are blank, task IDs repeat,
    /// or the selected inspector references a task outside the task list. Historical
    /// messages may reference tasks outside the bounded recent-task window.
    pub fn validate(&self) -> Result<(), WorkspaceModelError> {
        require_non_blank(&self.repository, "repository")?;
        require_non_blank(&self.session_id, "session ID")?;
        require_non_blank(&self.session_title, "session title")?;
        require_non_blank(&self.session_state, "session state")?;

        let mut task_ids = HashSet::with_capacity(self.tasks.len());
        for task in &self.tasks {
            require_non_blank(&task.task_id, "task ID")?;
            require_non_blank(&task.title, "task title")?;
            require_non_blank(&task.state, "task state")?;
            if !task_ids.insert(task.task_id.as_str()) {
                return Err(WorkspaceModelError::DuplicateTask(task.task_id.clone()));
            }
        }
        if let Some(plan) = &self.plan_approval {
            plan.validate()?;
        }
        if let Some(integration) = &self.integration_approval {
            require_non_blank(&integration.batch_id, "integration batch ID")?;
            require_non_blank(&integration.destination, "integration destination")?;
            if !valid_hex(&integration.preview_hash, 64, 64) {
                return Err(WorkspaceModelError::InvalidIntegrationPreviewHash);
            }
            if !valid_hex(&integration.base_revision, 40, 64) {
                return Err(WorkspaceModelError::InvalidIntegrationBaseRevision);
            }
            if integration.approvable
                && (integration.sources.is_empty() || !integration.blockers.is_empty())
            {
                return Err(WorkspaceModelError::InvalidIntegrationApprovalState);
            }
            if integration.resolution_available && integration.blockers.is_empty() {
                return Err(WorkspaceModelError::InvalidIntegrationApprovalState);
            }
            for source in &integration.sources {
                require_non_blank(&source.task_id, "integration source task ID")?;
                require_non_blank(&source.checkpoint_id, "integration checkpoint ID")?;
                require_non_blank(&source.verification_id, "integration verification ID")?;
                if !valid_hex(&source.diff_sha256, 64, 64) {
                    return Err(WorkspaceModelError::InvalidIntegrationSourceHash);
                }
            }
        }
        if let Some(inspector) = &self.inspector
            && !task_ids.contains(inspector.task_id.as_str())
        {
            return Err(WorkspaceModelError::UnknownTaskReference(
                inspector.task_id.clone(),
            ));
        }
        for message in &self.messages {
            require_non_blank(&message.message_id, "message ID")?;
            if message.state != "streaming" {
                require_non_blank(&message.content, "message content")?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "intent", rename_all = "snake_case")]
pub enum TaskControlIntent {
    Pause,
    Resume,
    Cancel,
    Handover { provider: String },
    Retry,
    Checkpoint,
    Provider,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdministrationIntent {
    Dashboard,
    Handover,
    Provider,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceAction {
    SubmitMessage {
        target: ComposerTarget,
        content: String,
    },
    RequestTaskControl {
        task_id: String,
        intent: TaskControlIntent,
    },
    RequestPlan {
        goal_message_id: String,
    },
    ApproveGraph {
        revision_id: String,
        proposal_hash: String,
        approved_by: String,
    },
    RequestIntegration,
    ApproveIntegration {
        batch_id: String,
        preview_hash: String,
        approved_by: String,
    },
    CreateResolutionTask {
        batch_id: String,
    },
    OpenAdministration {
        task_id: Option<String>,
        intent: AdministrationIntent,
    },
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackLevel {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionFeedback {
    pub level: FeedbackLevel,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DispatchOutcome {
    Accepted(ActionFeedback),
    Rejected(ActionFeedback),
}

impl ActionFeedback {
    #[must_use]
    pub fn info(message: impl Into<String>) -> Self {
        Self {
            level: FeedbackLevel::Info,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn unavailable(feature: &str) -> Self {
        Self {
            level: FeedbackLevel::Warning,
            message: format!("{feature} becomes available in a later orchestration phase"),
        }
    }

    #[must_use]
    pub fn warning(message: impl Into<String>) -> Self {
        Self {
            level: FeedbackLevel::Warning,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            level: FeedbackLevel::Error,
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum WorkspaceModelError {
    #[error("{0} must not be blank")]
    BlankField(&'static str),
    #[error("duplicate task ID `{0}`")]
    DuplicateTask(String),
    #[error("task reference `{0}` is absent from the workspace task list")]
    UnknownTaskReference(String),
    #[error("plan proposal hash is not a SHA-256 hexadecimal value")]
    InvalidProposalHash,
    #[error("plan validation authority is incomplete or malformed")]
    InvalidPlanValidationAuthority,
    #[error("approvable plan has no nodes")]
    EmptyPlan,
    #[error("duplicate plan node `{0}`")]
    DuplicatePlanNode(String),
    #[error("plan dependency references an unknown node")]
    UnknownPlanDependency,
    #[error("integration preview hash is not a SHA-256 hexadecimal value")]
    InvalidIntegrationPreviewHash,
    #[error("integration base revision is not a hexadecimal Git object ID")]
    InvalidIntegrationBaseRevision,
    #[error("integration source hash is not a SHA-256 hexadecimal value")]
    InvalidIntegrationSourceHash,
    #[error("integration approval state contradicts its sources or blockers")]
    InvalidIntegrationApprovalState,
}

fn require_non_blank(value: &str, field: &'static str) -> Result<(), WorkspaceModelError> {
    if value.trim().is_empty() {
        Err(WorkspaceModelError::BlankField(field))
    } else {
        Ok(())
    }
}

fn valid_hex(value: &str, minimum: usize, maximum: usize) -> bool {
    (minimum..=maximum).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::{
        ComposerTarget, DaemonConnectivity, IntegrationApprovalCard, IntegrationSourceSummary,
        TaskInspector, TaskPrimaryControl, TaskSummary, TimelineEntry, WorkspaceModelError,
        WorkspaceSnapshot,
    };

    fn task(task_id: &str) -> TaskSummary {
        TaskSummary {
            task_id: task_id.to_owned(),
            title: format!("Task {task_id}"),
            state: "running".to_owned(),
            state_symbol: "*".to_owned(),
            dependency_status: "ready".to_owned(),
            needs_attention: false,
            primary_control: Some(TaskPrimaryControl::Pause),
        }
    }

    fn inspector(task_id: &str) -> TaskInspector {
        TaskInspector {
            task_id: task_id.to_owned(),
            state: "running".to_owned(),
            ..TaskInspector::default()
        }
    }

    fn sample_snapshot() -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            repository: "colay".to_owned(),
            session_id: "session-01".to_owned(),
            session_title: "Auth refactor".to_owned(),
            session_state: "running".to_owned(),
            daemon: DaemonConnectivity::Online,
            tasks: vec![task("task-01")],
            messages: vec![TimelineEntry {
                ordinal: 1,
                message_id: "message-01".to_owned(),
                role: "user".to_owned(),
                kind: "user_message".to_owned(),
                state: "final".to_owned(),
                content: "Refactor auth".to_owned(),
                created_at: "2026-07-21T00:00:00Z".to_owned(),
                ..TimelineEntry::default()
            }],
            inspector: Some(inspector("task-01")),
            ..WorkspaceSnapshot::default()
        }
    }

    #[test]
    fn composer_target_round_trip_is_explicit() -> Result<(), serde_json::Error> {
        let target = ComposerTarget::Task("task-03".to_owned());
        let json = serde_json::to_string(&target)?;
        assert_eq!(serde_json::from_str::<ComposerTarget>(&json)?, target);
        assert_eq!(ComposerTarget::default(), ComposerTarget::Orchestrator);
        Ok(())
    }

    #[test]
    fn daemon_connectivity_uses_stable_textual_states() -> Result<(), serde_json::Error> {
        assert_eq!(
            serde_json::to_string(&DaemonConnectivity::Online)?,
            "\"online\""
        );
        assert_eq!(
            serde_json::from_str::<DaemonConnectivity>("\"stale\"")?,
            DaemonConnectivity::Stale
        );
        Ok(())
    }

    #[test]
    fn task_primary_control_is_typed_and_backward_compatible() -> Result<(), serde_json::Error> {
        assert_eq!(
            serde_json::to_string(&TaskPrimaryControl::Resume)?,
            "\"resume\""
        );
        let summary: TaskSummary = serde_json::from_value(serde_json::json!({
            "task_id": "task-01",
            "title": "Task 1",
            "state": "running",
            "state_symbol": "RUN",
            "dependency_status": "ready",
            "needs_attention": false
        }))?;
        assert_eq!(summary.primary_control, None);
        Ok(())
    }

    #[test]
    fn snapshot_rejects_duplicate_tasks_and_orphan_inspector() {
        let mut snapshot = sample_snapshot();
        assert_eq!(snapshot.validate(), Ok(()));

        snapshot.tasks.push(snapshot.tasks[0].clone());
        assert!(snapshot.validate().is_err());

        snapshot.tasks = vec![task("task-01")];
        snapshot.inspector = Some(inspector("task-02"));
        assert!(snapshot.validate().is_err());
    }

    #[test]
    fn snapshot_rejects_blank_identity_and_timeline_content() {
        let mut snapshot = sample_snapshot();
        snapshot.session_id.clear();
        assert!(snapshot.validate().is_err());

        snapshot = sample_snapshot();
        snapshot.messages[0].content.clear();
        assert!(snapshot.validate().is_err());
    }

    #[test]
    fn local_degradation_keeps_readable_state_but_removes_mutation_authority() {
        let mut snapshot = sample_snapshot();
        snapshot.plan_approval = Some(super::PlanApprovalCard::default());
        snapshot.integration_approval = Some(IntegrationApprovalCard::default());
        snapshot.cursor = super::WorkspaceCursor {
            message_ordinal: 42,
            event_sequence: 17,
        };
        let inspector = snapshot.inspector.clone();
        let cursor = snapshot.cursor.clone();

        snapshot.degrade_local("refresh failed; controls are disabled until recovery");

        assert_eq!(snapshot.daemon, DaemonConnectivity::Offline);
        assert_eq!(
            snapshot.read_only_reason.as_deref(),
            Some("refresh failed; controls are disabled until recovery")
        );
        assert!(snapshot.plan_approval.is_none());
        assert!(snapshot.integration_approval.is_none());
        assert_eq!(snapshot.tasks.len(), 1);
        assert_eq!(snapshot.messages.len(), 1);
        assert_eq!(snapshot.inspector, inspector);
        assert_eq!(snapshot.cursor, cursor);
    }

    #[test]
    fn integration_card_requires_exact_hash_and_sources() {
        let mut snapshot = sample_snapshot();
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
        assert_eq!(snapshot.validate(), Ok(()));

        if let Some(card) = snapshot.integration_approval.as_mut() {
            card.preview_hash = "not-a-hash".to_owned();
        }
        assert_eq!(
            snapshot.validate(),
            Err(WorkspaceModelError::InvalidIntegrationPreviewHash)
        );
    }
}
