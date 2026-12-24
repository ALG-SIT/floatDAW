//! Windowless Float DAW automation server.
use float_runtime::{
    headless::run_headless, instances, launch::LaunchArgs, session::use_persistent_vst3_scan_cache,
};
use std::{ffi::OsString, process::ExitCode};

fn main() -> ExitCode {
    use_persistent_vst3_scan_cache();
    let argv = std::iter::once(OsString::from("--headless")).chain(std::env::args_os().skip(1));
    let args = match LaunchArgs::parse(argv, true) {
        Ok(args) if !args.mcp_stdio => args,
        Ok(_) => {
            eprintln!("Error: --mcp-stdio requires float-desktop");
            return ExitCode::from(2);
        }
        Err(error) => {
            eprintln!("Error: {error}");
            return ExitCode::from(2);
        }
    };
    instances::register();
    match run_headless(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Float DAW headless startup aborted: {error}");
            ExitCode::FAILURE
        }
    }
}
