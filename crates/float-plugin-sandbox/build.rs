//! Build script for the optional child-owned AppKit editor bridge.

use sha2::{Digest, Sha256};
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=src/native_editor.mm");
    println!("cargo:rerun-if-changed=src/protocol_v2_codec.cpp");
    println!("cargo:rerun-if-changed=schema/audio_ipc_v2.schema.json");
    let schema_path = PathBuf::from("schema/audio_ipc_v2.schema.json");
    let schema_bytes = std::fs::read(&schema_path).expect("read Audio IPC schema");
    let schema: serde_json::Value =
        serde_json::from_slice(&schema_bytes).expect("parse Audio IPC schema");
    let digest = Sha256::digest(&schema_bytes);
    let digest_bytes = digest
        .iter()
        .map(|byte| format!("0x{byte:02x}"))
        .collect::<Vec<_>>()
        .join(", ");
    let major = schema["protocol_major"].as_u64().expect("protocol_major");
    let header_bytes = schema["header_bytes"].as_u64().expect("header_bytes");
    let bus_bytes = schema["bus_record_bytes"]
        .as_u64()
        .expect("bus_record_bytes");
    let event_bytes = schema["event_record_bytes"]
        .as_u64()
        .expect("event_record_bytes");
    let subspan_bytes = schema["subspan_record_bytes"]
        .as_u64()
        .expect("subspan_record_bytes");
    let profile = schema["profile"].as_u64().expect("profile");
    let owner = &schema["slot_owner"];
    let kinds = &schema["event_kind"];
    let owner_values = ["Empty", "Writing", "Ready", "Reading"]
        .map(|key| owner[key].as_u64().expect("slot owner"));
    let kind_values = ["ParameterPoint", "Midi1ChannelMessage", "ReleaseAll"]
        .map(|key| kinds[key].as_u64().expect("event kind"));
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    std::fs::write(out_dir.join("audio_ipc_v2_generated.rs"), format!(
        "#[doc = \"SHA-256 digest of the source schema.\"]\npub const SCHEMA_HASH: [u8; 32] = [{digest_bytes}];\n#[doc = \"Implemented data-plane profile.\"]\npub const PROFILE: u32 = {profile};\n#[doc = \"Generated wire protocol major.\"]\npub const GENERATED_PROTOCOL_MAJOR: u32 = {major};\n#[doc = \"Generated header width.\"]\npub const GENERATED_HEADER_BYTES: usize = {header_bytes};\n#[doc = \"Generated bus record width.\"]\npub const GENERATED_BUS_BYTES: usize = {bus_bytes};\n#[doc = \"Generated event record width.\"]\npub const GENERATED_EVENT_BYTES: usize = {event_bytes};\n#[doc = \"Generated subspan record width.\"]\npub const GENERATED_SUBSPAN_BYTES: usize = {subspan_bytes};\n#[doc = \"Empty slot owner registry value.\"]\npub const OWNER_EMPTY: u32 = {};\n#[doc = \"Writing slot owner registry value.\"]\npub const OWNER_WRITING: u32 = {};\n#[doc = \"Ready slot owner registry value.\"]\npub const OWNER_READY: u32 = {};\n#[doc = \"Reading slot owner registry value.\"]\npub const OWNER_READING: u32 = {};\n#[doc = \"Parameter point event registry value.\"]\npub const EVENT_PARAMETER_POINT: u32 = {};\n#[doc = \"MIDI 1 channel event registry value.\"]\npub const EVENT_MIDI1_CHANNEL_MESSAGE: u32 = {};\n#[doc = \"Release all event registry value.\"]\npub const EVENT_RELEASE_ALL: u32 = {};\n",
        owner_values[0], owner_values[1], owner_values[2], owner_values[3], kind_values[0], kind_values[1], kind_values[2]
    )).expect("write generated Rust schema constants");
    std::fs::write(out_dir.join("audio_ipc_v2_generated.h"), format!(
        "#pragma once\n#define FLOAT_AUDIO_IPC_V2_MAJOR {major}\n#define FLOAT_AUDIO_IPC_V2_HEADER_BYTES {header_bytes}\n#define FLOAT_AUDIO_IPC_V2_BUS_BYTES {bus_bytes}\n#define FLOAT_AUDIO_IPC_V2_EVENT_BYTES {event_bytes}\n#define FLOAT_AUDIO_IPC_V2_SUBSPAN_BYTES {subspan_bytes}\n#define FLOAT_AUDIO_IPC_V2_OWNER_EMPTY {}\n#define FLOAT_AUDIO_IPC_V2_OWNER_WRITING {}\n#define FLOAT_AUDIO_IPC_V2_OWNER_READY {}\n#define FLOAT_AUDIO_IPC_V2_OWNER_READING {}\n#define FLOAT_AUDIO_IPC_V2_EVENT_PARAMETER_POINT {}\n#define FLOAT_AUDIO_IPC_V2_EVENT_MIDI1_CHANNEL_MESSAGE {}\n#define FLOAT_AUDIO_IPC_V2_EVENT_RELEASE_ALL {}\n",
        owner_values[0], owner_values[1], owner_values[2], owner_values[3], kind_values[0], kind_values[1], kind_values[2]
    )).expect("write generated C++ schema constants");
    cc::Build::new()
        .cpp(true)
        .flag_if_supported("-std=c++20")
        .include(&out_dir)
        .file("src/protocol_v2_codec.cpp")
        .compile("float_audio_ipc_v2_codec");
    // Build scripts are compiled for the host, so `cfg!(target_os = ...)` reports
    // the host OS. Use the target cargo is actually building for.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .cpp(true)
            .flag_if_supported("-fobjc-arc")
            .file("src/native_editor.mm")
            .compile("float_native_editor");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=CoreGraphics");
    }
}
