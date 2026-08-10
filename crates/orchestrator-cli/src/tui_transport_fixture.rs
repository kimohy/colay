use std::{
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    str::FromStr,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail, ensure};
use orchestrator_tui::chat::{
    ActionFeedback, DaemonConnectivity, DispatchOutcome, DriverError, TaskInspector,
    TaskPrimaryControl, TaskSummary, WorkspaceAction, WorkspaceCursor, WorkspaceDriver,
    WorkspaceSnapshot,
};

const FAKE_PROVIDERS_ONLY_ENV: &str = "COLAY_TEST_FAKE_PROVIDERS_ONLY";
const SCENARIO_ENV: &str = "COLAY_TEST_TUI_TRANSPORT_SCENARIO";
const CONTROL_DIR_ENV: &str = "COLAY_TEST_TUI_TRANSPORT_CONTROL_DIR";
const BARRIER_WATCHDOG: Duration = Duration::from_secs(30);
const BARRIER_POLL_INTERVAL: Duration = Duration::from_millis(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FixtureScenario {
    InitialDelay,
    PeriodicDelay,
    DispatchPostRefreshDelay,
    SelectionDelay,
    ReadDisconnect,
    MutationDisconnect,
}

impl FromStr for FixtureScenario {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "initial-delay" => Ok(Self::InitialDelay),
            "periodic-delay" => Ok(Self::PeriodicDelay),
            "dispatch-postrefresh-delay" => Ok(Self::DispatchPostRefreshDelay),
            "selection-delay" => Ok(Self::SelectionDelay),
            "read-disconnect" => Ok(Self::ReadDisconnect),
            "mutation-disconnect" => Ok(Self::MutationDisconnect),
            _ => bail!("unsupported deterministic TUI transport scenario"),
        }
    }
}

#[derive(Clone, Copy)]
enum OperationKind {
    Refresh,
    Dispatch,
    Selection,
}

impl OperationKind {
    const fn label(self) -> &'static str {
        match self {
            Self::Refresh => "refresh",
            Self::Dispatch => "dispatch",
            Self::Selection => "selection",
        }
    }
}

#[derive(Clone, Copy)]
struct Operation {
    kind: OperationKind,
    ordinal: u64,
}

#[derive(Clone, Copy)]
enum ReleaseOutcome {
    Ok,
    DriverError,
    Panic,
}

impl ReleaseOutcome {
    const fn label(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::DriverError => "driver-error",
            Self::Panic => "panic",
        }
    }
}

#[derive(Clone, Copy)]
enum AuditEvent {
    Invoked,
    Complete(AuditOutcome),
}

impl AuditEvent {
    const fn phase(self) -> &'static str {
        match self {
            Self::Invoked => "audit-invoked",
            Self::Complete(_) => "audit-complete",
        }
    }

    const fn outcome(self) -> AuditOutcome {
        match self {
            Self::Invoked => AuditOutcome::Pending,
            Self::Complete(outcome) => outcome,
        }
    }
}

#[derive(Clone, Copy)]
enum AuditOutcome {
    Pending,
    Accepted,
    Persisted,
    Rejected,
    DriverError,
    Panic,
}

impl AuditOutcome {
    const fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Accepted => "accepted",
            Self::Persisted => "persisted",
            Self::Rejected => "rejected",
            Self::DriverError => "driver-error",
            Self::Panic => "panic",
        }
    }
}

pub(crate) struct TuiTransportFixtureDriver {
    scenario: FixtureScenario,
    control_root: ControlRoot,
    watchdog: Duration,
    refresh_ordinal: u64,
    dispatch_ordinal: u64,
    selection_ordinal: u64,
    post_dispatch_refresh_pending: bool,
    dispatch_accepted: bool,
    selected_task: Option<String>,
}

struct ControlRoot {
    path: PathBuf,
    retained: File,
    #[cfg(unix)]
    identity: UnixFileIdentity,
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UnixFileIdentity {
    device: u64,
    inode: u64,
}

pub(crate) enum FixtureOr<T> {
    Fixture(TuiTransportFixtureDriver),
    Production(T),
}

pub(crate) fn fixture_or_else<T>(
    fixture: Option<TuiTransportFixtureDriver>,
    production: impl FnOnce() -> T,
) -> FixtureOr<T> {
    match fixture {
        Some(driver) => FixtureOr::Fixture(driver),
        None => FixtureOr::Production(production()),
    }
}

pub(crate) fn run(driver: TuiTransportFixtureDriver) -> Result<()> {
    let mut transport = crate::workspace_transport::WorkspaceTransportActor::spawn(driver)?;
    let mut workspace_state = orchestrator_tui::chat::WorkspaceState::default();
    match orchestrator_tui::chat::run_workspace_session(&mut transport, &mut workspace_state)? {
        orchestrator_tui::chat::WorkspaceExit::Quit => Ok(()),
        orchestrator_tui::chat::WorkspaceExit::Administration { .. } => {
            bail!("administration is unavailable in deterministic TUI transport fixtures")
        }
    }
}

impl TuiTransportFixtureDriver {
    fn new(scenario: FixtureScenario, control_root: ControlRoot) -> Self {
        Self {
            scenario,
            control_root,
            watchdog: BARRIER_WATCHDOG,
            refresh_ordinal: 0,
            dispatch_ordinal: 0,
            selection_ordinal: 0,
            post_dispatch_refresh_pending: false,
            dispatch_accepted: false,
            selected_task: None,
        }
    }

    #[cfg(test)]
    const fn scenario(&self) -> FixtureScenario {
        self.scenario
    }

    #[cfg(test)]
    fn control_dir(&self) -> &Path {
        &self.control_root.path
    }

    fn next_ordinal(counter: &mut u64) -> Result<u64, DriverError> {
        *counter = counter
            .checked_add(1)
            .ok_or_else(|| DriverError::new("fixture operation ordinal space exhausted"))?;
        Ok(*counter)
    }

    fn apply_barrier(&self, operation: Operation) -> Result<(), DriverError> {
        match self.wait_at_barrier(operation)? {
            ReleaseOutcome::Ok => Ok(()),
            ReleaseOutcome::DriverError => Err(DriverError::new(format!(
                "fixture requested driver error for {} operation {}",
                operation.kind.label(),
                operation.ordinal
            ))),
            ReleaseOutcome::Panic => intentional_fixture_panic(),
        }
    }

    fn apply_audited_barrier(&self, operation: Operation) -> Result<(), DriverError> {
        let release = match self.wait_at_barrier(operation) {
            Ok(release) => release,
            Err(error) => {
                self.create_audit_marker(
                    operation,
                    AuditEvent::Complete(AuditOutcome::DriverError),
                )?;
                return Err(error);
            }
        };
        match release {
            ReleaseOutcome::Ok => Ok(()),
            ReleaseOutcome::DriverError => {
                self.create_audit_marker(
                    operation,
                    AuditEvent::Complete(AuditOutcome::DriverError),
                )?;
                Err(DriverError::new(format!(
                    "fixture requested driver error for {} operation {}",
                    operation.kind.label(),
                    operation.ordinal
                )))
            }
            ReleaseOutcome::Panic => {
                self.create_audit_marker(operation, AuditEvent::Complete(AuditOutcome::Panic))?;
                intentional_fixture_panic()
            }
        }
    }

    fn wait_at_barrier(&self, operation: Operation) -> Result<ReleaseOutcome, DriverError> {
        self.verify_control_root()?;
        self.create_marker(
            operation,
            "entered",
            &format!(
                "{{\"operation_kind\":\"{}\",\"ordinal\":{},\"phase\":\"entered\"}}\n",
                operation.kind.label(),
                operation.ordinal
            ),
        )?;
        let deadline = Instant::now() + self.watchdog;
        let release = loop {
            if let Some(outcome) = self.read_release(operation)? {
                break outcome;
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(DriverError::new(format!(
                    "fixture barrier watchdog expired for {} operation {}",
                    operation.kind.label(),
                    operation.ordinal
                )));
            }
            thread::sleep(BARRIER_POLL_INTERVAL.min(deadline.saturating_duration_since(now)));
        };
        self.create_marker(
            operation,
            "complete",
            &format!(
                "{{\"operation_kind\":\"{}\",\"ordinal\":{},\"phase\":\"complete\",\"outcome\":\"{}\"}}\n",
                operation.kind.label(),
                operation.ordinal,
                release.label()
            ),
        )?;
        Ok(release)
    }

    fn verify_control_root(&self) -> Result<(), DriverError> {
        self.control_root.verify().map_err(fixture_driver_error)
    }

    fn marker_path(&self, operation: Operation, suffix: &str) -> PathBuf {
        self.control_root.path.join(format!(
            "{}-{}.{}",
            operation.kind.label(),
            operation.ordinal,
            suffix
        ))
    }

    fn create_marker(
        &self,
        operation: Operation,
        phase: &str,
        content: &str,
    ) -> Result<(), DriverError> {
        self.verify_control_root()?;
        let path = self.marker_path(operation, &format!("{phase}.json"));
        orchestrator_state::reject_symlink_components(&path).map_err(fixture_driver_error)?;
        let mut marker = open_new_marker(&path).map_err(fixture_driver_error)?;
        validate_open_child(&self.control_root, &path, &marker, None)
            .map_err(fixture_driver_error)?;
        marker
            .write_all(content.as_bytes())
            .and_then(|()| marker.sync_all())
            .map_err(fixture_driver_error)?;
        validate_open_child(&self.control_root, &path, &marker, None).map_err(fixture_driver_error)
    }

    fn create_audit_marker(
        &self,
        operation: Operation,
        event: AuditEvent,
    ) -> Result<(), DriverError> {
        // Mutation and selection calls are input-driven, so their inventory is
        // deterministic. Refresh invocation counts are cadence-dependent and
        // remain observable only through fixed barriers plus runtime cadence
        // tests. No action, draft, target, task ID, or error detail enters this
        // feature-only audit channel.
        self.create_marker(
            operation,
            event.phase(),
            &format!(
                "{{\"operation_kind\":\"{}\",\"ordinal\":{},\"phase\":\"{}\",\"outcome\":\"{}\"}}\n",
                operation.kind.label(),
                operation.ordinal,
                event.phase(),
                event.outcome().label()
            ),
        )
    }

    fn read_release(&self, operation: Operation) -> Result<Option<ReleaseOutcome>, DriverError> {
        self.verify_control_root()?;
        let path = self.marker_path(operation, "release");
        orchestrator_state::reject_symlink_components(&path).map_err(fixture_driver_error)?;
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(fixture_driver_error(error)),
        };
        if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > 13 {
            return Err(DriverError::new(
                "fixture release must be a small non-link regular file",
            ));
        }
        let mut release = open_existing_child(&path).map_err(fixture_driver_error)?;
        validate_open_child(&self.control_root, &path, &release, Some(&metadata))
            .map_err(fixture_driver_error)?;
        let mut content = Vec::with_capacity(13);
        (&mut release)
            .take(13)
            .read_to_end(&mut content)
            .map_err(fixture_driver_error)?;
        validate_open_child(&self.control_root, &path, &release, Some(&metadata))
            .map_err(fixture_driver_error)?;
        let opened_length = release.metadata().map_err(fixture_driver_error)?.len();
        if opened_length > 13 || opened_length != u64::try_from(content.len()).unwrap_or(u64::MAX) {
            return Err(DriverError::new(
                "fixture release must remain an exact bounded token while open",
            ));
        }
        match content.as_slice() {
            b"ok" => Ok(Some(ReleaseOutcome::Ok)),
            b"driver-error" => Ok(Some(ReleaseOutcome::DriverError)),
            b"panic" => Ok(Some(ReleaseOutcome::Panic)),
            _ => Err(DriverError::new(
                "fixture release content must be exactly ok, driver-error, or panic",
            )),
        }
    }

    fn snapshot(&self, cursor: &WorkspaceCursor) -> WorkspaceSnapshot {
        let inspector = self.selected_task.as_deref().map(fixed_task_inspector);
        WorkspaceSnapshot {
            repository: "fixture-workspace".to_owned(),
            session_id: "fixture-session".to_owned(),
            session_title: "Deterministic transport QA".to_owned(),
            session_state: if self.dispatch_accepted {
                "dispatch accepted".to_owned()
            } else {
                "ready".to_owned()
            },
            daemon: DaemonConnectivity::Online,
            running_count: 1,
            blocked_count: 1,
            tasks: vec![
                TaskSummary {
                    task_id: "task-alpha".to_owned(),
                    title: "Alpha fixture task".to_owned(),
                    state: "running".to_owned(),
                    state_symbol: "RUN".to_owned(),
                    dependency_status: "ready".to_owned(),
                    needs_attention: false,
                    primary_control: Some(TaskPrimaryControl::Pause),
                },
                TaskSummary {
                    task_id: "task-beta".to_owned(),
                    title: "Beta fixture task".to_owned(),
                    state: "blocked".to_owned(),
                    state_symbol: "BLOCK".to_owned(),
                    dependency_status: "waiting".to_owned(),
                    needs_attention: true,
                    primary_control: Some(TaskPrimaryControl::Resume),
                },
            ],
            cursor: cursor.clone(),
            inspector,
            ..WorkspaceSnapshot::default()
        }
    }
}

impl WorkspaceDriver for TuiTransportFixtureDriver {
    fn refresh(&mut self, cursor: &WorkspaceCursor) -> Result<WorkspaceSnapshot, DriverError> {
        self.verify_control_root()?;
        let ordinal = Self::next_ordinal(&mut self.refresh_ordinal)?;
        let operation = Operation {
            kind: OperationKind::Refresh,
            ordinal,
        };
        let is_post_dispatch = self.scenario == FixtureScenario::DispatchPostRefreshDelay
            && self.post_dispatch_refresh_pending;
        let gated = matches!(
            (self.scenario, ordinal),
            (
                FixtureScenario::PeriodicDelay | FixtureScenario::ReadDisconnect,
                2
            ) | (FixtureScenario::InitialDelay, 1)
        ) || is_post_dispatch;
        if is_post_dispatch {
            self.post_dispatch_refresh_pending = false;
        }
        if gated {
            self.apply_barrier(operation)?;
        }
        Ok(self.snapshot(cursor))
    }

    fn dispatch(&mut self, _action: WorkspaceAction) -> Result<DispatchOutcome, DriverError> {
        self.verify_control_root()?;
        let ordinal = Self::next_ordinal(&mut self.dispatch_ordinal)?;
        let operation = Operation {
            kind: OperationKind::Dispatch,
            ordinal,
        };
        self.create_audit_marker(operation, AuditEvent::Invoked)?;
        if matches!(
            (self.scenario, ordinal),
            (
                FixtureScenario::DispatchPostRefreshDelay | FixtureScenario::MutationDisconnect,
                1
            )
        ) {
            self.apply_audited_barrier(operation)?;
        }
        self.create_audit_marker(operation, AuditEvent::Complete(AuditOutcome::Accepted))?;
        self.dispatch_accepted = true;
        self.post_dispatch_refresh_pending =
            self.scenario == FixtureScenario::DispatchPostRefreshDelay;
        Ok(DispatchOutcome::Accepted(ActionFeedback::info(
            "fixture dispatch accepted",
        )))
    }

    fn selection_changed(&mut self, task_id: Option<&str>) -> Result<(), DriverError> {
        self.verify_control_root()?;
        let ordinal = Self::next_ordinal(&mut self.selection_ordinal)?;
        let operation = Operation {
            kind: OperationKind::Selection,
            ordinal,
        };
        self.create_audit_marker(operation, AuditEvent::Invoked)?;
        if task_id.is_some_and(|task_id| !matches!(task_id, "task-alpha" | "task-beta")) {
            self.create_audit_marker(operation, AuditEvent::Complete(AuditOutcome::Rejected))?;
            return Err(DriverError::new(
                "fixture selection references an unknown task",
            ));
        }
        if self.scenario == FixtureScenario::SelectionDelay && ordinal == 1 {
            self.apply_audited_barrier(operation)?;
        }
        self.create_audit_marker(operation, AuditEvent::Complete(AuditOutcome::Persisted))?;
        self.selected_task = task_id.map(str::to_owned);
        Ok(())
    }
}

pub(crate) fn driver_from_environment() -> Result<Option<TuiTransportFixtureDriver>> {
    let fake_only = std::env::var_os(FAKE_PROVIDERS_ONLY_ENV);
    let scenario = std::env::var_os(SCENARIO_ENV);
    let control_dir = std::env::var_os(CONTROL_DIR_ENV);
    activate_from_values(
        fake_only.as_deref(),
        scenario.as_deref(),
        control_dir.as_deref(),
    )
}

fn activate_from_values(
    fake_only: Option<&OsStr>,
    scenario: Option<&OsStr>,
    control_dir: Option<&OsStr>,
) -> Result<Option<TuiTransportFixtureDriver>> {
    if scenario.is_none() && control_dir.is_none() {
        return Ok(None);
    }
    ensure!(
        fake_only == Some(OsStr::new("1")),
        "deterministic TUI transport fixture requires the exact fake-provider guard"
    );
    let scenario = scenario
        .context("deterministic TUI transport fixture scenario is missing")?
        .to_str()
        .context("deterministic TUI transport fixture scenario is not Unicode")?
        .parse()?;
    let control_dir =
        control_dir.context("deterministic TUI transport fixture control directory is missing")?;
    let control_root = pin_control_dir(Path::new(control_dir))?;
    Ok(Some(TuiTransportFixtureDriver::new(scenario, control_root)))
}

fn pin_control_dir(path: &Path) -> Result<ControlRoot> {
    ensure!(
        path.is_absolute(),
        "deterministic TUI transport fixture control directory must be absolute"
    );
    orchestrator_state::reject_symlink_components(path)?;
    let metadata = fs::symlink_metadata(path)
        .with_context(|| "cannot inspect deterministic TUI transport fixture control directory")?;
    ensure!(
        metadata.is_dir() && !metadata.file_type().is_symlink(),
        "deterministic TUI transport fixture control directory must be a non-link directory"
    );
    let canonical = fs::canonicalize(path)
        .context("cannot canonicalize deterministic TUI transport fixture control directory")?;
    orchestrator_state::reject_symlink_components(&canonical)?;
    let retained = open_control_root(&canonical)
        .context("cannot pin deterministic TUI transport fixture control directory")?;
    validate_directory_handle(&canonical, &retained)?;
    #[cfg(unix)]
    let identity = unix_file_identity(&retained.metadata()?);
    let control_root = ControlRoot {
        path: canonical,
        retained,
        #[cfg(unix)]
        identity,
    };
    control_root.verify()?;
    ensure!(
        fs::read_dir(&control_root.path)
            .context("cannot enumerate deterministic TUI transport fixture control directory")?
            .next()
            .transpose()?
            .is_none(),
        "deterministic TUI transport fixture control directory must be empty"
    );
    control_root.verify()?;
    Ok(control_root)
}

impl ControlRoot {
    fn verify(&self) -> Result<()> {
        orchestrator_state::reject_symlink_components(&self.path)?;
        let path_metadata = fs::symlink_metadata(&self.path)
            .context("cannot inspect pinned TUI fixture control root")?;
        ensure_directory_metadata(&path_metadata)?;
        let observed = fs::canonicalize(&self.path)
            .context("cannot canonicalize pinned TUI fixture control root")?;
        ensure!(
            observed == self.path,
            "fixture control root identity changed"
        );
        validate_directory_handle(&self.path, &self.retained)?;

        #[cfg(unix)]
        ensure!(
            unix_file_identity(&path_metadata) == self.identity
                && unix_file_identity(&self.retained.metadata()?) == self.identity,
            "fixture control root identity changed"
        );

        // This fixture channel is not a general filesystem sandbox: its private,
        // empty parent is owned by the QA runner. Stable Rust has no portable
        // handle-relative open API. We therefore retain and revalidate the root
        // around every child open. Linux/macOS also reject a final symlink in the
        // kernel and compare (device, inode); Windows keeps a directory handle
        // without FILE_SHARE_DELETE, preventing replacement for its lifetime.
        Ok(())
    }
}

fn validate_directory_handle(path: &Path, directory: &File) -> Result<()> {
    let metadata = directory
        .metadata()
        .with_context(|| format!("cannot inspect pinned directory handle: {}", path.display()))?;
    ensure_directory_metadata(&metadata)
}

fn ensure_directory_metadata(metadata: &fs::Metadata) -> Result<()> {
    ensure!(
        metadata.is_dir() && !metadata.file_type().is_symlink(),
        "fixture control root is not a non-link directory"
    );
    #[cfg(windows)]
    ensure!(
        !metadata_is_windows_reparse_point(metadata),
        "fixture control root is a Windows reparse point"
    );
    Ok(())
}

fn validate_open_child(
    root: &ControlRoot,
    path: &Path,
    file: &File,
    before: Option<&fs::Metadata>,
) -> Result<()> {
    root.verify()?;
    ensure!(
        path.parent() == Some(root.path.as_path()),
        "fixture child path escaped the pinned control root"
    );
    orchestrator_state::reject_symlink_components(path)?;
    let path_metadata = fs::symlink_metadata(path)
        .with_context(|| format!("cannot inspect fixture child: {}", path.display()))?;
    let opened_metadata = file
        .metadata()
        .with_context(|| format!("cannot inspect opened fixture child: {}", path.display()))?;
    ensure_regular_child_metadata(&path_metadata)?;
    ensure_regular_child_metadata(&opened_metadata)?;
    let canonical = fs::canonicalize(path)
        .with_context(|| format!("cannot canonicalize fixture child: {}", path.display()))?;
    ensure!(canonical == path, "fixture child identity changed");

    #[cfg(unix)]
    {
        let opened_identity = unix_file_identity(&opened_metadata);
        ensure!(
            unix_file_identity(&path_metadata) == opened_identity
                && before.is_none_or(|metadata| unix_file_identity(metadata) == opened_identity),
            "fixture child identity changed"
        );
    }
    #[cfg(not(unix))]
    let _ = before;

    // On Windows each child handle also excludes FILE_SHARE_DELETE and uses
    // FILE_FLAG_OPEN_REPARSE_POINT, so the validated regular file cannot be
    // replaced or redirected while it is read/written. On Unix/macOS, the
    // opened handle is compared to both pre-open and post-open (device, inode).
    root.verify()
}

fn ensure_regular_child_metadata(metadata: &fs::Metadata) -> Result<()> {
    ensure!(
        metadata.is_file() && !metadata.file_type().is_symlink(),
        "fixture child is not a non-link regular file"
    );
    #[cfg(windows)]
    ensure!(
        !metadata_is_windows_reparse_point(metadata),
        "fixture child is a Windows reparse point"
    );
    Ok(())
}

#[cfg(unix)]
fn unix_file_identity(metadata: &fs::Metadata) -> UnixFileIdentity {
    use std::os::unix::fs::MetadataExt as _;

    UnixFileIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    }
}

#[cfg(windows)]
fn metadata_is_windows_reparse_point(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn open_control_root(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    configure_no_follow(&mut options);
    options.open(path)
}

#[cfg(windows)]
fn open_control_root(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt as _;

    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

    let mut options = OpenOptions::new();
    options
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
    options.open(path)
}

#[cfg(not(windows))]
fn open_new_marker(path: &Path) -> std::io::Result<File> {
    // Rust's create_new contract is atomic and fails when the destination is an
    // existing symlink, so it never follows a pre-existing link.
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    configure_no_follow(&mut options);
    options.open(path)
}

#[cfg(windows)]
fn open_new_marker(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt as _;

    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

    let mut options = OpenOptions::new();
    options
        .create_new(true)
        .write(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    options.open(path)
}

#[cfg(not(windows))]
fn open_existing_child(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    configure_no_follow(&mut options);
    options.open(path)
}

#[cfg(unix)]
fn configure_no_follow(options: &mut OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt as _;

    options.custom_flags(libc::O_NOFOLLOW);
}

#[cfg(all(not(windows), not(unix)))]
fn configure_no_follow(_options: &mut OpenOptions) {
    // Unix and Windows are the supported fixture QA hosts. Other targets retain
    // the surrounding link and identity validation and fail closed when they
    // observe a replacement.
}

#[cfg(windows)]
fn open_existing_child(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt as _;

    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

    let mut options = OpenOptions::new();
    options
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    options.open(path)
}

fn fixed_task_inspector(task_id: &str) -> TaskInspector {
    TaskInspector {
        task_id: task_id.to_owned(),
        state: if task_id == "task-alpha" {
            "running".to_owned()
        } else {
            "blocked".to_owned()
        },
        provider: "fixture-provider".to_owned(),
        profile: "fixture-profile".to_owned(),
        effort: "fixture".to_owned(),
        progress: "deterministic".to_owned(),
        elapsed: "0s".to_owned(),
        dependencies: Vec::new(),
        schedule: "fixture-only".to_owned(),
        instructions: Vec::new(),
        worktree: "none".to_owned(),
        changed_files: Vec::new(),
        tests: Vec::new(),
    }
}

fn fixture_driver_error(error: impl std::fmt::Display) -> DriverError {
    DriverError::new(error.to_string())
}

#[allow(clippy::panic)]
fn intentional_fixture_panic() -> ! {
    panic!("intentional deterministic TUI transport fixture disconnect")
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        ffi::OsStr,
        fs,
        path::Path,
        thread,
        time::{Duration, Instant},
    };

    use anyhow::{Context as _, Result, bail};
    use orchestrator_tui::chat::{
        ComposerTarget, WorkspaceAction, WorkspaceCursor, WorkspaceDriver, WorkspaceRequest,
        WorkspaceTransport,
    };

    #[cfg(unix)]
    use super::open_existing_child;
    use super::{
        FixtureOr, FixtureScenario, TuiTransportFixtureDriver, activate_from_values,
        fixture_or_else,
    };
    use crate::workspace_transport::{
        WorkspaceTransportActor, install_workspace_worker_panic_hook,
    };

    const TEST_WATCHDOG: Duration = Duration::from_secs(5);

    fn canonical_empty_directory() -> Result<tempfile::TempDir> {
        tempfile::tempdir().map_err(Into::into)
    }

    fn activate(scenario: &str, control_dir: &Path) -> Result<TuiTransportFixtureDriver> {
        let control_dir = fs::canonicalize(control_dir)?;
        activate_from_values(
            Some(OsStr::new("1")),
            Some(OsStr::new(scenario)),
            Some(control_dir.as_os_str()),
        )?
        .context("fixture should activate")
    }

    fn write_release(control_dir: &Path, kind: &str, ordinal: u64, outcome: &str) -> Result<()> {
        fs::write(
            control_dir.join(format!("{kind}-{ordinal}.release")),
            outcome,
        )?;
        Ok(())
    }

    fn wait_for_actor_error(actor: &mut WorkspaceTransportActor) -> Result<String> {
        let deadline = Instant::now() + TEST_WATCHDOG;
        loop {
            match actor.try_completion() {
                Ok(Some(completion)) => bail!("expected disconnect, got {completion:?}"),
                Ok(None) if Instant::now() < deadline => thread::yield_now(),
                Ok(None) => bail!("actor disconnect watchdog expired"),
                Err(error) => return Ok(error.to_string()),
            }
        }
    }

    #[test]
    fn scenario_parser_accepts_only_the_six_fixed_names() -> Result<()> {
        let cases = [
            ("initial-delay", FixtureScenario::InitialDelay),
            ("periodic-delay", FixtureScenario::PeriodicDelay),
            (
                "dispatch-postrefresh-delay",
                FixtureScenario::DispatchPostRefreshDelay,
            ),
            ("selection-delay", FixtureScenario::SelectionDelay),
            ("read-disconnect", FixtureScenario::ReadDisconnect),
            ("mutation-disconnect", FixtureScenario::MutationDisconnect),
        ];
        for (value, expected) in cases {
            assert_eq!(value.parse::<FixtureScenario>()?, expected);
        }
        for rejected in ["", "initial", "INITIAL-DELAY", "custom", "../escape"] {
            assert!(rejected.parse::<FixtureScenario>().is_err(), "{rejected}");
        }
        Ok(())
    }

    #[test]
    fn activation_requires_the_complete_exact_guard_tuple() -> Result<()> {
        let directory = canonical_empty_directory()?;
        let root = fs::canonicalize(directory.path())?;

        for (fake_only, scenario, control_dir) in [
            (None, Some(OsStr::new("initial-delay")), None),
            (None, None, Some(root.as_os_str())),
            (
                None,
                Some(OsStr::new("initial-delay")),
                Some(root.as_os_str()),
            ),
            (
                Some(OsStr::new("0")),
                Some(OsStr::new("initial-delay")),
                Some(root.as_os_str()),
            ),
            (
                Some(OsStr::new("1")),
                Some(OsStr::new("custom")),
                Some(root.as_os_str()),
            ),
        ] {
            assert!(
                activate_from_values(fake_only, scenario, control_dir).is_err(),
                "partial or malformed activation unexpectedly succeeded"
            );
        }

        let activation = activate_from_values(
            Some(OsStr::new("1")),
            Some(OsStr::new("initial-delay")),
            Some(root.as_os_str()),
        )?
        .context("complete guard tuple should activate")?;
        assert_eq!(activation.scenario(), FixtureScenario::InitialDelay);
        assert_eq!(activation.control_dir(), root);
        Ok(())
    }

    #[test]
    fn shared_fake_only_guard_without_fixture_intent_is_inert() -> Result<()> {
        for fake_only in [
            None,
            Some(OsStr::new("1")),
            Some(OsStr::new("0")),
            Some(OsStr::new("")),
        ] {
            assert!(
                activate_from_values(fake_only, None, None)?.is_none(),
                "shared fake-only guard unexpectedly activated the TUI fixture"
            );
        }
        Ok(())
    }

    #[test]
    fn activation_rejects_relative_nonempty_and_file_control_roots() -> Result<()> {
        assert!(
            activate_from_values(
                Some(OsStr::new("1")),
                Some(OsStr::new("initial-delay")),
                Some(OsStr::new("relative-control")),
            )
            .is_err()
        );

        let nonempty = canonical_empty_directory()?;
        fs::write(nonempty.path().join("existing"), b"occupied")?;
        assert!(activate("initial-delay", nonempty.path()).is_err());

        let holder = canonical_empty_directory()?;
        let file = holder.path().join("control-file");
        fs::write(&file, b"")?;
        assert!(activate("initial-delay", &file).is_err());
        Ok(())
    }

    #[test]
    fn activated_fixture_short_circuits_the_production_connect_factory() -> Result<()> {
        let directory = canonical_empty_directory()?;
        let fixture = activate("initial-delay", directory.path())?;
        let production_connect_called = Cell::new(false);

        let selected = fixture_or_else(Some(fixture), || {
            production_connect_called.set(true);
            "production-connect-future"
        });

        assert!(matches!(selected, FixtureOr::Fixture(_)));
        assert!(!production_connect_called.get());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn activation_rejects_a_symlink_control_root() -> Result<()> {
        use std::os::unix::fs::symlink;

        let holder = canonical_empty_directory()?;
        let target = holder.path().join("target");
        let link = holder.path().join("link");
        fs::create_dir(&target)?;
        symlink(&target, &link)?;
        assert!(
            activate_from_values(
                Some(OsStr::new("1")),
                Some(OsStr::new("initial-delay")),
                Some(link.as_os_str()),
            )
            .is_err()
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn replacing_the_control_root_object_is_detected_before_an_ungated_operation() -> Result<()> {
        let holder = canonical_empty_directory()?;
        let control = holder.path().join("control");
        let displaced = holder.path().join("displaced");
        fs::create_dir(&control)?;
        let mut driver = activate("periodic-delay", &control)?;

        fs::rename(&control, &displaced)?;
        fs::create_dir(&control)?;
        let Err(error) = driver.refresh(&WorkspaceCursor::default()) else {
            bail!("replacement control root unexpectedly retained fixture authority")
        };
        assert!(error.to_string().contains("identity changed"));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn retained_control_root_handle_prevents_windows_path_replacement() -> Result<()> {
        let holder = canonical_empty_directory()?;
        let control = holder.path().join("control");
        let displaced = holder.path().join("displaced");
        fs::create_dir(&control)?;
        let driver = activate("periodic-delay", &control)?;

        if fs::rename(&control, &displaced).is_ok() {
            drop(driver);
            fs::rename(&displaced, &control)?;
            bail!("pinned Windows control root was replaceable")
        }
        assert!(control.is_dir());
        drop(driver);
        Ok(())
    }

    #[test]
    fn fixed_snapshot_is_online_valid_and_contains_exactly_two_tasks() -> Result<()> {
        let directory = canonical_empty_directory()?;
        let mut driver = activate("periodic-delay", directory.path())?;
        let snapshot = driver.refresh(&WorkspaceCursor::default())?;

        snapshot.validate()?;
        assert_eq!(
            snapshot.daemon,
            orchestrator_tui::chat::DaemonConnectivity::Online
        );
        assert_eq!(snapshot.tasks.len(), 2);
        assert_eq!(snapshot.tasks[0].task_id, "task-alpha");
        assert_eq!(snapshot.tasks[1].task_id, "task-beta");
        assert!(snapshot.read_only_reason.is_none());
        Ok(())
    }

    #[test]
    fn barrier_markers_are_create_new_and_release_content_is_exact() -> Result<()> {
        let directory = canonical_empty_directory()?;
        let mut driver = activate("initial-delay", directory.path())?;
        write_release(directory.path(), "refresh", 1, "ok")?;
        driver.refresh(&WorkspaceCursor::default())?;

        assert_eq!(
            fs::read_to_string(directory.path().join("refresh-1.entered.json"))?,
            "{\"operation_kind\":\"refresh\",\"ordinal\":1,\"phase\":\"entered\"}\n"
        );
        assert_eq!(
            fs::read_to_string(directory.path().join("refresh-1.complete.json"))?,
            "{\"operation_kind\":\"refresh\",\"ordinal\":1,\"phase\":\"complete\",\"outcome\":\"ok\"}\n"
        );
        assert!(driver.refresh(&WorkspaceCursor::default()).is_ok());

        let invalid = canonical_empty_directory()?;
        let mut invalid_driver = activate("initial-delay", invalid.path())?;
        write_release(invalid.path(), "refresh", 1, "ok\n")?;
        assert!(invalid_driver.refresh(&WorkspaceCursor::default()).is_err());

        let thirteen_bytes = canonical_empty_directory()?;
        let mut thirteen_byte_driver = activate("initial-delay", thirteen_bytes.path())?;
        write_release(thirteen_bytes.path(), "refresh", 1, "driver-errorX")?;
        assert!(
            thirteen_byte_driver
                .refresh(&WorkspaceCursor::default())
                .is_err()
        );
        assert!(
            !thirteen_bytes
                .path()
                .join("refresh-1.complete.json")
                .exists()
        );

        let collision = canonical_empty_directory()?;
        let mut collision_driver = activate("initial-delay", collision.path())?;
        fs::write(collision.path().join("refresh-1.entered.json"), b"occupied")?;
        write_release(collision.path(), "refresh", 1, "ok")?;
        assert!(
            collision_driver
                .refresh(&WorkspaceCursor::default())
                .is_err()
        );
        assert_eq!(
            fs::read_to_string(collision.path().join("refresh-1.entered.json"))?,
            "occupied"
        );
        Ok(())
    }

    #[test]
    fn barrier_watchdog_can_fail_closed_without_waiting_thirty_seconds() -> Result<()> {
        let directory = canonical_empty_directory()?;
        let mut driver = activate("initial-delay", directory.path())?;
        driver.watchdog = Duration::from_millis(1);
        let Err(error) = driver.refresh(&WorkspaceCursor::default()) else {
            bail!("missing release unexpectedly succeeded")
        };
        assert!(error.to_string().contains("watchdog expired"));
        assert!(!directory.path().join("refresh-1.complete.json").exists());
        Ok(())
    }

    #[test]
    fn periodic_scenario_gates_only_the_second_refresh() -> Result<()> {
        let directory = canonical_empty_directory()?;
        let mut driver = activate("periodic-delay", directory.path())?;
        driver.refresh(&WorkspaceCursor::default())?;
        assert!(!directory.path().join("refresh-1.entered.json").exists());

        write_release(directory.path(), "refresh", 2, "driver-error")?;
        let Err(error) = driver.refresh(&WorkspaceCursor::default()) else {
            bail!("second periodic refresh unexpectedly succeeded")
        };
        assert_eq!(
            error.to_string(),
            "fixture requested driver error for refresh operation 2"
        );
        assert_eq!(
            fs::read_to_string(directory.path().join("refresh-2.complete.json"))?,
            "{\"operation_kind\":\"refresh\",\"ordinal\":2,\"phase\":\"complete\",\"outcome\":\"driver-error\"}\n"
        );
        Ok(())
    }

    #[test]
    fn dispatch_then_immediate_refresh_uses_fixed_markers_without_action_content() -> Result<()> {
        let directory = canonical_empty_directory()?;
        let mut driver = activate("dispatch-postrefresh-delay", directory.path())?;
        write_release(directory.path(), "dispatch", 1, "ok")?;
        write_release(directory.path(), "refresh", 2, "ok")?;
        driver.refresh(&WorkspaceCursor::default())?;

        let outcome = driver.dispatch(WorkspaceAction::SubmitMessage {
            target: ComposerTarget::Task("task-alpha".to_owned()),
            content: "authorization=never-record-this".to_owned(),
        })?;
        assert!(matches!(
            outcome,
            orchestrator_tui::chat::DispatchOutcome::Accepted(_)
        ));
        let refreshed = driver.refresh(&WorkspaceCursor::default())?;
        assert_eq!(refreshed.session_state, "dispatch accepted");

        let marker_bytes = fs::read(directory.path().join("dispatch-1.entered.json"))?;
        assert!(!String::from_utf8(marker_bytes)?.contains("never-record-this"));
        assert!(directory.path().join("refresh-2.complete.json").is_file());
        Ok(())
    }

    #[test]
    fn ungated_mutation_and_selection_calls_emit_fixed_redacted_audit_evidence() -> Result<()> {
        let directory = canonical_empty_directory()?;
        let mut driver = activate("periodic-delay", directory.path())?;

        driver.dispatch(WorkspaceAction::SubmitMessage {
            target: ComposerTarget::Task("task-alpha".to_owned()),
            content: "authorization=never-record-this".to_owned(),
        })?;
        driver.dispatch(WorkspaceAction::RequestIntegration)?;
        driver.selection_changed(Some("task-beta"))?;
        driver.selection_changed(None)?;
        assert!(
            driver
                .selection_changed(Some("unknown-task-never-record-this"))
                .is_err()
        );

        let expected = [
            (
                "dispatch-1.audit-invoked.json",
                "{\"operation_kind\":\"dispatch\",\"ordinal\":1,\"phase\":\"audit-invoked\",\"outcome\":\"pending\"}\n",
            ),
            (
                "dispatch-1.audit-complete.json",
                "{\"operation_kind\":\"dispatch\",\"ordinal\":1,\"phase\":\"audit-complete\",\"outcome\":\"accepted\"}\n",
            ),
            (
                "dispatch-2.audit-invoked.json",
                "{\"operation_kind\":\"dispatch\",\"ordinal\":2,\"phase\":\"audit-invoked\",\"outcome\":\"pending\"}\n",
            ),
            (
                "dispatch-2.audit-complete.json",
                "{\"operation_kind\":\"dispatch\",\"ordinal\":2,\"phase\":\"audit-complete\",\"outcome\":\"accepted\"}\n",
            ),
            (
                "selection-1.audit-invoked.json",
                "{\"operation_kind\":\"selection\",\"ordinal\":1,\"phase\":\"audit-invoked\",\"outcome\":\"pending\"}\n",
            ),
            (
                "selection-1.audit-complete.json",
                "{\"operation_kind\":\"selection\",\"ordinal\":1,\"phase\":\"audit-complete\",\"outcome\":\"persisted\"}\n",
            ),
            (
                "selection-2.audit-invoked.json",
                "{\"operation_kind\":\"selection\",\"ordinal\":2,\"phase\":\"audit-invoked\",\"outcome\":\"pending\"}\n",
            ),
            (
                "selection-2.audit-complete.json",
                "{\"operation_kind\":\"selection\",\"ordinal\":2,\"phase\":\"audit-complete\",\"outcome\":\"persisted\"}\n",
            ),
            (
                "selection-3.audit-invoked.json",
                "{\"operation_kind\":\"selection\",\"ordinal\":3,\"phase\":\"audit-invoked\",\"outcome\":\"pending\"}\n",
            ),
            (
                "selection-3.audit-complete.json",
                "{\"operation_kind\":\"selection\",\"ordinal\":3,\"phase\":\"audit-complete\",\"outcome\":\"rejected\"}\n",
            ),
        ];
        let mut evidence = String::new();
        for (name, content) in expected {
            let observed = fs::read_to_string(directory.path().join(name))?;
            assert_eq!(observed, content);
            evidence.push_str(&observed);
        }
        for forbidden in [
            "authorization=never-record-this",
            "task-alpha",
            "task-beta",
            "unknown-task-never-record-this",
        ] {
            assert!(!evidence.contains(forbidden), "leaked {forbidden}");
        }
        assert!(!directory.path().join("dispatch-1.entered.json").exists());
        assert!(!directory.path().join("selection-1.entered.json").exists());
        Ok(())
    }

    #[test]
    fn audit_evidence_reports_gated_failure_and_never_overwrites_a_collision() -> Result<()> {
        let driver_error_directory = canonical_empty_directory()?;
        let mut driver_error_driver =
            activate("mutation-disconnect", driver_error_directory.path())?;
        write_release(driver_error_directory.path(), "dispatch", 1, "driver-error")?;
        assert!(
            driver_error_driver
                .dispatch(WorkspaceAction::RequestIntegration)
                .is_err()
        );
        assert_eq!(
            fs::read_to_string(
                driver_error_directory
                    .path()
                    .join("dispatch-1.audit-complete.json")
            )?,
            "{\"operation_kind\":\"dispatch\",\"ordinal\":1,\"phase\":\"audit-complete\",\"outcome\":\"driver-error\"}\n"
        );

        let collision = canonical_empty_directory()?;
        let mut collision_driver = activate("periodic-delay", collision.path())?;
        fs::write(
            collision.path().join("dispatch-1.audit-invoked.json"),
            "occupied",
        )?;
        assert!(
            collision_driver
                .dispatch(WorkspaceAction::RequestIntegration)
                .is_err()
        );
        assert_eq!(
            fs::read_to_string(collision.path().join("dispatch-1.audit-invoked.json"))?,
            "occupied"
        );
        Ok(())
    }

    #[test]
    fn successful_selection_is_reflected_by_the_next_snapshot_inspector() -> Result<()> {
        let directory = canonical_empty_directory()?;
        let mut driver = activate("selection-delay", directory.path())?;
        write_release(directory.path(), "selection", 1, "ok")?;
        driver.refresh(&WorkspaceCursor::default())?;
        driver.selection_changed(Some("task-beta"))?;

        let snapshot = driver.refresh(&WorkspaceCursor::default())?;
        assert_eq!(
            snapshot
                .inspector
                .as_ref()
                .map(|value| value.task_id.as_str()),
            Some("task-beta")
        );
        assert!(driver.selection_changed(Some("unknown-task")).is_err());
        Ok(())
    }

    #[test]
    fn read_disconnect_gates_the_periodic_refresh_and_disconnects_the_actor() -> Result<()> {
        install_workspace_worker_panic_hook();
        let directory = canonical_empty_directory()?;
        let mut driver = activate("read-disconnect", directory.path())?;
        driver.watchdog = Duration::ZERO;
        let initial = driver.refresh(&WorkspaceCursor::default())?;
        assert_eq!(initial.repository, "fixture-workspace");

        write_release(directory.path(), "refresh", 2, "panic")?;
        let mut actor = WorkspaceTransportActor::spawn(driver)?;
        actor.submit(WorkspaceRequest::Refresh(WorkspaceCursor::default()))?;

        assert_eq!(
            wait_for_actor_error(&mut actor)?,
            "workspace transport worker disconnected"
        );
        assert!(directory.path().join("refresh-2.complete.json").is_file());
        Ok(())
    }

    #[test]
    fn mutation_fixture_panic_is_observed_as_a_real_actor_disconnect() -> Result<()> {
        install_workspace_worker_panic_hook();
        let directory = canonical_empty_directory()?;
        let mut driver = activate("mutation-disconnect", directory.path())?;
        driver.refresh(&WorkspaceCursor::default())?;
        write_release(directory.path(), "dispatch", 1, "panic")?;
        let mut actor = WorkspaceTransportActor::spawn(driver)?;
        actor.submit(WorkspaceRequest::Dispatch(
            WorkspaceAction::RequestIntegration,
        ))?;

        assert_eq!(
            wait_for_actor_error(&mut actor)?,
            "workspace transport worker disconnected"
        );
        assert!(directory.path().join("dispatch-1.complete.json").is_file());
        assert_eq!(
            fs::read_to_string(directory.path().join("dispatch-1.audit-complete.json"))?,
            "{\"operation_kind\":\"dispatch\",\"ordinal\":1,\"phase\":\"audit-complete\",\"outcome\":\"panic\"}\n"
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn unix_child_open_refuses_to_follow_a_final_symlink() -> Result<()> {
        use std::os::unix::fs::symlink;

        let directory = canonical_empty_directory()?;
        let target = directory.path().join("target");
        let link = directory.path().join("link");
        fs::write(&target, "ok")?;
        symlink(&target, &link)?;

        assert!(open_existing_child(&link).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn marker_and_release_symlinks_are_never_followed() -> Result<()> {
        use std::os::unix::fs::symlink;

        let marker_directory = canonical_empty_directory()?;
        let marker_target = marker_directory.path().join("marker-target");
        fs::write(&marker_target, "outside-marker")?;
        let marker_control = marker_directory.path().join("marker-control");
        fs::create_dir(&marker_control)?;
        let mut marker_driver = activate("initial-delay", &marker_control)?;
        symlink(
            &marker_target,
            marker_control.join("refresh-1.entered.json"),
        )?;
        write_release(&marker_control, "refresh", 1, "ok")?;
        assert!(marker_driver.refresh(&WorkspaceCursor::default()).is_err());
        assert_eq!(fs::read_to_string(&marker_target)?, "outside-marker");

        let release_directory = canonical_empty_directory()?;
        let release_target = release_directory.path().join("release-target");
        fs::write(&release_target, "ok")?;
        let release_control = release_directory.path().join("release-control");
        fs::create_dir(&release_control)?;
        let mut release_driver = activate("initial-delay", &release_control)?;
        symlink(&release_target, release_control.join("refresh-1.release"))?;
        assert!(release_driver.refresh(&WorkspaceCursor::default()).is_err());
        assert_eq!(fs::read_to_string(&release_target)?, "ok");
        assert!(!release_control.join("refresh-1.complete.json").exists());
        Ok(())
    }
}
