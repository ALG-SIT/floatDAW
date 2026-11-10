//! Synthetic, single-host-thread sandbox IPC timing; no vendor SDK or plug-in required.
use float_plugin_sandbox::{
    SandboxBusBuffer, SandboxGainChain, SandboxPrepareOptions, SandboxTransportInfo,
};
use serde_json::json;
use std::{
    error::Error,
    io::{self, Write},
    path::PathBuf,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

fn percentile(sorted: &[u64], p: f64) -> u64 {
    sorted[((sorted.len() as f64 * p).ceil() as usize)
        .saturating_sub(1)
        .min(sorted.len() - 1)]
}

fn wait_until(at: Instant) {
    if let Some(remaining) = at.checked_duration_since(Instant::now()) {
        std::thread::sleep(remaining);
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help") {
        println!(
            "sandbox_ipc_bench --host PATH --children 32 --buffer 256 --sample-rate 48000 --seconds 20 --warmup 3 --json OUT [--mode paced|throughput] [--controlled]"
        );
        return Ok(());
    }
    let value = |name: &str, default: &str| -> Result<String, Box<dyn Error>> {
        Ok(match args.iter().position(|a| a == name) {
            Some(i) => args.get(i + 1).ok_or("missing option value")?.clone(),
            None => default.to_owned(),
        })
    };
    let children: usize = value("--children", "32")?.parse()?;
    let buffer: usize = value("--buffer", "256")?.parse()?;
    let sample_rate: f64 = value("--sample-rate", "48000")?.parse()?;
    let seconds: f64 = value("--seconds", "20")?.parse()?;
    let warmup: f64 = value("--warmup", "3")?.parse()?;
    let mode = value("--mode", "paced")?;
    if children == 0
        || ![128, 256, 512, 1024].contains(&buffer)
        || !sample_rate.is_finite()
        || sample_rate <= 0.0
        || !seconds.is_finite()
        || seconds <= 0.0
        || !warmup.is_finite()
        || warmup < 0.0
        || !["paced", "throughput"].contains(&mode.as_str())
    {
        return Err("invalid benchmark parameters".into());
    }
    let host = value("--host", "")?;
    let host = if host.is_empty() {
        std::env::var_os("FLOAT_PLUGIN_HOST")
            .map(PathBuf::from)
            .unwrap_or(
                std::env::current_exe()?
                    .parent()
                    .ok_or("no executable directory")?
                    .join("..")
                    .join(if cfg!(windows) {
                        "float-plugin-host.exe"
                    } else {
                        "float-plugin-host"
                    }),
            )
    } else {
        PathBuf::from(host)
    };
    let chains = (0..children)
        .map(|_| {
            SandboxGainChain::spawn_with_options(
                &host,
                0,
                SandboxPrepareOptions {
                    sample_rate,
                    max_block_frames: buffer,
                    ..Default::default()
                },
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let inputs = [SandboxBusBuffer::new(0, 2, buffer)];
    let outputs = [SandboxBusBuffer::new(0, 2, buffer)];
    for s in inputs[0].left().iter().chain(inputs[0].right()) {
        s.store(0.25_f32.to_bits(), Ordering::Relaxed);
    }
    for chain in &chains {
        for _ in 0..3 {
            chain.process_bus_buffers_offline_block(buffer, &inputs, &outputs);
        }
        chain.rebase_offline_render_after_warmup()?;
    }
    let period = buffer as f64 / sample_rate;
    #[cfg(target_os = "macos")]
    let host_scheduling =
        (mode == "paced" && !args.iter().any(|a| a == "--standard-host")).then(|| {
            float_plugin_sandbox::request_macos_worker_time_constraint(
                float_plugin_sandbox::MacTimeConstraint::for_callback_period((period * 1e9) as u64),
            )
        });
    #[cfg(target_os = "macos")]
    let scheduling_status = host_scheduling.as_ref().map_or_else(
        || "standard".to_owned(),
        |application| format!("{:?}", application.status),
    );
    #[cfg(not(target_os = "macos"))]
    let scheduling_status = "standard";
    let callback = |ready_by_child: &mut [u64]| {
        let transport = SandboxTransportInfo {
            sample_rate,
            ..Default::default()
        };
        let mut ready = 0_u64;
        for (index, chain) in chains.iter().enumerate() {
            let receipt = chain.process_bus_buffers_rt_block_with_transport(
                buffer,
                &inputs,
                &outputs,
                Some(&transport),
            );
            ready += u64::from(receipt.ready);
            ready_by_child[index] += u64::from(receipt.ready);
            std::hint::black_box(receipt);
        }
        float_plugin_sandbox::flush_audio_wakes();
        ready
    };
    let mut ready_by_child = vec![0_u64; children];
    let warm_start = Instant::now();
    let mut warm_blocks = 0_u64;
    let mut warm_ready = 0_u64;
    while warm_start.elapsed().as_secs_f64() < warmup {
        if mode == "paced" {
            let at = warm_start + Duration::from_secs_f64(warm_blocks as f64 * period);
            wait_until(at);
        }
        warm_ready += callback(&mut ready_by_child);
        warm_blocks += 1;
    }
    // Non-RT process discovery and control handshake are outside the timed window.
    let pids = chains
        .iter()
        .map(|chain| {
            chain
                .editor_process()
                .map(|(pid, _)| pid)
                .ok_or("missing child process")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let controlled = args.iter().any(|a| a == "--controlled");
    if controlled {
        println!(
            "{}",
            json!({"event":"ready","pid":std::process::id(),"child_pids":pids})
        );
        io::stdout().flush()?;
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        if line.trim() != "start" {
            return Err("expected start".into());
        }
    }
    let before: u64 = chains.iter().map(SandboxGainChain::underrun_count).sum();
    let submitted_before: Vec<_> = chains
        .iter()
        .map(SandboxGainChain::input_submission_sequence_for_test)
        .collect();
    ready_by_child.fill(0);
    let mut timings = Vec::with_capacity((seconds / period * 2.0) as usize + 1);
    #[cfg(all(feature = "wake-latency-probe", unix))]
    let mut wake_latencies = Vec::with_capacity((seconds / period * 2.0) as usize * children + 1);
    let mut overruns = 0_u64;
    let start = Instant::now();
    let mut blocks = 0_u64;
    let mut ready_receipts = 0_u64;
    while start.elapsed().as_secs_f64() < seconds {
        let scheduled = start + Duration::from_secs_f64((blocks + 1) as f64 * period);
        if mode == "paced" {
            wait_until(scheduled);
            if start.elapsed().as_secs_f64() >= seconds {
                break;
            }
        }
        let begin = Instant::now();
        ready_receipts += callback(&mut ready_by_child);
        let end = Instant::now();
        timings.push(end.duration_since(begin).as_nanos() as u64);
        #[cfg(all(feature = "wake-latency-probe", unix))]
        for chain in &chains {
            let latency = chain.input_start_latency_ns_for_test();
            if latency != 0 {
                wake_latencies.push(latency);
            }
        }
        if end > scheduled + Duration::from_secs_f64(period) {
            overruns += 1;
        }
        blocks += 1;
    }
    let elapsed = start.elapsed().as_secs_f64();
    let after: u64 = chains.iter().map(SandboxGainChain::underrun_count).sum();
    if timings.is_empty() {
        return Err("no callbacks: increase --seconds".into());
    }
    let published: Vec<_> = chains
        .iter()
        .zip(&submitted_before)
        .map(|(chain, before)| chain.input_submission_sequence_for_test() - before)
        .collect();
    let published_child_blocks: u64 = published.iter().sum();
    if controlled {
        println!("{}", json!({"event":"window_end"}));
        io::stdout().flush()?;
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        if line.trim() != "sampled" {
            return Err("expected sampled".into());
        }
    }
    timings.sort_unstable();
    let child_diagnostics: Vec<_> = chains
        .iter()
        .zip(&published)
        .zip(&ready_by_child)
        .map(|((chain, published), ready)| {
            json!({
                "published_blocks": published,
                "ready_receipts": ready,
                "health": format!("{:?}", chain.health()),
            })
        })
        .collect();
    let result = json!({
        "host_scheduling":scheduling_status,
        "child_diagnostics":child_diagnostics,
        "schema_version":1,
        "mode":mode,
        "children":children,
        "buffer":buffer,
        "sample_rate":sample_rate,
        "requested_seconds":seconds,
        "warmup_seconds":warmup,
        "elapsed_seconds":elapsed,
        "blocks_processed":blocks,
        "ready_receipts":ready_receipts,
        "last_output_sample":f32::from_bits(outputs[0].left()[0].load(Ordering::Relaxed)),
        "published_child_blocks":published_child_blocks,
        "submission_failures":blocks * children as u64 - published_child_blocks,
        "not_ready_receipts":blocks * children as u64 - ready_receipts,
        "warmup_underruns":before,
        "warmup_not_ready_receipts":warm_blocks * children as u64 - warm_ready,
        "valid":ready_by_child.iter().all(|n| *n > 0) && published.iter().all(|n| *n > 0),
        "child_pids":pids,
        "host_p50_ns":percentile(&timings,0.5),
        "host_p99_ns":percentile(&timings,0.99),
        "host_max_ns":timings.last(),
        "budget_ns":period*1e9,
        "host_p50_budget_ratio":percentile(&timings,0.5) as f64/(period*1e9),
        "host_p99_budget_ratio":percentile(&timings,0.99) as f64/(period*1e9),
        "host_max_budget_ratio":*timings.last().unwrap() as f64/(period*1e9),
        "deadline_overruns":if mode=="paced" {Some(overruns)} else {None},
        "sandbox_underruns":after-before
    });
    #[cfg(all(feature = "wake-latency-probe", unix))]
    let result = {
        wake_latencies.sort_unstable();
        let mut result = result;
        result["wake_latency_samples"] = json!(wake_latencies.len());
        if !wake_latencies.is_empty() {
            result["wake_latency_p50_ns"] = json!(percentile(&wake_latencies, 0.5));
            result["wake_latency_p99_ns"] = json!(percentile(&wake_latencies, 0.99));
            result["wake_latency_max_ns"] = json!(wake_latencies.last());
        }
        result
    };
    let out = value("--json", "sandbox-ipc.json")?;
    std::fs::write(out, serde_json::to_vec_pretty(&result)?)?;
    println!("{}", json!({"event":"measured","result":result}));
    io::stdout().flush()?;
    if controlled {
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::percentile;
    #[test]
    fn nearest_rank_keeps_tail() {
        assert_eq!(percentile(&[10, 20, 900], 0.5), 20);
        assert_eq!(percentile(&[10, 20, 900], 0.99), 900);
    }
}
