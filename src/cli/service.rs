//! `phrasehook service`: manage the background service (a systemd --user unit on Linux, a login
//! startup entry on Windows).

use std::path::PathBuf;

use anyhow::Result;
use console::style;

use super::args::ServiceCommand;
use super::ui::{ensure_models_downloaded, exit, fail, load_config_or_fail};
use phrasehook_core::config::find_config_path;
use phrasehook_core::service::{
    KIND, SERVICE_NAME, daemon_executable, install_service, service_action, service_active_state,
    show_service_logs, uninstall_service,
};
use phrasehook_core::util::expand_user;

fn install(config: Option<PathBuf>, enable: bool, start: bool) -> Result<()> {
    let cfg_path = find_config_path(config.as_deref());
    if !cfg_path.is_file() {
        eprintln!(
            "{} Run {} first.",
            style(format!("Config not found at {}.", cfg_path.display()))
                .red()
                .for_stderr(),
            style("phrasehook init").bold().for_stderr()
        );
        return Err(exit(1));
    }

    // Pre-download models before handing off to the service so startup is instant
    let (cfg, _) = load_config_or_fail(Some(&cfg_path))?;
    ensure_models_downloaded(&cfg, false)?;

    let exe = daemon_executable()?;
    let config = config.as_deref().map(expand_user);
    let location = install_service(&exe, config.as_deref(), enable, start)
        .map_err(|err| fail("Failed to install service:", format!("{err:#}")))?;

    println!(
        "{} {}",
        style(format!("Installed {KIND}:")).green(),
        location
    );
    println!("Service state: {}", style(service_active_state()).bold());
    Ok(())
}

pub(super) fn run(command: ServiceCommand) -> Result<()> {
    let systemctl =
        |action: &str| service_action(action).map_err(|err| fail("Error:", format!("{err:#}")));
    match command {
        ServiceCommand::Install {
            config,
            no_enable,
            no_start,
            ..
        } => install(config, !no_enable, !no_start),
        ServiceCommand::Uninstall => {
            if uninstall_service()? {
                println!("{}", style(format!("Removed {SERVICE_NAME}.")).green());
            } else {
                println!(
                    "{}",
                    style(format!("{SERVICE_NAME} was not installed.")).yellow()
                );
            }
            Ok(())
        }
        ServiceCommand::Start => {
            systemctl("start")?;
            println!(
                "{} State: {}",
                style("Started.").green(),
                service_active_state()
            );
            Ok(())
        }
        ServiceCommand::Stop => {
            systemctl("stop")?;
            println!(
                "{} State: {}",
                style("Stopped.").yellow(),
                service_active_state()
            );
            Ok(())
        }
        ServiceCommand::Restart => {
            systemctl("restart")?;
            println!(
                "{} State: {}",
                style("Restarted.").green(),
                service_active_state()
            );
            Ok(())
        }
        ServiceCommand::Status => {
            let res = systemctl("status")?;
            let text = if res.stdout.is_empty() {
                res.stderr
            } else {
                res.stdout
            };
            println!("{}", text.trim_end());
            Ok(())
        }
        ServiceCommand::Logs { lines, follow } => {
            let code = show_service_logs(lines, follow)
                .map_err(|err| fail("Error:", format!("{err:#}")))?;
            if code != 0 {
                return Err(exit(code));
            }
            Ok(())
        }
    }
}
