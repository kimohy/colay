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

pub(crate) struct TuiTransportFixtureDriver {
    scenario: FixtureScenario,
    control_dir: PathBuf,
    watchdog: Duration,
    refresh_ordinal: u64,
    dispatch_ordinal: u64,
    selection_ordinal: u64,
    post_dispatch_refresh_pending: bool,
    dispatch_accepted: bool,
    selected_task: Option<String>,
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
    fn new(scenario: FixtureScenario, control_dir: PathBuf) -> Self {
        Self {
            scenario,
            control_dir,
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
    fn with_watchdog_for_test(
        scenario: FixtureScenario,
        control_dir: PathBuf,
        watchdog: Duration,
    ) -> Self {
        let mut driver = Self::new(scenario, control_dir);
        driver.watchdog = watchdog;
        driver
    }

    #[cfg(test)]
    const fn scenario(&self) -> FixtureScenario {
        self.scenario
    }

    #[cfg(test)]
    fn control_dir(&self) -> &Path {
        &self.control_dir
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
        orchestrator_state::reject_symlink_components(&self.control_dir)
            .map_err(fixture_driver_error)?;
        let metadata = fs::symlink_metadata(&self.control_dir).map_err(fixture_driver_error)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(DriverError::new(
                "fixture control root is no longer a non-link directory",
            ));
        }
        let canonical = fs::canonicalize(&self.control_dir).map_err(fixture_driver_error)?;
        if canonical != self.control_dir {
            return Err(DriverError::new("fixture control root identity changed"));
        }
        Ok(())
    }

    fn marker_path(&self, operation: Operation, suffix: &str) -> PathBuf {
        self.control_dir.join(format!(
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
        let mut marker = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .map_err(fixture_driver_error)?;
        marker
            .write_all(content.as_bytes())
            .and_then(|()| marker.sync_all())
            .map_err(fixture_driver_error)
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
        if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > 12 {
            return Err(DriverError::new(
                "fixture release must be a small non-link regular file",
            ));
        }
        let mut content = String::new();
        File::open(&path)
            .and_then(|mut release| release.read_to_string(&mut content))
            .map_err(fixture_driver_error)?;
        match content.as_str() {
            "ok" => Ok(Some(ReleaseOutcome::Ok)),
            "driver-error" => Ok(Some(ReleaseOutcome::DriverError)),
            "panic" => Ok(Some(ReleaseOutcome::Panic)),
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
                FixtureScenario::InitialDelay | FixtureScenario::ReadDisconnect,
                1
            ) | (FixtureScenario::PeriodicDelay, 2)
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
        let ordinal = Self::next_ordinal(&mut self.dispatch_ordinal)?;
        if matches!(
            (self.scenario, ordinal),
            (
                FixtureScenario::DispatchPostRefreshDelay | FixtureScenario::MutationDisconnect,
                1
            )
        ) {
            self.apply_barrier(Operation {
                kind: OperationKind::Dispatch,
                ordinal,
            })?;
        }
        self.dispatch_accepted = true;
        self.post_dispatch_refresh_pending =
            self.scenario == FixtureScenario::DispatchPostRefreshDelay;
        Ok(DispatchOutcome::Accepted(ActionFeedback::info(
            "fixture dispatch accepted",
        )))
    }

    fn selection_changed(&mut self, task_id: Option<&str>) -> Result<(), DriverError> {
        if task_id.is_some_and(|task_id| !matches!(task_id, "task-alpha" | "task-beta")) {
            return Err(DriverError::new(
                "fixture selection references an unknown task",
            ));
        }
        let ordinal = Self::next_ordinal(&mut self.selection_ordinal)?;
        if self.scenario == FixtureScenario::SelectionDelay && ordinal == 1 {
            self.apply_barrier(Operation {
                kind: OperationKind::Selection,
                ordinal,
            })?;
        }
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
    let control_dir = validate_control_dir(Path::new(control_dir))?;
    Ok(Some(TuiTransportFixtureDriver::new(scenario, control_dir)))
}

fn validate_control_dir(path: &Path) -> Result<PathBuf> {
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
    ensure!(
        fs::read_dir(&canonical)
            .context("cannot enumerate deterministic TUI transport fixture control directory")?
            .next()
            .transpose()?
            .is_none(),
        "deterministic TUI transport fixture control directory must be empty"
    );
    Ok(canonical)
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
        assert!(activate("initial-delay", &link).is_err());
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
        let mut driver = TuiTransportFixtureDriver::with_watchdog_for_test(
            FixtureScenario::InitialDelay,
            fs::canonicalize(directory.path())?,
            Duration::from_millis(1),
        );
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
    fn fixture_panic_is_observed_as_a_real_actor_disconnect() -> Result<()> {
        install_workspace_worker_panic_hook();
        let directory = canonical_empty_directory()?;
        let driver = activate("read-disconnect", directory.path())?;
        write_release(directory.path(), "refresh", 1, "panic")?;
        let mut actor = WorkspaceTransportActor::spawn(driver)?;
        actor.submit(WorkspaceRequest::Refresh(WorkspaceCursor::default()))?;

        assert_eq!(
            wait_for_actor_error(&mut actor)?,
            "workspace transport worker disconnected"
        );
        assert!(directory.path().join("refresh-1.complete.json").is_file());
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
        Ok(())
    }
}
