//! `rustmgr-svc` — Optional hardened Windows Helper Service for `rustmgr`.
//!
//! Runs as a `SERVICE_WIN32_OWN_PROCESS` service under the Windows Service Control Manager
//! (or interactively in the foreground via `--console` for local debugging), exposing a
//! hardened Named Pipe (`\\.\pipe\rustmgr_svc_v1`) strictly restricted to the verified
//! sibling `rustmgr.exe` binary.

mod handlers;
mod scm;
mod security;
mod server;

use std::process::ExitCode;
use std::sync::Arc;

use sys_core::service_ipc::{SERVICE_NAME, SERVICE_PIPE_NAME};
use sys_core::win32::privilege::enable_debug_privilege;
use tracing::{info, warn};

use crate::scm::{
    ScmRunOutcome, ShutdownSignal, install_console_ctrl_handler, run_as_windows_service,
};
use crate::security::ClientPolicy;
use crate::server::ServiceServer;

#[derive(Debug, Clone, PartialEq, Eq)]
enum CliMode {
    ScmService,
    Console,
    Help,
    Version,
    Invalid(String),
}

fn parse_cli_args(args: &[String]) -> CliMode {
    match args {
        [] => CliMode::ScmService,
        [arg] if arg.eq_ignore_ascii_case("--console") || arg == "-c" => CliMode::Console,
        [arg] if arg.eq_ignore_ascii_case("--help") || arg == "-h" => CliMode::Help,
        [arg] if arg.eq_ignore_ascii_case("--version") || arg == "-V" => CliMode::Version,
        other => CliMode::Invalid(other.join(" ")),
    }
}

fn print_usage() {
    eprintln!(
        "rustmgr-svc v{} — Optional Windows Helper Service for rustmgr\n\
         \n\
         Usage:\n\
           rustmgr-svc.exe              Run under Windows Service Control Manager (SCM)\n\
           rustmgr-svc.exe --console    Run interactively in console mode (Ctrl-C to stop)\n\
           rustmgr-svc.exe --version    Print version and exit\n\
           rustmgr-svc.exe --help       Show this help message",
        env!("CARGO_PKG_VERSION")
    );
}

fn enable_service_privileges_best_effort() {
    match enable_debug_privilege() {
        Ok(()) => info!("enabled SeDebugPrivilege on rustmgr-svc token"),
        Err(err) => {
            warn!(error = %err, "SeDebugPrivilege unavailable (expected in non-elevated console mode)")
        }
    }
}

fn run_console_mode() -> ExitCode {
    enable_service_privileges_best_effort();

    let shutdown = match ShutdownSignal::new() {
        Ok(sig) => sig,
        Err(err) => {
            eprintln!("rustmgr-svc: failed to initialize shutdown signal: {err}");
            return ExitCode::FAILURE;
        }
    };

    let _ctrl_guard = match install_console_ctrl_handler(Arc::clone(&shutdown)) {
        Ok(guard) => guard,
        Err(err) => {
            eprintln!("rustmgr-svc: failed to register console Ctrl-C handler: {err}");
            return ExitCode::FAILURE;
        }
    };

    let policy = match ClientPolicy::for_current_service_exe() {
        Ok(p) => p,
        Err(err) => {
            eprintln!("rustmgr-svc: failed to resolve sibling rustmgr.exe policy: {err}");
            return ExitCode::FAILURE;
        }
    };

    let expected_client = policy.expected_client_exe().display().to_string();
    let server = match ServiceServer::bind(SERVICE_PIPE_NAME.to_string(), policy) {
        Ok(srv) => srv,
        Err(err) => {
            eprintln!(
                "rustmgr-svc: failed to bind hardened Named Pipe '{SERVICE_PIPE_NAME}': {err}"
            );
            return ExitCode::FAILURE;
        }
    };

    eprintln!(
        "rustmgr-svc v{} running in console mode on {SERVICE_PIPE_NAME} (authorized client: {expected_client}). Press Ctrl-C to stop.",
        env!("CARGO_PKG_VERSION")
    );
    server.run(shutdown);
    eprintln!("rustmgr-svc stopped cleanly.");
    ExitCode::SUCCESS
}

fn run_scm_mode() -> ExitCode {
    let outcome = run_as_windows_service(
        SERVICE_NAME,
        Box::new(|shutdown, on_ready| {
            enable_service_privileges_best_effort();
            let policy = ClientPolicy::for_current_service_exe()?;
            let server = ServiceServer::bind(SERVICE_PIPE_NAME.to_string(), policy)?;
            on_ready();
            server.run(shutdown);
            Ok(())
        }),
    );

    match outcome {
        Ok(ScmRunOutcome::Completed) => ExitCode::SUCCESS,
        Ok(ScmRunOutcome::NotLaunchedByScm) => {
            eprintln!(
                "rustmgr-svc must be started by the Windows Service Control Manager.\n\
                 For manual local debugging in a terminal, pass `--console`."
            );
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("rustmgr-svc: SCM dispatcher failed: {err}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_cli_args(&args) {
        CliMode::ScmService => run_scm_mode(),
        CliMode::Console => run_console_mode(),
        CliMode::Help => {
            print_usage();
            ExitCode::SUCCESS
        }
        CliMode::Version => {
            println!("rustmgr-svc {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        CliMode::Invalid(bad) => {
            eprintln!("rustmgr-svc: unrecognized arguments '{bad}'\n");
            print_usage();
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cli_modes_cleanly() {
        assert_eq!(parse_cli_args(&[]), CliMode::ScmService);
        assert_eq!(parse_cli_args(&["--console".to_string()]), CliMode::Console);
        assert_eq!(parse_cli_args(&["--CONSOLE".to_string()]), CliMode::Console);
        assert_eq!(parse_cli_args(&["-c".to_string()]), CliMode::Console);
        assert_eq!(parse_cli_args(&["--help".to_string()]), CliMode::Help);
        assert_eq!(parse_cli_args(&["--version".to_string()]), CliMode::Version);
        assert!(matches!(
            parse_cli_args(&["--unknown".to_string()]),
            CliMode::Invalid(_)
        ));
    }
}
