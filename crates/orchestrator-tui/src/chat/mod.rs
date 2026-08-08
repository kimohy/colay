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

pub use composer::{ComposerBuffer, ComposerViewport, InsertOutcome, MAX_COMPOSER_BYTES};
pub use layout::*;
pub use model::*;
pub use overlay::*;
pub use runtime::{
    DriverError, WorkspaceDriver, WorkspaceExit, run_workspace, run_workspace_session,
};
pub use state::*;
