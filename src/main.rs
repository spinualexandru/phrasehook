//! `phrasehook`: the command-line interface, the daemon (`phrasehook run`) and, with the `gui`
//! feature, the settings window (`phrasehook gui`). The work lives in `phrasehook-core` and
//! `phrasehook-gui`; this crate only wires them to the command line.

mod cli;

fn main() -> std::process::ExitCode {
    let code = cli::main();
    std::process::ExitCode::from(code.clamp(0, 255) as u8)
}
