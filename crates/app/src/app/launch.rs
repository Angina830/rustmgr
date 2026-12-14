use sys_core::ifeo::{
    IFEO_LAUNCHED_FLAG, NATIVE_TASKMGR_FLAG, is_ifeo_invocation, strip_ifeo_args,
};

use crate::i18n::{Language, tr};

/// CLI flag instructing the newly launched elevated process to wait for the departing
/// non-elevated instance to release the single-instance lock before claiming primary ownership.
pub const ELEVATED_HANDOFF_ARG: &str = "--elevated-handoff";
/// CLI flag disabling the Shift-held emergency bypass (used during programmatic relaunches).
pub const NO_SHIFT_BYPASS_ARG: &str = "--no-shift-bypass";
/// CLI flag allowing multiple concurrent instances.
pub const ALLOW_MULTIPLE_ARG: &str = "--allow-multiple";
/// CLI flag immediately opening native Windows Task Manager.
pub const NATIVE_TASKMGR_ARG: &str = NATIVE_TASKMGR_FLAG;
/// Headless elevated CLI trampoline flag enabling reversible IFEO replacement.
pub const ENABLE_IFEO_ARG: &str = "--enable-ifeo";
/// Headless elevated CLI trampoline flag disabling IFEO replacement.
pub const DISABLE_IFEO_ARG: &str = "--disable-ifeo";
/// Modifier flag paired with [`DISABLE_IFEO_ARG`] to clear even a third-party IFEO debugger.
pub const FORCE_ARG: &str = "--force";
/// Headless elevated CLI trampoline flag installing and starting `rustmgr-svc`.
pub const INSTALL_SERVICE_ARG: &str = "--install-service";
/// Headless elevated CLI trampoline flag starting `rustmgr-svc`.
pub const START_SERVICE_ARG: &str = "--start-service";
/// Headless elevated CLI trampoline flag stopping `rustmgr-svc`.
pub const STOP_SERVICE_ARG: &str = "--stop-service";
/// Headless elevated CLI trampoline flag uninstalling `rustmgr-svc`.
pub const UNINSTALL_SERVICE_ARG: &str = "--uninstall-service";

/// Headless elevated CLI trampoline command executed immediately before single-instance
/// mutex acquisition or GPUI startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadlessCommand {
    EnableIfeo,
    DisableIfeo { force: bool },
    InstallService,
    StartService,
    StopService,
    UninstallService,
}

/// Optional `rustmgr-svc` helper service management operation triggered from Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HelperServiceOp {
    InstallAndStart,
    Start,
    Stop,
    Uninstall,
}

/// Primary sidebar navigation section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ActiveTab {
    #[default]
    Processes,
    Performance,
    AppHistory,
    Startup,
    Users,
    Details,
    Services,
    Settings,
}

impl ActiveTab {
    /// Canonical lowercase CLI slug used with `--tab=<slug>`.
    #[must_use]
    pub const fn cli_slug(self) -> &'static str {
        match self {
            Self::Processes => "processes",
            Self::Performance => "performance",
            Self::AppHistory => "history",
            Self::Startup => "startup",
            Self::Users => "users",
            Self::Details => "details",
            Self::Services => "services",
            Self::Settings => "settings",
        }
    }

    /// Parses a tab slug (`"processes"`, `"performance"`, etc.) into [`ActiveTab`].
    #[must_use]
    pub fn from_slug(slug: &str) -> Option<Self> {
        Self::parse_slug(slug)
    }

    fn parse_slug(slug: &str) -> Option<Self> {
        match slug.to_ascii_lowercase().as_str() {
            "processes" => Some(Self::Processes),
            "performance" => Some(Self::Performance),
            "history" | "app-history" | "apphistory" => Some(Self::AppHistory),
            "startup" => Some(Self::Startup),
            "users" => Some(Self::Users),
            "details" => Some(Self::Details),
            "services" => Some(Self::Services),
            "settings" => Some(Self::Settings),
            _ => None,
        }
    }

    /// Parses an explicit `--tab=<slug>`, `--tab <slug>`, or standalone legacy tab flag
    /// (such as `--performance` or `/services`) from CLI / IPC arguments without misclassifying
    /// arbitrary file paths (for example IFEO paths containing `C:\Users\...`).
    #[must_use]
    pub fn from_cli_args(args: &[String]) -> Option<Self> {
        let cleaned = strip_ifeo_args(args);
        let mut idx = 0;
        while idx < cleaned.len() {
            let arg = &cleaned[idx];
            let lower = arg.to_ascii_lowercase();
            if let Some(slug) = lower
                .strip_prefix("--tab=")
                .or_else(|| lower.strip_prefix("/tab="))
            {
                if let Some(tab) = Self::parse_slug(slug) {
                    return Some(tab);
                }
            } else if matches!(lower.as_str(), "--tab" | "/tab")
                && let Some(next) = cleaned.get(idx + 1)
                && let Some(tab) = Self::parse_slug(next)
            {
                return Some(tab);
            }
            idx += 1;
        }

        for arg in &cleaned {
            let lower = arg.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                ELEVATED_HANDOFF_ARG
                    | NO_SHIFT_BYPASS_ARG
                    | ALLOW_MULTIPLE_ARG
                    | NATIVE_TASKMGR_ARG
                    | IFEO_LAUNCHED_FLAG
                    | ENABLE_IFEO_ARG
                    | DISABLE_IFEO_ARG
                    | FORCE_ARG
                    | INSTALL_SERVICE_ARG
                    | START_SERVICE_ARG
                    | STOP_SERVICE_ARG
                    | UNINSTALL_SERVICE_ARG
            ) {
                continue;
            }
            // Never mistake file paths (e.g. IFEO `C:\Users\alice\taskmgr.exe` or `/users/a`)
            // for standalone tab flags.
            if arg.contains('\\') || arg.contains(':') || arg.matches('/').count() > 1 {
                continue;
            }
            let token = arg.trim_start_matches(['-', '/']);
            if let Some(tab) = Self::parse_slug(token) {
                return Some(tab);
            }
        }
        None
    }
}

/// Parsed CLI launch flags controlling startup behavior, IFEO interception, headless
/// elevated trampolines, and UAC handoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchOptions {
    pub initial_tab: ActiveTab,
    pub explicit_tab: bool,
    pub native_taskmgr: bool,
    pub no_shift_bypass: bool,
    pub allow_multiple: bool,
    pub elevated_handoff: bool,
    pub ifeo_launched: bool,
    pub headless: Option<HeadlessCommand>,
    pub cleaned_args: Vec<String>,
}

impl LaunchOptions {
    /// Parses raw CLI arguments (including Windows IFEO-injected `taskmgr.exe` tokens) and
    /// environment overrides into structured [`LaunchOptions`].
    #[must_use]
    pub fn from_args(args: &[String], env_allow_multiple: bool) -> Self {
        let ifeo_launched = is_ifeo_invocation(args);
        let cleaned_args = strip_ifeo_args(args);
        let has_flag = |flag: &str| cleaned_args.iter().any(|a| a.eq_ignore_ascii_case(flag));

        let headless = if has_flag(ENABLE_IFEO_ARG) {
            Some(HeadlessCommand::EnableIfeo)
        } else if has_flag(DISABLE_IFEO_ARG) {
            Some(HeadlessCommand::DisableIfeo {
                force: has_flag(FORCE_ARG),
            })
        } else if has_flag(INSTALL_SERVICE_ARG) {
            Some(HeadlessCommand::InstallService)
        } else if has_flag(START_SERVICE_ARG) {
            Some(HeadlessCommand::StartService)
        } else if has_flag(STOP_SERVICE_ARG) {
            Some(HeadlessCommand::StopService)
        } else if has_flag(UNINSTALL_SERVICE_ARG) {
            Some(HeadlessCommand::UninstallService)
        } else {
            None
        };

        let parsed_tab = ActiveTab::from_cli_args(&cleaned_args);
        Self {
            initial_tab: parsed_tab.unwrap_or(ActiveTab::Processes),
            explicit_tab: parsed_tab.is_some(),
            native_taskmgr: has_flag(NATIVE_TASKMGR_ARG),
            no_shift_bypass: has_flag(NO_SHIFT_BYPASS_ARG),
            allow_multiple: env_allow_multiple || has_flag(ALLOW_MULTIPLE_ARG),
            elevated_handoff: has_flag(ELEVATED_HANDOFF_ARG),
            ifeo_launched,
            headless,
            cleaned_args,
        }
    }
}

/// Builds the CLI arguments passed to the elevated replacement instance during a UAC relaunch.
#[must_use]
pub fn build_elevation_relaunch_args(active_tab: ActiveTab, allow_multiple: bool) -> Vec<String> {
    let mut args = vec![
        ELEVATED_HANDOFF_ARG.to_string(),
        NO_SHIFT_BYPASS_ARG.to_string(),
        format!("--tab={}", active_tab.cli_slug()),
    ];
    if allow_multiple {
        args.push(ALLOW_MULTIPLE_ARG.to_string());
    }
    args
}

/// Builds the localized OS window title reflecting whether `rustmgr` is running elevated.
#[must_use]
pub fn window_title_for_elevation(elevated: bool, lang: Language) -> String {
    if elevated {
        format!("rustmgr ({})", tr(lang).settings_uac_elevated_badge)
    } else {
        "rustmgr".to_string()
    }
}
