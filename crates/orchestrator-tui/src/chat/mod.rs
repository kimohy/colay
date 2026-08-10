//! Public workspace entry points validate and sanitize untrusted projection
//! text before rendering. The raw frame renderer is intentionally unavailable:
//!
//! ```compile_fail
//! use orchestrator_tui::chat::render_workspace;
//! ```

mod composer;
mod input;
mod layout;
mod model;
mod overlay;
mod render;
mod runtime;
mod state;
mod transport;

pub use composer::{ComposerBuffer, ComposerViewport, InsertOutcome, MAX_COMPOSER_BYTES};
pub use layout::*;
pub use model::*;
pub use overlay::*;
pub use runtime::{
    WorkspaceExit, run_workspace, run_workspace_session, run_workspace_session_with_transport,
};
pub use state::*;
pub use transport::{
    DriverError, WorkspaceCompletion, WorkspaceDriver, WorkspaceOperationId,
    WorkspaceOperationIdAllocator, WorkspaceRequest, WorkspaceTransport,
};
