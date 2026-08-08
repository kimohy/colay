use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::terminal_text::{
    contains_unsafe_terminal_text, escape_terminal_text, escape_terminal_text_preserving_newlines,
};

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
        require_safe_identity(&self.revision_id, "plan revision ID")?;
        if let Some(requirement_revision_id) = self.requirement_revision_id.as_deref() {
            require_safe_identity(requirement_revision_id, "plan requirement revision ID")?;
        }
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
            require_safe_identity(&node.key, "plan node key")?;
            require_non_blank(&node.title, "plan node title")?;
            require_non_blank(&node.objective, "plan node objective")?;
            require_non_blank(&node.provider, "plan node provider")?;
            require_non_blank(&node.profile, "plan node profile")?;
            if !node_keys.insert(node.key.as_str()) {
                return Err(WorkspaceModelError::DuplicatePlanNode(node.key.clone()));
            }
            for dependency in &node.dependencies {
                require_safe_identity(dependency, "plan node dependency")?;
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
        let mut reason = reason.into();
        sanitize_field(&mut reason);
        self.read_only_reason = Some(reason);
        self.plan_approval = None;
        self.integration_approval = None;
    }

    /// Escapes all untrusted presentation text while retaining exact validated
    /// authority identifiers and hashes byte-for-byte.
    pub fn sanitize_terminal_text(&mut self) {
        sanitize_field(&mut self.repository);
        sanitize_field(&mut self.session_title);
        sanitize_field(&mut self.session_state);
        sanitize_optional_field(&mut self.read_only_reason);
        for task in &mut self.tasks {
            sanitize_field(&mut task.title);
            sanitize_field(&mut task.state);
            sanitize_field(&mut task.state_symbol);
            sanitize_field(&mut task.dependency_status);
        }
        if let Some(plan) = &mut self.plan_approval {
            sanitize_field(&mut plan.objective);
            sanitize_fields(&mut plan.in_scope);
            sanitize_fields(&mut plan.out_of_scope);
            sanitize_fields(&mut plan.acceptance_criteria);
            sanitize_fields(&mut plan.verification_commands);
            sanitize_optional_field(&mut plan.git_root_redacted);
            sanitize_fields(&mut plan.validation_checks);
            sanitize_fields(&mut plan.required_approvals);
            sanitize_fields(&mut plan.risks);
            for node in &mut plan.nodes {
                sanitize_field(&mut node.title);
                sanitize_field(&mut node.objective);
                sanitize_fields(&mut node.constraints);
                sanitize_fields(&mut node.acceptance_criteria);
                sanitize_field(&mut node.provider);
                sanitize_field(&mut node.profile);
                sanitize_fields(&mut node.write_scopes);
                sanitize_fields(&mut node.risks);
                sanitize_field(&mut node.parallel_safety);
            }
        }
        if let Some(integration) = &mut self.integration_approval {
            sanitize_field(&mut integration.destination);
            sanitize_fields(&mut integration.blockers);
            for source in &mut integration.sources {
                sanitize_fields(&mut source.changed_files);
            }
        }
        for message in &mut self.messages {
            sanitize_field(&mut message.role);
            sanitize_field(&mut message.kind);
            sanitize_field(&mut message.state);
            sanitize_multiline_field(&mut message.content);
            sanitize_field(&mut message.created_at);
        }
        for attention in &mut self.attention {
            sanitize_field(&mut attention.label);
        }
        if let Some(inspector) = &mut self.inspector {
            sanitize_field(&mut inspector.state);
            sanitize_field(&mut inspector.provider);
            sanitize_field(&mut inspector.profile);
            sanitize_field(&mut inspector.effort);
            sanitize_field(&mut inspector.progress);
            sanitize_field(&mut inspector.elapsed);
            sanitize_fields(&mut inspector.dependencies);
            sanitize_field(&mut inspector.schedule);
            for instruction in &mut inspector.instructions {
                sanitize_multiline_field(instruction);
            }
            sanitize_field(&mut inspector.worktree);
            sanitize_fields(&mut inspector.changed_files);
            sanitize_fields(&mut inspector.tests);
        }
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
        require_safe_identity(&self.session_id, "session ID")?;
        require_non_blank(&self.session_title, "session title")?;
        require_non_blank(&self.session_state, "session state")?;

        let mut task_ids = HashSet::with_capacity(self.tasks.len());
        for task in &self.tasks {
            require_safe_identity(&task.task_id, "task ID")?;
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
            require_safe_identity(&integration.batch_id, "integration batch ID")?;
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
                require_safe_identity(&source.task_id, "integration source task ID")?;
                require_safe_identity(&source.checkpoint_id, "integration checkpoint ID")?;
                require_safe_identity(&source.verification_id, "integration verification ID")?;
                if !valid_hex(&source.diff_sha256, 64, 64) {
                    return Err(WorkspaceModelError::InvalidIntegrationSourceHash);
                }
            }
        }
        if let Some(inspector) = &self.inspector {
            require_safe_identity(&inspector.task_id, "inspector task ID")?;
            if !task_ids.contains(inspector.task_id.as_str()) {
                return Err(WorkspaceModelError::UnknownTaskReference(
                    inspector.task_id.clone(),
                ));
            }
        }
        for message in &self.messages {
            require_safe_identity(&message.message_id, "message ID")?;
            if let Some(task_id) = message.task_id.as_deref() {
                require_safe_identity(task_id, "message task ID")?;
            }
            if message.state != "streaming" {
                require_non_blank(&message.content, "message content")?;
            }
        }
        for attention in &self.attention {
            require_safe_identity(&attention.key, "attention key")?;
            if let Some(task_id) = attention.task_id.as_deref() {
                require_safe_identity(task_id, "attention task ID")?;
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
        Self::sanitized(FeedbackLevel::Info, message)
    }

    #[must_use]
    pub fn unavailable(feature: &str) -> Self {
        Self::sanitized(
            FeedbackLevel::Warning,
            format!("{feature} becomes available in a later orchestration phase"),
        )
    }

    #[must_use]
    pub fn warning(message: impl Into<String>) -> Self {
        Self::sanitized(FeedbackLevel::Warning, message)
    }

    #[must_use]
    pub fn error(message: impl Into<String>) -> Self {
        Self::sanitized(FeedbackLevel::Error, message)
    }

    fn sanitized(level: FeedbackLevel, message: impl Into<String>) -> Self {
        let mut message = message.into();
        sanitize_field(&mut message);
        Self { level, message }
    }
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum WorkspaceModelError {
    #[error("{0} must not be blank")]
    BlankField(&'static str),
    #[error("{0} contains unsafe terminal text")]
    UnsafeTerminalIdentity(&'static str),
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

fn require_safe_identity(value: &str, field: &'static str) -> Result<(), WorkspaceModelError> {
    require_non_blank(value, field)?;
    if contains_unsafe_terminal_text(value) {
        Err(WorkspaceModelError::UnsafeTerminalIdentity(field))
    } else {
        Ok(())
    }
}

fn sanitize_field(value: &mut String) {
    if let std::borrow::Cow::Owned(escaped) = escape_terminal_text(value) {
        *value = escaped;
    }
}

fn sanitize_multiline_field(value: &mut String) {
    if let std::borrow::Cow::Owned(escaped) = escape_terminal_text_preserving_newlines(value) {
        *value = escaped;
    }
}

fn sanitize_optional_field(value: &mut Option<String>) {
    if let Some(value) = value {
        sanitize_field(value);
    }
}

fn sanitize_fields(values: &mut [String]) {
    for value in values {
        sanitize_field(value);
    }
}

fn valid_hex(value: &str, minimum: usize, maximum: usize) -> bool {
    (minimum..=maximum).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use std::{
        hint::black_box,
        io,
        time::{Duration, Instant},
    };

    use super::{
        ActionFeedback, AttentionItem, AttentionSeverity, ComposerTarget, DaemonConnectivity,
        IntegrationApprovalCard, IntegrationSourceSummary, PlanApprovalCard, PlanNodeSummary,
        TaskInspector, TaskPrimaryControl, TaskSummary, TimelineEntry, WorkspaceModelError,
        WorkspaceSnapshot,
    };

    const HOSTILE_DISPLAY: &str = "\u{d55c}\u{ae00}\u{1f642}\u{1b}]52;c;secret\u{7}\u{9b}[31m\u{202e}\u{202d}\u{2066}\u{2067}\u{2068}\u{2069}\u{206a}\u{206b}\u{206c}\u{206d}\u{206e}\u{206f}\u{2028}\u{2029}\u{200b}\u{2060}\u{feff}\u{e0001}";
    const ESCAPED_DISPLAY: &str = "\u{d55c}\u{ae00}\u{1f642}[U+001B]]52;c;secret[U+0007][U+009B][31m[U+202E][U+202D][U+2066][U+2067][U+2068][U+2069][U+206A][U+206B][U+206C][U+206D][U+206E][U+206F][U+2028][U+2029][U+200B][U+2060][U+FEFF][U+E0001]";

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

    #[allow(clippy::too_many_lines)]
    fn complete_snapshot(display: &str) -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            repository: display.to_owned(),
            session_id: "session-safe".to_owned(),
            session_title: display.to_owned(),
            session_state: display.to_owned(),
            daemon: DaemonConnectivity::Online,
            running_count: 1,
            blocked_count: 1,
            tasks: vec![TaskSummary {
                task_id: "task-safe".to_owned(),
                title: display.to_owned(),
                state: display.to_owned(),
                state_symbol: display.to_owned(),
                dependency_status: display.to_owned(),
                needs_attention: true,
                primary_control: Some(TaskPrimaryControl::Pause),
            }],
            plan_approval: Some(PlanApprovalCard {
                revision_id: "revision-safe".to_owned(),
                proposal_hash: "a".repeat(64),
                objective: display.to_owned(),
                in_scope: vec![display.to_owned()],
                out_of_scope: vec![display.to_owned()],
                acceptance_criteria: vec![display.to_owned()],
                verification_commands: vec![display.to_owned()],
                requirement_revision_id: Some("requirement-safe".to_owned()),
                validation_hash: Some("b".repeat(64)),
                git_root_redacted: Some(display.to_owned()),
                base_commit: Some("c".repeat(40)),
                validation_checks: vec![display.to_owned()],
                required_approvals: vec![display.to_owned()],
                nodes: vec![PlanNodeSummary {
                    key: "node-safe".to_owned(),
                    title: display.to_owned(),
                    objective: display.to_owned(),
                    dependencies: Vec::new(),
                    constraints: vec![display.to_owned()],
                    acceptance_criteria: vec![display.to_owned()],
                    provider: display.to_owned(),
                    profile: display.to_owned(),
                    write_scopes: vec![display.to_owned()],
                    repository_wide_write_scope: false,
                    risks: vec![display.to_owned()],
                    parallel_safety: display.to_owned(),
                }],
                proposed_parallelism: 1,
                risks: vec![display.to_owned()],
            }),
            integration_approval: Some(IntegrationApprovalCard {
                batch_id: "batch-safe".to_owned(),
                preview_hash: "d".repeat(64),
                base_revision: "e".repeat(40),
                destination: display.to_owned(),
                sources: vec![IntegrationSourceSummary {
                    task_id: "task-safe".to_owned(),
                    checkpoint_id: "checkpoint-safe".to_owned(),
                    verification_id: "verification-safe".to_owned(),
                    diff_sha256: "f".repeat(64),
                    changed_files: vec![display.to_owned()],
                }],
                blockers: vec![display.to_owned()],
                approvable: false,
                resolution_available: true,
            }),
            messages: vec![TimelineEntry {
                ordinal: 1,
                message_id: "message-safe".to_owned(),
                task_id: Some("task-safe".to_owned()),
                role: display.to_owned(),
                kind: display.to_owned(),
                state: display.to_owned(),
                content: format!("{display}\nmessage body"),
                created_at: display.to_owned(),
                folded: false,
            }],
            has_older_messages: true,
            attention: vec![AttentionItem {
                key: "attention-safe".to_owned(),
                task_id: Some("task-safe".to_owned()),
                severity: AttentionSeverity::Critical,
                label: display.to_owned(),
            }],
            inspector: Some(TaskInspector {
                task_id: "task-safe".to_owned(),
                state: display.to_owned(),
                provider: display.to_owned(),
                profile: display.to_owned(),
                effort: display.to_owned(),
                progress: display.to_owned(),
                elapsed: display.to_owned(),
                dependencies: vec![display.to_owned()],
                schedule: display.to_owned(),
                instructions: vec![format!("{display}\ninstruction body")],
                worktree: display.to_owned(),
                changed_files: vec![display.to_owned()],
                tests: vec![display.to_owned()],
            }),
            cursor: super::WorkspaceCursor {
                message_ordinal: 1,
                event_sequence: 1,
            },
            read_only_reason: Some(display.to_owned()),
        }
    }

    fn assert_unsafe_identity(snapshot: &WorkspaceSnapshot, field: &'static str) {
        assert_eq!(
            snapshot.validate(),
            Err(WorkspaceModelError::UnsafeTerminalIdentity(field))
        );
    }

    fn required<T>(value: Option<T>, field: &str) -> Result<T, io::Error> {
        value.ok_or_else(|| io::Error::other(format!("test fixture is missing {field}")))
    }

    fn sanitizer_benchmark_snapshot(
        message_count: usize,
        message_bytes: usize,
    ) -> WorkspaceSnapshot {
        let content = "s".repeat(message_bytes);
        WorkspaceSnapshot {
            repository: "safe-repository".to_owned(),
            session_id: "session-benchmark".to_owned(),
            session_title: "safe benchmark".to_owned(),
            session_state: "running".to_owned(),
            messages: (0..message_count)
                .map(|index| TimelineEntry {
                    ordinal: i64::try_from(index).unwrap_or_default(),
                    message_id: format!("message-{index}"),
                    role: "agent".to_owned(),
                    kind: "message".to_owned(),
                    state: "final".to_owned(),
                    content: content.clone(),
                    created_at: "2026-08-09T00:00:00Z".to_owned(),
                    ..TimelineEntry::default()
                })
                .collect(),
            ..WorkspaceSnapshot::default()
        }
    }

    fn benchmark_sanitizer(message_count: usize, message_bytes: usize) -> Duration {
        const SAMPLES: u32 = 3;
        let template = sanitizer_benchmark_snapshot(message_count, message_bytes);
        let mut samples = (0..SAMPLES).map(|_| template.clone()).collect::<Vec<_>>();
        let started = Instant::now();
        for sample in &mut samples {
            sample.sanitize_terminal_text();
            black_box(sample);
        }
        started.elapsed() / SAMPLES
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

    #[test]
    fn sanitizes_every_display_field_without_mutating_source_or_exact_authority()
    -> Result<(), io::Error> {
        let source = complete_snapshot(HOSTILE_DISPLAY);
        assert_eq!(source.validate(), Ok(()));
        let source_before = source.clone();
        let mut presentation = source.clone();

        presentation.sanitize_terminal_text();

        assert_eq!(source, source_before);
        let task = &presentation.tasks[0];
        let plan = required(presentation.plan_approval.as_ref(), "plan")?;
        let node = &plan.nodes[0];
        let integration = required(presentation.integration_approval.as_ref(), "integration")?;
        let integration_source = &integration.sources[0];
        let message = &presentation.messages[0];
        let attention = &presentation.attention[0];
        let inspector = required(presentation.inspector.as_ref(), "inspector")?;
        for value in [
            presentation.repository.as_str(),
            presentation.session_title.as_str(),
            presentation.session_state.as_str(),
            required(presentation.read_only_reason.as_deref(), "reason")?,
            task.title.as_str(),
            task.state.as_str(),
            task.state_symbol.as_str(),
            task.dependency_status.as_str(),
            plan.objective.as_str(),
            plan.in_scope[0].as_str(),
            plan.out_of_scope[0].as_str(),
            plan.acceptance_criteria[0].as_str(),
            plan.verification_commands[0].as_str(),
            required(plan.git_root_redacted.as_deref(), "git root")?,
            plan.validation_checks[0].as_str(),
            plan.required_approvals[0].as_str(),
            plan.risks[0].as_str(),
            node.title.as_str(),
            node.objective.as_str(),
            node.constraints[0].as_str(),
            node.acceptance_criteria[0].as_str(),
            node.provider.as_str(),
            node.profile.as_str(),
            node.write_scopes[0].as_str(),
            node.risks[0].as_str(),
            node.parallel_safety.as_str(),
            integration.destination.as_str(),
            integration_source.changed_files[0].as_str(),
            integration.blockers[0].as_str(),
            message.role.as_str(),
            message.kind.as_str(),
            message.state.as_str(),
            message.created_at.as_str(),
            attention.label.as_str(),
            inspector.state.as_str(),
            inspector.provider.as_str(),
            inspector.profile.as_str(),
            inspector.effort.as_str(),
            inspector.progress.as_str(),
            inspector.elapsed.as_str(),
            inspector.dependencies[0].as_str(),
            inspector.schedule.as_str(),
            inspector.worktree.as_str(),
            inspector.changed_files[0].as_str(),
            inspector.tests[0].as_str(),
        ] {
            assert_eq!(value, ESCAPED_DISPLAY);
        }
        assert_eq!(message.content, format!("{ESCAPED_DISPLAY}\nmessage body"));
        assert_eq!(
            inspector.instructions[0],
            format!("{ESCAPED_DISPLAY}\ninstruction body")
        );
        assert_eq!(presentation.session_id, "session-safe");
        assert_eq!(task.task_id, "task-safe");
        assert_eq!(plan.revision_id, "revision-safe");
        assert_eq!(
            plan.requirement_revision_id.as_deref(),
            Some("requirement-safe")
        );
        assert_eq!(plan.proposal_hash, "a".repeat(64));
        assert_eq!(
            plan.validation_hash.as_deref(),
            Some("b".repeat(64).as_str())
        );
        assert_eq!(plan.base_commit.as_deref(), Some("c".repeat(40).as_str()));
        assert_eq!(node.key, "node-safe");
        assert!(node.dependencies.is_empty());
        assert_eq!(integration.batch_id, "batch-safe");
        assert_eq!(integration.preview_hash, "d".repeat(64));
        assert_eq!(integration.base_revision, "e".repeat(40));
        assert_eq!(integration_source.task_id, "task-safe");
        assert_eq!(integration_source.checkpoint_id, "checkpoint-safe");
        assert_eq!(integration_source.verification_id, "verification-safe");
        assert_eq!(integration_source.diff_sha256, "f".repeat(64));
        assert_eq!(message.message_id, "message-safe");
        assert_eq!(message.task_id.as_deref(), Some("task-safe"));
        assert_eq!(attention.key, "attention-safe");
        assert_eq!(attention.task_id.as_deref(), Some("task-safe"));
        assert_eq!(inspector.task_id, "task-safe");
        Ok(())
    }

    #[test]
    fn rejects_unsafe_terminal_text_in_every_exact_identity_before_presentation()
    -> Result<(), io::Error> {
        let unsafe_value = "exact\u{1b}]52;c;secret";

        let mut snapshot = complete_snapshot("safe");
        snapshot.session_id = unsafe_value.to_owned();
        assert_unsafe_identity(&snapshot, "session ID");

        let mut snapshot = complete_snapshot("safe");
        snapshot.tasks[0].task_id = unsafe_value.to_owned();
        assert_unsafe_identity(&snapshot, "task ID");

        let mut snapshot = complete_snapshot("safe");
        required(snapshot.plan_approval.as_mut(), "plan")?.revision_id = unsafe_value.to_owned();
        assert_unsafe_identity(&snapshot, "plan revision ID");

        let mut snapshot = complete_snapshot("safe");
        required(snapshot.plan_approval.as_mut(), "plan")?.requirement_revision_id =
            Some(unsafe_value.to_owned());
        assert_unsafe_identity(&snapshot, "plan requirement revision ID");

        let mut snapshot = complete_snapshot("safe");
        required(snapshot.plan_approval.as_mut(), "plan")?.nodes[0].key = unsafe_value.to_owned();
        assert_unsafe_identity(&snapshot, "plan node key");

        let mut snapshot = complete_snapshot("safe");
        required(snapshot.plan_approval.as_mut(), "plan")?.nodes[0].dependencies =
            vec![unsafe_value.to_owned()];
        assert_unsafe_identity(&snapshot, "plan node dependency");

        let mut snapshot = complete_snapshot("safe");
        required(snapshot.integration_approval.as_mut(), "integration")?.batch_id =
            unsafe_value.to_owned();
        assert_unsafe_identity(&snapshot, "integration batch ID");

        let mut snapshot = complete_snapshot("safe");
        required(snapshot.integration_approval.as_mut(), "integration")?.sources[0].task_id =
            unsafe_value.to_owned();
        assert_unsafe_identity(&snapshot, "integration source task ID");

        let mut snapshot = complete_snapshot("safe");
        required(snapshot.integration_approval.as_mut(), "integration")?.sources[0].checkpoint_id =
            unsafe_value.to_owned();
        assert_unsafe_identity(&snapshot, "integration checkpoint ID");

        let mut snapshot = complete_snapshot("safe");
        required(snapshot.integration_approval.as_mut(), "integration")?.sources[0]
            .verification_id = unsafe_value.to_owned();
        assert_unsafe_identity(&snapshot, "integration verification ID");

        let mut snapshot = complete_snapshot("safe");
        snapshot.messages[0].message_id = unsafe_value.to_owned();
        assert_unsafe_identity(&snapshot, "message ID");

        let mut snapshot = complete_snapshot("safe");
        snapshot.messages[0].task_id = Some(unsafe_value.to_owned());
        assert_unsafe_identity(&snapshot, "message task ID");

        let mut snapshot = complete_snapshot("safe");
        snapshot.attention[0].key = unsafe_value.to_owned();
        assert_unsafe_identity(&snapshot, "attention key");

        let mut snapshot = complete_snapshot("safe");
        snapshot.attention[0].task_id = Some(unsafe_value.to_owned());
        assert_unsafe_identity(&snapshot, "attention task ID");

        let mut snapshot = complete_snapshot("safe");
        required(snapshot.inspector.as_mut(), "inspector")?.task_id = unsafe_value.to_owned();
        assert_unsafe_identity(&snapshot, "inspector task ID");

        for character in [
            '\u{206a}', '\u{206b}', '\u{206c}', '\u{206d}', '\u{206e}', '\u{206f}',
        ] {
            let mut snapshot = complete_snapshot("safe");
            snapshot.session_id = format!("session-{character}");
            assert_unsafe_identity(&snapshot, "session ID");
        }
        Ok(())
    }

    #[test]
    fn safe_unicode_authorities_and_validated_hashes_remain_byte_identical() -> Result<(), io::Error>
    {
        let exact = "\u{c2dd}\u{bcc4}\u{c790}-\u{1f469}\u{200d}\u{1f4bb}";
        let mut snapshot = complete_snapshot("safe");
        snapshot.session_id = exact.to_owned();
        snapshot.tasks[0].task_id = exact.to_owned();
        let plan = required(snapshot.plan_approval.as_mut(), "plan")?;
        plan.revision_id = exact.to_owned();
        plan.requirement_revision_id = Some(exact.to_owned());
        plan.nodes[0].key = exact.to_owned();
        plan.nodes[0].dependencies = vec![exact.to_owned()];
        let integration = required(snapshot.integration_approval.as_mut(), "integration")?;
        integration.batch_id = exact.to_owned();
        integration.sources[0].task_id = exact.to_owned();
        integration.sources[0].checkpoint_id = exact.to_owned();
        integration.sources[0].verification_id = exact.to_owned();
        snapshot.messages[0].message_id = exact.to_owned();
        snapshot.messages[0].task_id = Some(exact.to_owned());
        snapshot.attention[0].key = exact.to_owned();
        snapshot.attention[0].task_id = Some(exact.to_owned());
        required(snapshot.inspector.as_mut(), "inspector")?.task_id = exact.to_owned();

        assert_eq!(snapshot.validate(), Ok(()));
        snapshot.sanitize_terminal_text();

        let plan = required(snapshot.plan_approval.as_ref(), "plan")?;
        let integration = required(snapshot.integration_approval.as_ref(), "integration")?;
        for value in [
            snapshot.session_id.as_str(),
            snapshot.tasks[0].task_id.as_str(),
            plan.revision_id.as_str(),
            required(
                plan.requirement_revision_id.as_deref(),
                "requirement revision",
            )?,
            plan.nodes[0].key.as_str(),
            plan.nodes[0].dependencies[0].as_str(),
            integration.batch_id.as_str(),
            integration.sources[0].task_id.as_str(),
            integration.sources[0].checkpoint_id.as_str(),
            integration.sources[0].verification_id.as_str(),
            snapshot.messages[0].message_id.as_str(),
            required(snapshot.messages[0].task_id.as_deref(), "message task")?,
            snapshot.attention[0].key.as_str(),
            required(snapshot.attention[0].task_id.as_deref(), "attention task")?,
            required(snapshot.inspector.as_ref(), "inspector")?
                .task_id
                .as_str(),
        ] {
            assert_eq!(value, exact);
        }
        assert_eq!(plan.proposal_hash, "a".repeat(64));
        assert_eq!(
            plan.validation_hash.as_deref(),
            Some("b".repeat(64).as_str())
        );
        assert_eq!(plan.base_commit.as_deref(), Some("c".repeat(40).as_str()));
        assert_eq!(integration.preview_hash, "d".repeat(64));
        assert_eq!(integration.base_revision, "e".repeat(40));
        assert_eq!(integration.sources[0].diff_sha256, "f".repeat(64));
        Ok(())
    }

    #[test]
    fn feedback_and_degradation_text_are_escaped_without_double_escaping_visible_tokens() {
        assert_eq!(
            ActionFeedback::error(HOSTILE_DISPLAY).message,
            ESCAPED_DISPLAY
        );
        assert_eq!(
            ActionFeedback::warning("literal [U+001B]").message,
            "literal [U+001B]"
        );

        let mut snapshot = sample_snapshot();
        snapshot.degrade_local(HOSTILE_DISPLAY);
        assert_eq!(snapshot.read_only_reason.as_deref(), Some(ESCAPED_DISPLAY));
    }

    #[test]
    fn sanitizing_large_safe_fields_preserves_their_string_allocations() -> Result<(), io::Error> {
        let safe_single_line = "safe \u{d55c}\u{ae00} \u{1f469}\u{200d}\u{1f4bb} ".repeat(16_384);
        let safe_multiline = format!("{safe_single_line}\n{safe_single_line}");
        let mut snapshot = complete_snapshot("safe");
        snapshot.repository = safe_single_line.clone();
        snapshot.messages[0].content = safe_multiline.clone();
        required(snapshot.inspector.as_mut(), "inspector")?.instructions[0] =
            safe_multiline.clone();
        let repository_pointer = snapshot.repository.as_ptr();
        let message_pointer = snapshot.messages[0].content.as_ptr();
        let instruction_pointer =
            required(snapshot.inspector.as_ref(), "inspector")?.instructions[0].as_ptr();

        snapshot.sanitize_terminal_text();

        assert_eq!(snapshot.repository, safe_single_line);
        assert_eq!(snapshot.messages[0].content, safe_multiline);
        assert_eq!(snapshot.repository.as_ptr(), repository_pointer);
        assert_eq!(snapshot.messages[0].content.as_ptr(), message_pointer);
        assert_eq!(
            required(snapshot.inspector.as_ref(), "inspector")?.instructions[0].as_ptr(),
            instruction_pointer
        );
        Ok(())
    }

    #[test]
    #[ignore = "manual allocation-aware sanitizer microbenchmark"]
    fn sanitizer_microbenchmark() {
        for (message_count, message_bytes) in
            [(200_usize, 4_096_usize), (200, 16_384), (1, 1_048_576)]
        {
            let elapsed = benchmark_sanitizer(message_count, message_bytes);
            eprintln!(
                "sanitizer {message_count}x{message_bytes}: {:.3} ms",
                elapsed.as_secs_f64() * 1_000.0
            );
        }
    }
}
