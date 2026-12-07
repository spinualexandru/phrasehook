//! Commands that talk to the running daemon over its control socket.

use std::time::Duration;

use anyhow::Result;
use comfy_table::{Attribute, Cell, Color};
use console::style;

use super::ui::{exit, fail, new_table, status_cell};
use phrasehook_core::control::{self, Command, Response};

fn control_cmd(command: Command) -> Result<Response> {
    control::send(command, None, Duration::from_secs(3))
        .map_err(|err| fail("Error:", format!("{err:#}")))
}

pub(super) fn status() -> Result<()> {
    let resp = control_cmd(Command::Status)?;
    let paused = resp.paused.unwrap_or(false);
    let st = resp.status.ok_or_else(|| {
        let error = resp
            .error
            .unwrap_or_else(|| "no status in the answer".into());
        fail(
            "Error:",
            format!("The daemon didn't report its status: {error}"),
        )
    })?;

    let mut table = new_table("phrasehook daemon status", &[]);
    let mut row = |field: &str, value: Cell| {
        table.add_row(vec![
            Cell::new(field)
                .fg(Color::Cyan)
                .add_attribute(Attribute::Bold),
            value,
        ]);
    };

    row(
        "State",
        if paused {
            status_cell("PAUSED", Color::Yellow)
        } else {
            status_cell("LISTENING", Color::Green)
        },
    );
    row("PID", Cell::new(st.pid));
    row("Uptime", Cell::new(format!("{}s", st.uptime_seconds)));
    row("Config", Cell::new(&st.config_path));
    row("Model", Cell::new(&st.model));
    row(
        "Silero VAD",
        Cell::new(if st.vad_enabled {
            "enabled"
        } else {
            "disabled"
        }),
    );
    row(
        "Audio",
        Cell::new(format!("{} ({})", st.audio_backend, st.audio_device)),
    );
    row(
        "Phrases",
        Cell::new(format!(
            "{} triggers ({} variants)",
            st.triggers, st.variants
        )),
    );
    row("Detections", Cell::new(st.detections_total));
    if let Some(last) = &st.last_detection {
        row(
            "Last Match",
            Cell::new(format!("{:?} (matched {:?})", last.phrase, last.matched)),
        );
    }
    println!("{table}");
    Ok(())
}

fn print_paused(paused: bool) {
    if paused {
        println!("{}", style("Paused wake word listening.").yellow());
    } else {
        println!("{}", style("Resumed wake word listening.").green());
    }
}

pub(super) fn reload() -> Result<()> {
    let resp = control_cmd(Command::Reload)?;
    if resp.ok {
        let message = resp.message.as_deref().unwrap_or("Reloaded.");
        println!("{}", style(message).green());
        Ok(())
    } else {
        let message = resp
            .message
            .or(resp.error)
            .unwrap_or_else(|| "Reload failed.".into());
        eprintln!("{}", style(message).red().for_stderr());
        Err(exit(1))
    }
}

pub(super) fn pause() -> Result<()> {
    control_cmd(Command::Pause)?;
    print_paused(true);
    Ok(())
}

pub(super) fn resume() -> Result<()> {
    control_cmd(Command::Resume)?;
    print_paused(false);
    Ok(())
}

pub(super) fn toggle() -> Result<()> {
    let resp = control_cmd(Command::Toggle)?;
    print_paused(resp.paused.unwrap_or(false));
    Ok(())
}

pub(super) fn stop() -> Result<()> {
    control_cmd(Command::Stop)?;
    println!("{}", style("Stop signal sent.").dim());
    Ok(())
}
