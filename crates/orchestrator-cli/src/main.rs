mod app;
mod args;
mod chat_tui;
mod daemon;
mod ipc_client;
mod profile_config;
mod worker_messages;
mod workspace_transport;

use std::path::PathBuf;

use anyhow::{Context as _, Result};
use clap::Parser as _;

fn main() {
    let result = bootstrap_with_runtime(
        workspace_transport::install_workspace_worker_panic_hook,
        || {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .context("cannot start Tokio runtime")
        },
        |runtime| {
            let arguments = args::Cli::parse();
            runtime.block_on(Box::pin(run(arguments)))
        },
    );

    if let Err(error) = result {
        eprintln!("error: {error:#}");
        std::process::exit(1);
    }
}

fn bootstrap_with_runtime<R>(
    install_panic_hook: impl FnOnce(),
    build_runtime: impl FnOnce() -> Result<R>,
    execute: impl FnOnce(&R) -> Result<()>,
) -> Result<()> {
    install_panic_hook();
    let runtime = build_runtime()?;
    execute(&runtime)
}

async fn run(arguments: args::Cli) -> Result<()> {
    let repository = current_repository()?;
    if matches!(
        &arguments.command,
        args::Command::Daemon(args::DaemonArgs {
            action: args::DaemonAction::Serve,
        })
    ) {
        return daemon::serve_global(&repository, arguments.config.as_deref()).await;
    }
    app::run(arguments).await
}

fn current_repository() -> Result<PathBuf> {
    let current = std::env::current_dir().context("cannot determine current directory")?;
    std::fs::canonicalize(&current).with_context(|| {
        format!(
            "cannot canonicalize current directory: {}",
            current.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use anyhow::anyhow;

    struct RuntimeProbe {
        events: Rc<RefCell<Vec<&'static str>>>,
    }

    impl Drop for RuntimeProbe {
        fn drop(&mut self) {
            self.events.borrow_mut().push("drop");
        }
    }

    #[test]
    fn bootstrap_installs_hook_before_runtime_and_drops_runtime_before_return() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let install_events = Rc::clone(&events);
        let build_events = Rc::clone(&events);
        let runtime_events = Rc::clone(&events);
        let execute_events = Rc::clone(&events);

        let result = super::bootstrap_with_runtime(
            || install_events.borrow_mut().push("install"),
            || {
                build_events.borrow_mut().push("build");
                Ok(RuntimeProbe {
                    events: runtime_events,
                })
            },
            |_| {
                execute_events.borrow_mut().push("execute");
                Err(anyhow!("fixture execution failure"))
            },
        );

        assert_eq!(
            format!("{:#}", result.unwrap_err()),
            "fixture execution failure"
        );
        assert_eq!(
            events.borrow().as_slice(),
            ["install", "build", "execute", "drop"]
        );
    }
}
