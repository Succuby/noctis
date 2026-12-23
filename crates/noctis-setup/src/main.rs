//! Noctis Setup: installs, upgrades and removes Noctis for this Windows account.
#![windows_subsystem = "windows"]

mod setup;
mod ui;
mod win;

use setup::{Choices, Env, Report, Stopped};
use std::process::ExitCode;

/// The built `noctis.exe`; empty when setup was built without one.
static PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.bin"));

const USAGE: &str = "noctis-setup [--quiet] [--default] [--win-e] [--desktop]
noctis-setup --uninstall [--quiet] [--remove-settings]
Exit codes: 0 done, 1 failed or partly failed, 2 wrong arguments, 3 Noctis is running";

#[derive(Clone, Default, Debug, PartialEq)]
struct Args {
    uninstall: bool,
    quiet: bool,
    default: bool,
    win_e: bool,
    desktop: bool,
    remove_settings: bool,
}

fn parse(args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut a = Args::default();
    for s in args {
        *match s.as_str() {
            "--uninstall" => &mut a.uninstall,
            "--quiet" => &mut a.quiet,
            "--default" => &mut a.default,
            "--win-e" => &mut a.win_e,
            "--desktop" => &mut a.desktop,
            "--remove-settings" => &mut a.remove_settings,
            _ => return Err(format!("Unknown argument {s}")),
        } = true;
    }
    if a.uninstall && (a.default || a.win_e || a.desktop) {
        return Err("--uninstall only goes with --quiet and --remove-settings".into());
    }
    if a.remove_settings && !a.uninstall {
        return Err("--remove-settings only goes with --uninstall".into());
    }
    Ok(a)
}

/// `println!` panics when the reader has gone away; that must not stop an install halfway.
fn print(text: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stdout(), "{text}");
}

fn main() -> ExitCode {
    let mut args = match parse(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            win::use_parent_console();
            print(&format!("{e}\n{USAGE}"));
            return ExitCode::from(2);
        }
    };
    // Double-clicking the installed copy.
    if let Ok(me) = std::env::current_exe()
        && me.file_name().is_some_and(|n| n.eq_ignore_ascii_case(setup::UNINSTALL_EXE))
    {
        args.uninstall = true;
    }
    // Staying in the install folder would keep it from being removed.
    let _ = std::env::set_current_dir(std::env::temp_dir());
    if args.quiet {
        win::use_parent_console();
        return quiet(&args);
    }
    match ui::run(args.uninstall, args.remove_settings, |env| choices(&args, env)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            win::use_parent_console();
            print(&format!("The setup window could not open: {e}"));
            ExitCode::FAILURE
        }
    }
}

/// What is on now, plus what the command line asks for.
fn choices(args: &Args, env: &Env) -> Choices {
    let now = Choices::current(env);
    Choices {
        default: now.default || args.default,
        win_e: now.win_e || args.win_e,
        desktop: now.desktop || args.desktop,
        ..now
    }
}

fn quiet(args: &Args) -> ExitCode {
    let run = || -> Result<Report, Stopped> {
        let env = Env::real().map_err(|e| Stopped::Failed(e.to_string()))?;
        let mut say = |_: f32, step: &str| print(step);
        if args.uninstall {
            setup::uninstall(&env, args.remove_settings, &mut say)
        } else {
            setup::install(&env, PAYLOAD, choices(args, &env), &mut say).map_err(Stopped::Failed)
        }
    };
    match run() {
        Ok(r) => {
            r.notes.iter().chain(&r.problems).for_each(|t| print(t));
            if r.problems.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
        }
        Err(Stopped::Running { helper_only }) => {
            print(&format!("{} Nothing was changed.", ui::running_text(helper_only)));
            ExitCode::from(3)
        }
        Err(Stopped::Failed(e)) => {
            print(&e);
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn p(s: &str) -> Result<Args, String> {
        parse(s.split_whitespace().map(str::to_owned))
    }
    #[test]
    fn arguments() {
        assert_eq!(p(""), Ok(Args::default()));
        let a = p("--quiet --default --win-e --desktop").unwrap();
        assert!(a.quiet && a.default && a.win_e && a.desktop && !a.uninstall);
        assert!(p("--uninstall --quiet").unwrap().uninstall);
        assert!(p("--unistall").is_err());
        assert!(p("--uninstall --default").is_err());
        assert!(p("--uninstall --remove-settings").unwrap().remove_settings);
        assert!(p("--remove-settings").is_err());
    }
}
