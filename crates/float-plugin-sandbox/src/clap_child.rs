//! External CLAP tenant. No vendor code is loaded by the parent.
use super::*;
#[cfg(feature = "clap-child")]
mod worker;
#[cfg(feature = "clap-child")]
pub use worker::run_clap_audio_child_with_options;

fn error(reason: &str) -> SandboxError {
    SandboxError::SharedMemory(reason.to_owned())
}

// Additional fields only for this tenant. Never admit legacy gain READY.
#[derive(serde::Serialize, serde::Deserialize)]
struct ClapReady {
    backend: String,
    clap_id: String,
    #[serde(flatten)]
    ready: ReadyMessage,
}
impl ClapReady {
    /// Child only. The child is the single writer of the shared domain table: it
    /// publishes before READY and again after each restart. The parent must not
    /// republish the startup manifest over a table the child already replaced.
    fn validate(
        &self,
        id: &str,
        frames: usize,
        transport: &SandboxTransport,
    ) -> Result<(), SandboxError> {
        let writable = self.check(id, frames)?;
        transport.publish_domains(&writable, true)
    }
    /// Checks the READY contract without touching shared memory and returns the
    /// parameters a host may write. The parent uses this alone.
    fn check(&self, id: &str, frames: usize) -> Result<Vec<SandboxParameterInfo>, SandboxError> {
        let r = &self.ready;
        validate_ready_ipc_v2(r, frames)?;
        if self.backend != "clap" || self.clap_id != id {
            return Err(error("CLAP backend or ID mismatch"));
        }
        if r.latency > MAX_SANDBOX_LATENCY_SAMPLES as u32 {
            return Err(error("CLAP latency exceeds 4096 samples"));
        }
        if !r.bus_inputs.iter().any(|b| b.role == SandboxBusRole::Main) && !r.accepts_midi {
            return Err(error(
                "CLAP without a main audio input requires a note input",
            ));
        }
        if r.bus_outputs.is_empty()
            || r.is_instrument != !r.bus_inputs.iter().any(|b| b.role == SandboxBusRole::Main)
        {
            return Err(error("invalid CLAP role or outputs"));
        }
        for (direction, buses, aux) in [
            (
                SandboxBusDirection::Input,
                &r.bus_inputs,
                SandboxBusRole::Sidechain,
            ),
            (
                SandboxBusDirection::Output,
                &r.bus_outputs,
                SandboxBusRole::Auxiliary,
            ),
        ] {
            if buses.len() > MAX_AUDIO_BUSES
                || buses.iter().enumerate().any(|(i, b)| {
                    !b.active
                        || b.index as usize != i
                        || b.direction != direction
                        || !(1..=2).contains(&b.channels)
                        || !(b.role == aux || (i == 0 && b.role == SandboxBusRole::Main))
                })
            {
                return Err(error("invalid CLAP audio port"));
            }
        }
        if r.parameters.iter().any(|p| {
            p.value_domain != SandboxParameterDomain::Plain
                || !(p.min_plain..=p.max_plain).contains(&p.default_plain)
                || p.default_plain != p.default_value
        }) {
            return Err(error("invalid CLAP plain parameter"));
        }
        // Check every range and ID, then return only what a host may write.
        // A read-only ID is unknown to `push_parameter_event`.
        // Never temporarily expose read-only IDs during a restart.
        let mut ids = std::collections::HashSet::new();
        if r.parameters.len() > AU_PARAMETER_DOMAIN_CAPACITY
            || r.parameters.iter().any(|p| {
                !ids.insert(p.id)
                    || !(p.min_plain as f32).is_finite()
                    || !(p.max_plain as f32).is_finite()
            })
        {
            return Err(error("invalid CLAP parameter manifest"));
        }
        Ok(r.parameters
            .iter()
            .filter(|p| !p.read_only)
            .cloned()
            .collect())
    }
}
fn parse(line: &str, id: &str, frames: usize, offline: bool) -> Result<ReadyMessage, SandboxError> {
    if let Some(reason) = line.trim().strip_prefix("error ") {
        // This is a definitive refusal sent by the child before READY, not
        // a transient timeout or spawn error. Preserve the startup classification.
        return Err(error(&format!("{STARTUP_EXIT_BEFORE_READY}: {reason}")));
    }
    let json = line
        .trim()
        .strip_prefix("ready ")
        .ok_or_else(|| error("missing CLAP READY"))?;
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|_| error("invalid CLAP READY"))?;
    for key in ["bus_inputs", "bus_outputs", "accepts_midi", "is_instrument"] {
        if value.get(key).is_none() {
            return Err(error("incomplete CLAP READY"));
        }
    }
    let msg: ClapReady = serde_json::from_value(value).map_err(|_| error("invalid CLAP READY"))?;
    if msg.ready.offline_rendering_enabled.is_some() != offline {
        return Err(error("invalid CLAP offline acknowledgement"));
    }
    msg.check(id, frames)?;
    Ok(msg.ready)
}
impl SandboxGainChain {
    /// Starts one resolved CLAP instance, with cancellation during startup and offline waits.
    pub fn new_clap_with_offline_stop(
        bundle: impl AsRef<Path>,
        id: &str,
        options: SandboxPrepareOptions,
        cancelled: Option<Arc<AtomicBool>>,
    ) -> Result<Self, SandboxError> {
        Self::spawn_clap_inner(
            discover_host_binary().ok_or(SandboxError::Unhealthy)?,
            bundle,
            id,
            options,
            cancelled,
        )
    }
    /// Starts a CLAP tenant with an explicitly selected helper executable.
    pub fn spawn_clap(
        executable: impl AsRef<Path>,
        bundle: impl AsRef<Path>,
        id: &str,
        options: SandboxPrepareOptions,
    ) -> Result<Self, SandboxError> {
        Self::spawn_clap_inner(executable, bundle, id, options, None)
    }
    fn spawn_clap_inner(
        executable: impl AsRef<Path>,
        bundle: impl AsRef<Path>,
        id: &str,
        options: SandboxPrepareOptions,
        cancelled: Option<Arc<AtomicBool>>,
    ) -> Result<Self, SandboxError> {
        if stop_requested(cancelled.as_deref()) {
            return Err(SandboxError::Unhealthy);
        }
        let options = options.validated()?;
        if id.trim().is_empty() {
            return Err(error("empty descriptor ID"));
        }

        let transport = SandboxTransport::create(0)?;
        transport.set_worker_preparation(options);
        let mut command = sandbox_command(executable.as_ref());
        #[cfg(windows)]
        command.env(
            "FLOAT_SANDBOX_WAKE_EVENT",
            audio_wait::event_name(transport.session_id),
        );
        command
            .arg("--tenant")
            .arg("clap")
            .arg("--audio-shm")
            .arg(transport.path())
            .arg("--clap-bundle")
            .arg(bundle.as_ref())
            .arg("--clap-id")
            .arg(id)
            .arg("--sample-rate")
            .arg(options.sample_rate.to_string())
            .arg("--max-block")
            .arg(options.max_block_frames.to_string())
            .arg("--offline-rendering")
            .arg(options.offline_rendering.to_string())
            .arg("--ipc-v2-handshake")
            .arg(ipc_v2_handshake_json(options.max_block_frames)?);
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        contain_child(&child);
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or(SandboxError::Unhealthy)?;
        let (child, stdin, reader, line) = read_ready_with_timeout(
            child,
            stdin,
            stdout,
            options.startup_timeout,
            cancelled.as_deref(),
        )?;
        let ready = match parse(
            &line,
            id,
            options.max_block_frames,
            options.offline_rendering,
        ) {
            Ok(r) if !stop_requested(cancelled.as_deref()) => r,
            Ok(_) => {
                terminate_child(child);
                return Err(error("invalid or cancelled CLAP offline acknowledgement"));
            }
            Err(e) => {
                terminate_child(child);
                return Err(e);
            }
        };
        // The child already published its latency and writable ranges before READY,
        // and republishes both after a restart. Writing the startup values here could
        // put stale ones back over a restart that finished first.
        let mut chain = Self::from_transport(
            transport,
            ready,
            options.max_block_frames,
            Some(child),
            stdin,
            Some(reader),
            false,
        );
        chain.clap_child = true;
        chain.clap_pending = (0..MAX_BLOCK_PARAM_EVENTS)
            .map(|_| (AtomicU64::new(u64::MAX), AtomicU64::new(0)))
            .collect();
        chain.set_offline_cancellation(cancelled);
        Ok(chain.with_host_executable(executable.as_ref()))
    }
}
