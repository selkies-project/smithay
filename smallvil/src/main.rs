#![allow(irrefutable_let_patterns)]

mod handlers;

mod grabs;
mod input;
mod state;
mod winit;

use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use smithay::reexports::{calloop::EventLoop, wayland_server::Display};
pub use state::Smallvil;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    init_logging();

    let mut event_loop: EventLoop<Smallvil> = EventLoop::try_new()?;

    let display: Display<Smallvil> = Display::new()?;

    let mut state = Smallvil::new(&mut event_loop, display);

    // Open a Wayland/X11 window for our nested compositor
    crate::winit::init_winit(&mut event_loop, &mut state)?;

    // Set WAYLAND_DISPLAY to our socket name, so child processes connect to Smallvil rather
    // than the host compositor
    unsafe { std::env::set_var("WAYLAND_DISPLAY", &state.socket_name) };

    // Spawn a test client, that will run under Smallvil
    spawn_client();

    event_loop.run(None, &mut state, move |_| {
        // Smallvil is running
    })?;

    Ok(())
}

fn init_logging() {
    if let Ok(env_filter) = tracing_subscriber::EnvFilter::try_from_default_env() {
        tracing_subscriber::fmt().with_env_filter(env_filter).init();
    } else {
        tracing_subscriber::fmt().init();
    }
}

/// Runs the client `-c`/`--command` names, `weston-terminal` by default. A path runs as given, from the
/// current directory when relative; a bare name runs the first executable of that name in an absolute
/// `PATH` directory.
fn spawn_client() {
    let mut args = std::env::args_os().skip(1);
    let flag = args.next();
    let program = match (flag.as_ref().and_then(|flag| flag.to_str()), args.next()) {
        (Some("-c" | "--command"), Some(command)) => PathBuf::from(command),
        _ => PathBuf::from("weston-terminal"),
    };

    let path = if program.is_absolute() {
        Some(program)
    } else if program.components().count() > 1 {
        std::path::absolute(&program).ok()
    } else {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(&program))
            .find(|path| is_executable(path))
    };
    if let Some(path) = path {
        std::process::Command::new(path).spawn().ok();
    }
}

fn is_executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}
