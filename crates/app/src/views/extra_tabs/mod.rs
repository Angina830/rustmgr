//! Additional Task Manager sidebar workspaces:
//! - **App history** (`Журнал приложений`) — session-cumulative CPU time, disk I/O, and peak RAM
//! - **Startup apps** (`Автозагрузка`) — Registry & Startup folder entries with real Enable/Disable
//! - **Users** (`Пользователи`) — active Windows user sessions with expandable per-user processes
//! - **Details** (`Подробности`) — complete flat process list including System/Idle, handles, priority
//! - **Services** (`Службы`) — Win32 Service Control Manager listing with Start / Stop / Restart

mod app_history;
mod common;
mod details;
mod services;
mod startup;
mod users;

pub use app_history::render_app_history_view;
pub use details::render_details_view;
pub(crate) use details::sorted_filtered_details_indices;
pub use services::render_services_view;
pub(crate) use services::sorted_filtered_services;
pub(crate) use startup::filtered_startup_entries;
pub use startup::render_startup_view;
pub use users::render_users_view;
pub(crate) use users::{UserDisplayRow, visible_user_rows};

pub(super) const ROW_HEIGHT: f32 = 34.0;
pub(super) const SCROLLBAR_GUTTER: f32 = 16.0;

// ============================================================================
// 1. App History
// ============================================================================
