//! Minimal child process used by the Phase 4 sandbox supervisor tests.

use std::io::{BufRead, Write};
use std::time::Duration;

fn option_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].as_str())
}

fn preparation_options(
    args: &[String],
) -> Result<float_plugin_sandbox::SandboxPrepareOptions, String> {
    let mut options = float_plugin_sandbox::SandboxPrepareOptions::default();
    if let Some(value) = option_value(args, "--sample-rate") {
        options.sample_rate = value
            .parse()
            .map_err(|_| format!("invalid --sample-rate value: {value}"))?;
    }
    if let Some(value) = option_value(args, "--max-block") {
        options.max_block_frames = value
            .parse()
            .map_err(|_| format!("invalid --max-block value: {value}"))?;
    }
    if let Some(value) = option_value(args, "--vst3-process-mode") {
        options.vst3_process_mode = float_plugin_sandbox::Vst3ProcessMode::parse(value)
            .ok_or_else(|| format!("invalid --vst3-process-mode value: {value}"))?;
    }
    if let Some(value) = option_value(args, "--offline-rendering") {
        options.offline_rendering = value
            .parse()
            .map_err(|_| format!("invalid --offline-rendering value: {value}"))?;
    }
    options.startup_timeout = Duration::from_secs(2);
    Ok(options)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    float_plugin_sandbox::initialize_plugin_host_app();
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.len() < 2 || args[0] != "--tenant" {
        std::process::exit(2);
    }
    if args[1] == "clap"
        || args
            .get(4)
            .is_some_and(|v| v == "--clap-bundle" || v == "--clap-id")
    {
        #[cfg(not(feature = "clap-child"))]
        {
            println!("error clap-child disabled");
            return Err("clap-child disabled".into());
        }
        #[cfg(feature = "clap-child")]
        {
            if args.len() < 8
                || args[2] != "--audio-shm"
                || args[4] != "--clap-bundle"
                || args[6] != "--clap-id"
            {
                return Err("invalid CLAP arguments".into());
            }
            let options = preparation_options(&args[8..])?;
            float_plugin_sandbox::validate_ipc_v2_startup(
                option_value(&args[8..], "--ipc-v2-handshake"),
                options.max_block_frames,
            )?;
            float_plugin_sandbox::exit_plugin_child(
                float_plugin_sandbox::run_clap_audio_child_with_options(
                    &args[3], &args[5], &args[7], options,
                ),
            );
        }
    }
    #[cfg(feature = "vst3-child")]
    if args.len() >= 6 && args[2] == "--audio-shm" && args[4] == "--vst3-bundle" {
        let options = preparation_options(&args)?;
        float_plugin_sandbox::validate_ipc_v2_startup(
            option_value(&args, "--ipc-v2-handshake"),
            options.max_block_frames,
        )?;
        // `--vst3-class` selects one Audio Module Class of a multi-class bundle.
        let class_id = option_value(&args, "--vst3-class");
        float_plugin_sandbox::exit_plugin_child(
            float_plugin_sandbox::run_vst3_audio_child_with_options(
                &args[3], &args[5], class_id, options,
            ),
        );
    }
    #[cfg(feature = "au-child")]
    if args.len() >= 6 && args[2] == "--audio-shm" && args[4] == "--au-id" {
        let options = preparation_options(&args)?;
        float_plugin_sandbox::validate_ipc_v2_startup(
            option_value(&args, "--ipc-v2-handshake"),
            options.max_block_frames,
        )?;
        float_plugin_sandbox::exit_plugin_child(
            float_plugin_sandbox::run_au_audio_child_with_options(&args[3], &args[5], options),
        );
    }
    if args.len() == 4 && args[2] == "--audio-shm" {
        if args[1] == "builtin-test:dev.floatdaw.sandbox-hang" {
            return float_plugin_sandbox::run_hung_audio_child(&args[3])
                .map_err(|error| Box::new(error) as Box<dyn std::error::Error>);
        }
        if args[1] == "builtin-test:dev.floatdaw.sandbox-midi-probe" {
            return float_plugin_sandbox::run_midi_probe_child(&args[3])
                .map_err(|error| Box::new(error) as Box<dyn std::error::Error>);
        }
        if args[1] == "builtin-test:dev.floatdaw.sandbox-multibus" {
            return float_plugin_sandbox::run_multibus_audio_child(&args[3])
                .map_err(|error| Box::new(error) as Box<dyn std::error::Error>);
        }
        if args[1] == "builtin-test:dev.floatdaw.sandbox-reset" {
            return float_plugin_sandbox::run_reset_test_audio_child(&args[3])
                .map_err(|error| Box::new(error) as Box<dyn std::error::Error>);
        }
        if args[1] == "builtin-test:dev.floatdaw.sandbox-context-gain" {
            return float_plugin_sandbox::run_context_gain_audio_child(&args[3])
                .map_err(|error| Box::new(error) as Box<dyn std::error::Error>);
        }
        return float_plugin_sandbox::run_audio_child(&args[3])
            .map_err(|error| Box::new(error) as Box<dyn std::error::Error>);
    }
    if args.len() == 6
        && args[2] == "--audio-shm"
        && args[4] == "--quiescence-test-gate"
        && args[1] == "builtin-test:dev.floatdaw.sandbox-quiescence"
    {
        return float_plugin_sandbox::run_quiescence_test_audio_child(&args[3], &args[5])
            .map_err(|error| Box::new(error) as Box<dyn std::error::Error>);
    }
    println!("ready");
    std::io::stdout().flush()?;
    for line in std::io::stdin().lock().lines() {
        if line?.trim() == "quit" {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preparation_options_default_vst3_to_realtime() {
        let options = preparation_options(&[]).unwrap();
        assert_eq!(
            options.vst3_process_mode,
            float_plugin_sandbox::Vst3ProcessMode::Realtime
        );
    }

    #[test]
    fn preparation_options_accept_offline_vst3_mode() {
        let args = vec![
            "--vst3-process-mode".to_owned(),
            "offline".to_owned(),
            "--sample-rate".to_owned(),
            "48000".to_owned(),
            "--max-block".to_owned(),
            "1024".to_owned(),
        ];
        let options = preparation_options(&args).unwrap();
        assert_eq!(
            options.vst3_process_mode,
            float_plugin_sandbox::Vst3ProcessMode::Offline
        );
        assert_eq!(options.sample_rate, 48_000.0);
        assert_eq!(options.max_block_frames, 1024);
    }

    #[test]
    fn preparation_options_reject_unknown_vst3_mode() {
        let args = vec!["--vst3-process-mode".to_owned(), "prefetch".to_owned()];
        assert!(preparation_options(&args).is_err());
    }

    #[test]
    fn preparation_options_parse_au_offline_rendering_flag() {
        let args = vec!["--offline-rendering".to_owned(), "true".to_owned()];
        assert!(preparation_options(&args).unwrap().offline_rendering);
    }
}
