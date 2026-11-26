//! MCP stdio process-level integration test.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use tempfile::tempdir;
use uuid::Uuid;

fn send(stdin: &mut impl Write, message: Value) {
    writeln!(stdin, "{}", serde_json::to_string(&message).unwrap()).unwrap();
    stdin.flush().unwrap();
}

fn response_with_id(reader: &mut impl BufRead, expected_id: u64) -> Value {
    loop {
        let mut line = String::new();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        let value: Value = serde_json::from_str(&line).unwrap();
        if value.get("id").and_then(Value::as_u64) == Some(expected_id) {
            return value;
        }
    }
}

fn call_tool(
    stdin: &mut impl Write,
    reader: &mut impl BufRead,
    id: u64,
    name: &str,
    arguments: Value,
) -> Value {
    send(
        stdin,
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": name,
                "arguments": arguments
            }
        }),
    );
    response_with_id(reader, id)
}

#[test]
fn stdio_initialize_list_capabilities_and_authorized_adoption() {
    let temp = tempdir().unwrap();
    let project = temp.path().join("stdio.floatproj");
    let mut child = Command::new(env!("CARGO_BIN_EXE_float-daw"))
        .args([
            "--mcp-stdio",
            "--project",
            project.to_str().unwrap(),
            "--no-audio",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    send(
        &mut stdin,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {
                    "name": "float-tools-integration-test",
                    "version": "0.1.0"
                }
            }
        }),
    );
    let initialize = response_with_id(&mut stdout, 1);
    assert_eq!(initialize["result"]["protocolVersion"], json!("2025-11-25"));
    send(
        &mut stdin,
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
            "params": {}
        }),
    );

    send(
        &mut stdin,
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list",
            "params": {}
        }),
    );
    let listed = response_with_id(&mut stdout, 2);
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 28);
    assert!(tools.iter().any(|tool| tool["name"] == "agent_call"));
    assert!(tools.iter().any(|tool| tool["name"] == "get_agent_tools"));
    let names: Vec<_> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"get_partner_metrics"));
    assert!(names.contains(&"get_capabilities"));
    assert!(names.contains(&"propose_commands"));
    assert!(names.contains(&"adopt_draft"));
    assert!(names.contains(&"analyze_audio"));
    assert!(names.contains(&"compare_preview"));
    assert!(names.contains(&"explain_command_batch"));
    assert!(names.contains(&"get_fx_proposal_context"));
    assert!(names.contains(&"propose_fx_chain"));
    assert!(names.contains(&"refine_draft"));
    assert!(names.contains(&"semantic_similarity_search"));
    assert!(names.contains(&"semantic_diversify_proposals"));
    assert!(names.contains(&"estimate_intent_vector"));
    let propose_schema = &tools
        .iter()
        .find(|tool| tool["name"] == "propose_commands")
        .unwrap()["inputSchema"];
    let propose_schema_text = serde_json::to_string(propose_schema).unwrap();
    // Phase 3 effect and automation commands share the published command schema.
    assert!(propose_schema_text.contains("set_tempo"));
    assert!(propose_schema_text.contains("add_tempo_change"));
    assert!(propose_schema_text.contains("set_clip_stretch"));
    assert!(propose_schema_text.contains("set_media_storage"));
    assert!(propose_schema_text.contains("insert_effect"));
    assert!(propose_schema_text.contains("add_automation_point"));
    assert!(propose_schema_text.contains("upsert_send"));

    let shared = call_tool(&mut stdin, &mut stdout, 30, "get_agent_tools", json!({}));
    let operations = shared["result"]["structuredContent"]["result"]
        .as_array()
        .unwrap();
    for required in [
        "read_production_skill",
        "import_media_new_track",
        "get_plugin_catalog",
        "export_audio",
        "capture_start",
        "merge_work_branch",
        "start_analysis_job",
        "get_analysis_job_status",
    ] {
        assert!(
            operations
                .iter()
                .any(|operation| operation["method"] == required),
            "standalone MCP must use the full production runtime: {required}"
        );
    }

    let mut call_id = 31;
    let start = call_tool(
        &mut stdin,
        &mut stdout,
        call_id,
        "agent_call",
        json!({
            "method":"start_analysis_job",
            "params":{"range":{"start_sample":0,"end_sample":512}}
        }),
    );
    call_id += 1;
    let job_id = start["result"]["structuredContent"]["result"]["job_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let status = loop {
        let status = call_tool(
            &mut stdin,
            &mut stdout,
            call_id,
            "agent_call",
            json!({"method":"get_analysis_job_status","params":{"job_id":job_id}}),
        );
        call_id += 1;
        let value = &status["result"]["structuredContent"]["result"];
        if matches!(
            value["status"].as_str(),
            Some("completed" | "failed" | "interrupted")
        ) {
            break value.clone();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "MCP analysis job did not settle: {status}"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert_eq!(status["status"], "completed");
    assert_eq!(status["scope"], "project_mix");
    assert_eq!(status["result"]["range"]["end_sample"], 512);

    let outside_project = call_tool(
        &mut stdin,
        &mut stdout,
        call_id,
        "agent_call",
        json!({"method":"render_visual","params":{"kind":"spectrogram","range":{"start_sample":0,"end_sample":512}}}),
    );
    assert_eq!(
        outside_project["result"]["isError"], true,
        "empty project has no visual range"
    );

    let capabilities = call_tool(&mut stdin, &mut stdout, 3, "get_capabilities", json!({}));
    assert_eq!(
        capabilities["result"]["structuredContent"]["result"]["permission_level"],
        "execute_safe"
    );

    let initial = call_tool(
        &mut stdin,
        &mut stdout,
        7,
        "get_project_overview",
        json!({}),
    );
    let initial = &initial["result"]["structuredContent"]["result"];
    let initial_tracks = initial["tracks"].as_array().unwrap();
    assert_eq!(initial_tracks.len(), 1);
    assert_eq!(initial_tracks[0]["kind"], "master");
    let master_id = initial_tracks[0]["track_id"].clone();
    let initial_revision = initial["revision"].as_u64().unwrap();
    let track_id = Uuid::from_u128(100);
    assert_ne!(master_id, json!(track_id));
    let proposal = call_tool(
        &mut stdin,
        &mut stdout,
        4,
        "propose_commands",
        json!({
            "batch": {
                "label": "MCP integration track",
                "commands": [{
                    "kind": "add_track",
                    "payload": {
                        "id": track_id,
                        "kind": "audio",
                        "name": "MCP track"
                    }
                }]
            }
        }),
    );
    assert_eq!(proposal["result"]["structuredContent"]["ok"], json!(true));
    let draft_id = proposal["result"]["structuredContent"]["result"]["draft_id"]
        .as_str()
        .unwrap();

    let adopted = call_tool(
        &mut stdin,
        &mut stdout,
        5,
        "adopt_draft",
        json!({ "draft_id": draft_id }),
    );
    assert_eq!(adopted["result"]["structuredContent"]["ok"], json!(true));
    let state = call_tool(
        &mut stdin,
        &mut stdout,
        6,
        "get_project_overview",
        json!({}),
    );
    let overview = &state["result"]["structuredContent"]["result"];
    assert_eq!(overview["revision"], initial_revision + 1);
    let tracks = overview["tracks"].as_array().unwrap();
    assert_eq!(
        tracks.len(),
        initial_tracks.len() + 1,
        "Master plus adopted track"
    );
    let master = tracks
        .iter()
        .find(|track| track["track_id"] == master_id)
        .unwrap();
    assert_eq!(
        master, &initial_tracks[0],
        "adoption must leave the Master intact"
    );
    let users: Vec<_> = tracks
        .iter()
        .filter(|track| track["track_id"] != master_id)
        .collect();
    assert_eq!(users.len(), 1);
    assert_eq!(users[0]["track_id"], json!(track_id));
    assert_eq!(users[0]["kind"], "audio");
    assert_eq!(users[0]["name"], "MCP track");

    // Seed an actual in-song range for the image transport check. The preceding
    // empty-project probe intentionally exercises the rejection path.
    use float_core::{
        AddClip, AddTrack, BeatTick, ClipContent, ClipExtent, ClipId, ClipPlacement,
        MidiClipContent, TICKS_PER_QUARTER, TrackId, TrackKind,
    };
    let midi = TrackId::from_uuid(Uuid::from_u128(101));
    let quarter = BeatTick::new(TICKS_PER_QUARTER).unwrap();
    let add_track = float_core::Command::AddTrack(AddTrack {
        id: midi,
        kind: TrackKind::Midi,
        name: "Visual fixture".into(),
    });
    let add_clip = float_core::Command::AddClip(AddClip {
        track: midi,
        clip: ClipId::from_uuid(Uuid::from_u128(102)),
        placement: ClipPlacement::Musical {
            start: BeatTick::ZERO,
        },
        extent: ClipExtent::Musical { len: quarter },
        content: ClipContent::Midi(MidiClipContent {
            notes: vec![],
            events: vec![],
            local_start: BeatTick::ZERO,
            local_len: quarter,
        }),
    });
    let proposal = call_tool(
        &mut stdin,
        &mut stdout,
        call_id + 1,
        "propose_commands",
        json!({"batch":{"label":"Visual fixture","commands":[add_track,add_clip]}}),
    );
    let draft_id = proposal["result"]["structuredContent"]["result"]["draft_id"]
        .as_str()
        .unwrap_or_else(|| panic!("could not seed visual material: {proposal}"));
    let adoption = call_tool(
        &mut stdin,
        &mut stdout,
        call_id + 2,
        "adopt_draft",
        json!({"draft_id":draft_id}),
    );
    assert_eq!(adoption["result"]["structuredContent"]["ok"], true);
    let visual = call_tool(
        &mut stdin,
        &mut stdout,
        call_id + 3,
        "agent_call",
        json!({"method":"render_visual","params":{"kind":"spectrogram","range":{"start_sample":0,"end_sample":512}}}),
    );
    let visual = &visual["result"];
    assert_eq!(
        visual["structuredContent"]["summary"]["range"]["end_sample"],
        512
    );
    assert!(visual["structuredContent"].get("image").is_none());
    let image = visual["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|content| content["type"] == "image")
        .unwrap();
    assert_eq!(image["mimeType"], "image/png");
    assert!(image["data"].as_str().unwrap().starts_with("iVBORw0KGgo"));

    assert_eq!(
        visual["structuredContent"]["summary"]["revision"],
        initial_revision + 2
    );

    drop(stdin);
    assert!(child.wait().unwrap().success());
    assert!(project.join("project.json").is_file());
}

#[test]
fn stdio_rejects_permission_escalation_argument() {
    let temp = tempdir().unwrap();
    let project = temp.path().join("stdio_escalate.floatproj");
    let child = Command::new(env!("CARGO_BIN_EXE_float-daw"))
        .args([
            "--mcp-stdio",
            "--project",
            project.to_str().unwrap(),
            "--permission",
            "execute-safe",
            "--no-audio",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("rejected")
            || stderr.contains("unknown argument")
            || stderr.contains("float-daw:")
    );
}
