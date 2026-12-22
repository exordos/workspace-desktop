//! Управляет встречами Workspace в доступных темах.
//! Создание, поиск и вход используют общий контракт Calls API.

mod workspace;

pub(super) use workspace::EndedCalls;
#[cfg(test)]
pub(super) use workspace::start_workspace_join;
pub use workspace::{WorkspaceCallError, WorkspaceCallGrant, WorkspaceMeet};
