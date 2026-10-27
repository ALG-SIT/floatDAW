use super::*;
use std::os::unix::fs::PermissionsExt;
const PROXY: &str = r###"#!/usr/bin/python3
# NEGATIVE FIXTURE ONLY: real audio helper; deliberate control ACK faults.
import subprocess,sys,threading,json,pathlib,select,os
host=@HOST@
root=pathlib.Path(@ROOT@)
mode=@MODE@
child=subprocess.Popen([host]+sys.argv[1:],stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True,bufsize=1)
(root/'child-pid').write_text(str(child.pid))
first=None
count=0
def emit(event):
    with (root/'wire.jsonl').open('a') as f:f.write(json.dumps(event)+chr(10))
def pump():
    global first,count
    for line in child.stdout:
        try: obj=json.loads(line)
        except ValueError: obj=None
        if isinstance(obj,dict) and obj.get('status')=='armed':
            count+=1
            emit({'kind':'real-ack','ordinal':count,'ack':obj})
            if first is None:first=line
            if mode=='wrong':obj['plan']+=11;line=json.dumps(obj)+chr(10)
            elif mode=='stale':obj['generation']=0;line=json.dumps(obj)+chr(10)
            elif mode=='replay' and count>1:line=first
            elif mode=='timeout':continue
            emit({'kind':'delivered-ack','ordinal':count,'line':line})
        sys.stdout.write(line);sys.stdout.flush()
reader=threading.Thread(target=pump,daemon=True);reader.start()
try:
    while child.poll() is None and not (root/'stop').exists():
        ready,_,_=select.select([sys.stdin],[],[],0.02)
        if not ready:continue
        line=sys.stdin.readline()
        if not line:break
        if 'continuity_rebase' in line:emit({'kind':'real-request','line':line})
        child.stdin.write(line);child.stdin.flush()
        if line.strip()=='quit':break
finally:
    try:child.stdin.write('quit'+chr(10));child.stdin.flush()
    except (BrokenPipeError,ValueError):pass
    try:child.wait(timeout=2)
    except subprocess.TimeoutExpired:child.kill();child.wait()
    reader.join(timeout=1)
    emit({'kind':'child-reaped','pid':child.pid,'exit':child.returncode})
"###;
struct FaultProxy {
    chain: SandboxGainChain,
    root: PathBuf,
}
impl FaultProxy {
    fn new(mode: &str) -> Self {
        let host = discover_host_binary().expect("same-worktree helper required");
        let base = std::env::var_os("FLOAT_RECOVERY_FIXTURE_EVIDENCE")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let root = base.join(format!("broker-{mode}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let quoted = |s: &str| serde_json::to_string(s).unwrap();
        let script = PROXY
            .replace("@HOST@", &quoted(host.to_str().unwrap()))
            .replace("@ROOT@", &quoted(root.to_str().unwrap()))
            .replace("@MODE@", &quoted(mode));
        let path = root.join("fault-proxy.py");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let chain = SandboxGainChain::spawn(&path, FIXED_DELAY as u32)
            .expect("owned negative-fixture proxy + real DSP child");
        Self { chain, root }
    }
    fn records(&self) -> Vec<serde_json::Value> {
        std::fs::read_to_string(self.root.join("wire.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
    fn stop(&self) -> bool {
        std::fs::write(self.root.join("stop"), b"stop").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut owned = self.chain.child.lock().unwrap();
        if let Some(child) = owned.as_mut() {
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    return status.success();
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        false
    }
}
impl Drop for FaultProxy {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
fn warm(chain: &SandboxGainChain) -> (SandboxBusBuffer, SandboxBusBuffer) {
    assert!(chain.push_parameter_event(SandboxParameterEvent {
        sample_offset: 0,
        parameter_id: 0,
        value: f64::from(GAIN)
    }));
    let input = SandboxBusBuffer::new(0, 2, chain.block_frames());
    let output = SandboxBusBuffer::new(0, 2, chain.block_frames());
    let mut processed = Vec::new();
    for block in 0..3 {
        let pair = distinct_input(block);
        let result = process_context(chain, &input, &output, &pair, (block * FRAMES) as u64);
        if block != 0 {
            assert!(result.ready);
            assert_eq!(
                samples(&output),
                expected_child_block(&processed, block - 1)
            );
        }
        processed.push(pair);
        wait_until("healthy real helper completion", || {
            chain.input_submission_completed_for_test()
        });
    }
    (input, output)
}
fn negative_ack(mode: &str) {
    let proxy = FaultProxy::new(mode);
    let chain = &proxy.chain;
    let (input, output) = warm(chain);
    assert!(
        !chain
            .reject_context_interval(FRAMES, std::slice::from_ref(&output))
            .ready
    );
    wait_until(
        "actual broker must fail closed on injected ACK fault",
        || chain.recovery_phase.load(Ordering::Acquire) == RECOVERY_FAILED,
    );
    assert!(!chain.recovery_ready());
    assert!(chain.recovery_pending());
    assert_ne!(
        chain.submission_gate.load(Ordering::Acquire) & RECOVERY_CLOSED,
        0
    );
    assert_eq!(chain.input_submission_sequence_for_test(), 3);
    assert!(
        !process_context(
            chain,
            &input,
            &output,
            &distinct_input(9),
            5 * FRAMES as u64
        )
        .ready
    );
    assert_eq!(
        chain.input_submission_sequence_for_test(),
        3,
        "invalid ACK must not permit new packet publication"
    );
    let audio = samples(&output);
    assert!(
        audio
            .0
            .iter()
            .chain(&audio.1)
            .all(|b| f32::from_bits(*b) == 0.0)
    );
    let rows = proxy.records();
    assert!(rows.iter().any(|v| v["kind"] == "real-request"));
    assert!(rows.iter().any(|v| v["kind"] == "real-ack"));
    if mode == "timeout" {
        assert!(!rows.iter().any(|v| v["kind"] == "delivered-ack"));
    }
    assert!(proxy.stop(), "proxy reaps real child and exits normally");
    assert!(proxy.records().iter().any(|v| v["kind"] == "child-reaped"));
    eprintln!(
        "actual broker fault={mode} negative-fixture control only; real audio; evidence={}",
        proxy.root.display()
    );
}
#[test]
fn running_broker_wrong_ack_stays_closed() {
    negative_ack("wrong");
}
#[test]
fn running_broker_stale_ack_stays_closed() {
    negative_ack("stale");
}
#[test]
fn running_broker_ack_timeout_stays_closed() {
    negative_ack("timeout");
}
#[test]
fn running_broker_rejects_replayed_real_prior_generation_ack() {
    let proxy = FaultProxy::new("replay");
    let chain = &proxy.chain;
    let (input, output) = warm(chain);
    assert!(
        !chain
            .reject_context_interval(FRAMES, std::slice::from_ref(&output))
            .ready
    );
    wait_until("first real ACK", || chain.recovery_ready());
    assert!(
        !process_context(
            chain,
            &input,
            &output,
            &distinct_input(9),
            4 * FRAMES as u64
        )
        .ready
    );
    wait_until("first resumed input completed", || {
        chain.input_submission_completed_for_test()
    });
    assert_eq!(
        chain.recovery_phase.load(Ordering::Acquire),
        RECOVERY_AWAITING_RECEIPT
    );
    assert!(
        process_context(
            chain,
            &input,
            &output,
            &distinct_input(10),
            5 * FRAMES as u64
        )
        .ready
    );
    assert!(!chain.recovery_pending());
    wait_until("second resumed input completed", || {
        chain.input_submission_completed_for_test()
    });
    assert!(
        !chain
            .reject_context_interval(FRAMES, std::slice::from_ref(&output))
            .ready
    );
    wait_until("second generation rejects old real ACK", || {
        chain.recovery_phase.load(Ordering::Acquire) == RECOVERY_FAILED
    });
    assert_eq!(chain.recovery_generation.load(Ordering::Acquire), 2);
    assert_eq!(chain.input_submission_sequence_for_test(), 5);
    let rows = proxy.records();
    let acks: Vec<_> = rows
        .iter()
        .filter(|v| v["kind"] == "delivered-ack")
        .collect();
    assert_eq!(acks.len(), 2);
    assert_eq!(
        acks[0]["line"], acks[1]["line"],
        "exact old ACK replay, not synthesized healthy response"
    );
    assert!(proxy.stop());
}
#[test]
fn real_broker_retains_owned_old_slot_until_job_finishes_then_waits_for_first_strict_receipt() {
    let gate = SandboxQuiescenceTestGate::new().unwrap();
    let host = discover_host_binary().unwrap();
    let chain = SandboxGainChain::spawn_quiescence_test_tenant_with_gate(host, &gate).unwrap();
    let input = SandboxBusBuffer::new(0, 2, chain.block_frames());
    let output = SandboxBusBuffer::new(0, 2, chain.block_frames());
    assert!(!process_context(&chain, &input, &output, &distinct_input(0), 0).ready);
    wait_until("old job entered real gate", || gate.entered());
    assert!(
        !chain
            .reject_context_interval(FRAMES, std::slice::from_ref(&output))
            .ready
    );
    wait_until("broker drains real old job", || {
        chain.recovery_phase.load(Ordering::Acquire) == RECOVERY_DRAINING
    });
    assert_eq!(chain.recovery_generation.load(Ordering::Acquire), 0);
    assert_eq!(
        chain.transport.input_owner_load(1),
        protocol_v2::SlotOwner::Reading as u32
    );
    assert_eq!(
        chain.transport.output_owner_load(1),
        protocol_v2::SlotOwner::Writing as u32
    );
    assert!(!process_context(&chain, &input, &output, &distinct_input(1), 128).ready);
    assert_eq!(chain.input_submission_sequence_for_test(), 1);
    gate.release();
    wait_until("old completion", || {
        chain.input_submission_completed_for_test()
    });
    wait_until("broker ACK", || chain.recovery_ready());
    assert!(!process_context(&chain, &input, &output, &distinct_input(2), 128).ready);
    wait_until("first resumed completion", || {
        chain.input_submission_completed_for_test()
    });
    assert_eq!(
        chain.recovery_phase.load(Ordering::Acquire),
        RECOVERY_AWAITING_RECEIPT
    );
    assert!(process_context(&chain, &input, &output, &distinct_input(3), 192).ready);
    assert!(!chain.recovery_pending());
    wait_until("final completion", || {
        chain.input_submission_completed_for_test()
    });
}
#[test]
fn later_valid_receipt_cannot_certify_corrupted_first_recovery_receipt() {
    let gate = SandboxQuiescenceTestGate::new().unwrap();
    let host = discover_host_binary().unwrap();
    let chain = SandboxGainChain::spawn_quiescence_test_tenant_with_gate(host, &gate).unwrap();
    let input = SandboxBusBuffer::new(0, 2, chain.block_frames());
    let output = SandboxBusBuffer::new(0, 2, chain.block_frames());
    assert!(!process_context(&chain, &input, &output, &distinct_input(0), 0).ready);
    wait_until("held first job", || gate.entered());
    assert!(
        !chain
            .reject_context_interval(FRAMES, std::slice::from_ref(&output))
            .ready
    );
    gate.release();
    wait_until("old completion", || {
        chain.input_submission_completed_for_test()
    });
    wait_until("broker ACK", || chain.recovery_ready());
    gate.corrupt_next_output_stream_epoch_for_test();
    assert!(!process_context(&chain, &input, &output, &distinct_input(1), 128).ready);
    wait_until("corrupted first receipt", || {
        chain.input_submission_completed_for_test()
    });
    assert!(!process_context(&chain, &input, &output, &distinct_input(2), 192).ready);
    assert!(chain.recovery_pending());
    wait_until("later valid completion", || {
        chain.input_submission_completed_for_test()
    });
    assert!(process_context(&chain, &input, &output, &distinct_input(3), 256).ready);
    assert!(
        chain.recovery_pending(),
        "later receipt must not certify missed exact first receipt"
    );
    wait_until("final completion", || {
        chain.input_submission_completed_for_test()
    });
}
