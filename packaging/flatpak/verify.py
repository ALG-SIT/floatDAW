"""Verify the installed experimental app without granting extra permissions."""

import configparser
import io
import json
import math
import os
import stat
import subprocess
import sys
import tempfile
import time
import uuid
import wave
from array import array
from pathlib import Path

APP_ID = "com.floatdaw.desktop"
REF = f"{APP_ID}/x86_64/experimental"
RUNTIME = "org.gnome.Platform/x86_64/50"
CLI = "/app/bin/floatctl"
HEADLESS = Path("/app/bin/float-headless")
BINARIES = (
    "float-desktop",
    "float-headless",
    "floatctl",
    "float-plugin-host",
    "float-vst3-scanner",
    "float-mp3-encoder",
)


def check_permissions(metadata):
    config = configparser.ConfigParser(interpolation=None)
    config.read_string(metadata)
    expected = {
        "shared": {"ipc"},
        "sockets": {"wayland", "fallback-x11", "pulseaudio"},
        "devices": {"dri"},
    }
    context = dict(config["Context"]) if config.has_section("Context") else {}
    actual = {key: set(value.rstrip(";").split(";")) for key, value in context.items()}
    sockets = actual.get("sockets", set())
    if "fallback-x11" in sockets:
        # Flatpak writes the legacy x11 bit as well; fallback-x11 still wins.
        sockets.discard("x11")
    extra_sections = set(config.sections()) - {
        "Context",
        "Application",
        "Instance",
        "Environment",
    }
    if actual != expected or extra_sections:
        raise RuntimeError("Flatpak permissions differ from the experimental allowlist")


def wave_metrics(data):
    with wave.open(io.BytesIO(data), "rb") as reader:
        frames = reader.getnframes()
        if (reader.getnchannels(), reader.getsampwidth(), reader.getframerate()) != (
            2,
            2,
            48000,
        ) or frames <= 0:
            raise RuntimeError("expected a nonempty stereo 48 kHz 16-bit PCM WAV")
        pcm = reader.readframes(frames)
    if len(pcm) != frames * 4:
        raise RuntimeError("WAV is truncated")
    samples = array("h", pcm)
    if sys.byteorder != "little":
        samples.byteswap()
    peak = max(map(abs, samples)) / 32768
    if peak <= 0.0001:
        raise RuntimeError("WAV is silent")
    return {"frames": frames, "peak": peak, "sample_rate": 48000, "bits_per_sample": 16}


def command(args, *, timeout=30):
    result = subprocess.run(
        args, check=False, text=True, capture_output=True, timeout=timeout
    )
    if result.returncode:
        # Do not echo program output or subprocess arguments: launch discovery
        # contains a bearer token and application diagnostics can include paths.
        raise RuntimeError(f"{Path(args[0]).name} exited {result.returncode}")
    return result.stdout


def check_sandbox(probe, host_net):
    info = Path("/.flatpak-info").read_text()
    check_permissions(info)
    config = configparser.ConfigParser(interpolation=None)
    config.read_string(info)
    if config.get("Application", "name") != APP_ID:
        raise RuntimeError("wrong application sandbox")
    if config.get("Application", "runtime").removeprefix("runtime/") != RUNTIME:
        raise RuntimeError("wrong Flatpak runtime in sandbox")
    if Path(probe).exists() or os.readlink("/proc/self/ns/net") == host_net:
        raise RuntimeError("host file or network namespace visible inside the sandbox")
    font = command(["fc-match", "-f", "%{file}", ":lang=ja"]).strip()
    if not font or not os.access(font, os.R_OK):
        raise RuntimeError("fontconfig selected an unreadable file for :lang=ja")
    for name in BINARIES:
        if "not found" in command(["/usr/bin/ldd", f"/app/bin/{name}"]):
            raise RuntimeError(f"unresolved runtime library for {name}")


def fixture(track, instance, clip):
    return {
        "batch": {
            "label": "Flatpak acceptance",
            "commands": [
                {
                    "kind": "add_track",
                    "payload": {"id": track, "kind": "midi", "name": "Flatpak probe"},
                },
                {
                    "kind": "insert_effect",
                    "payload": {
                        "track": track,
                        "instance": instance,
                        "plugin_id": "builtin:float.synth",
                        "at": 0,
                    },
                },
                {
                    "kind": "add_clip",
                    "payload": {
                        "track": track,
                        "clip": clip,
                        "placement": {"type": "musical", "start": 0},
                        "extent": {"type": "musical", "len": 1920000},
                        "content": {
                            "type": "midi",
                            "value": {
                                "notes": [
                                    {
                                        "start": 0,
                                        "len": 720000,
                                        "key": 60,
                                        "velocity": 80,
                                    }
                                ],
                                "events": [],
                                "local_start": 0,
                                "local_len": 1920000,
                            },
                        },
                    },
                },
            ],
        },
    }


def acceptance(root):
    # Fresh config and project, and a short socket path. Do not let inherited
    # FLOAT_* overrides select helpers, settings, or caches on the host.
    for key in tuple(os.environ):
        if key.startswith("FLOAT_") or key in {"DISPLAY", "WAYLAND_DISPLAY"}:
            del os.environ[key]
    os.environ.update(
        FLOAT_CONFIG_DIR=str(root / "config"),
        FLOAT_WORK_DIR=str(root / "work"),
        FLOAT_VST3_CACHE_DIR=str(root / "vst3"),
        TMPDIR=str(root),
    )
    os.chdir(root)
    project = root / "probe.floatproj"
    wav = root / "probe.wav"

    def call(method, params=None):
        args = [CLI, "--project", str(project), method, json.dumps(params or {})]
        try:
            return json.loads(command(args, timeout=55))
        except (RuntimeError, ValueError, subprocess.TimeoutExpired) as error:
            raise RuntimeError(f"floatctl RPC failed: {method}") from error

    def launch(new=False):
        # No HTTP port flag: require the normal authenticated Unix transport.
        args = [CLI, "launch", "--project", str(project), "--no-audio"]
        if new:
            args.append("--new-project")
        discovery = json.loads(command(args))
        proc_exe = Path(f"/proc/{int(discovery['pid'])}/exe")
        if not proc_exe.samefile(HEADLESS):
            raise RuntimeError("floatctl did not launch the packaged headless runtime")
        if discovery.get("http_url") or not stat.S_ISSOCK(
            Path(discovery["socket_path"]).stat().st_mode
        ):
            raise RuntimeError("expected Unix-only automation inside the sandbox")
        return proc_exe

    def stop(proc_exe):
        call("shutdown")
        deadline = time.monotonic() + 10
        while proc_exe.exists():
            if time.monotonic() >= deadline:
                raise RuntimeError("packaged runtime did not exit after shutdown")
            time.sleep(0.05)

    def preview():
        rendered = call(
            "render_preview", {"range": {"start_sample": 0, "end_sample": 48000}}
        )
        audio = rendered["audio"]
        if (
            not audio
            or not all(map(math.isfinite, audio))
            or rendered["fidelity"]["status"] != "full"
        ):
            raise RuntimeError(
                "built-in instrument preview is empty, nonfinite or degraded"
            )
        peak = max(map(abs, audio))
        if peak <= 0.0001:
            raise RuntimeError("built-in instrument preview is silent")
        return peak

    if "get_command_schema" not in command([CLI, "guide"]):
        raise RuntimeError("packaged CLI has no guide")
    track, instance, clip = (str(uuid.uuid4()) for _ in range(3))
    first = launch(new=True)
    call("apply_batch", fixture(track, instance, clip))
    before_peak = preview()
    call("save_project")
    saved = call("state")
    if saved["has_unsaved_changes"] or saved["plugin_state_capture_incomplete"]:
        raise RuntimeError("project and instrument state were not fully saved")
    stop(first)
    snapshot = project / "project.json"
    if not snapshot.is_file() or not snapshot.stat().st_size:
        raise RuntimeError("no persisted .floatproj/project.json")

    second = launch()
    restored = call("state")
    saved_track = next(
        (item for item in restored["tracks"] if item["track_id"] == track), None
    )
    if (
        not saved_track
        or not any(effect["id"] == instance for effect in saved_track["effects"])
        or not any(item["clip_id"] == clip for item in saved_track["clips"])
        or any(item["status"] != "available" for item in saved_track["plugin_health"])
    ):
        raise RuntimeError(
            "saved MIDI track, clip or instrument did not survive reopening"
        )
    after_peak = preview()
    exported = call(
        "export_audio",
        {
            "wait": True,
            "timeout_ms": 45000,
            "config": {
                "output_path": str(wav),
                "target_hz": 48000,
                "bits_per_sample": 16,
                "range_kind": "all",
                "is_stem": False,
                "tail_seconds": 0.5,
            },
        },
    )
    if not exported.get("done") or exported.get("error") or exported.get("degraded"):
        raise RuntimeError("offline WAV export failed or degraded")
    metrics = wave_metrics(wav.read_bytes())
    stop(second)
    return {
        "passed": True,
        "project": ".floatproj/project.json",
        "instrument": "builtin:float.synth",
        # Flatpak's PulseAudio permission can also expose direct ALSA/MIDI nodes.
        "dev_snd_visible": Path("/dev/snd").exists(),
        "transport": "sandbox-local Unix socket (no HTTP)",
        "saved_revision": saved["revision"],
        "reopened_revision": restored["revision"],
        "preview_peak_before": before_peak,
        "preview_peak_after": after_peak,
        "wav": metrics,
    }


def main():
    if len(sys.argv) == 4 and sys.argv[1] == "--inside":
        check_sandbox(sys.argv[2], sys.argv[3])
        with tempfile.TemporaryDirectory(prefix="float-flatpak-", dir="/tmp") as root:
            print(json.dumps(acceptance(Path(root)), sort_keys=True))
        return
    if len(sys.argv) != 1:
        raise RuntimeError("usage: python3 packaging/flatpak/verify.py")
    if command(["flatpak", "info", "--user", "--show-runtime", REF]).strip() != RUNTIME:
        raise RuntimeError(f"expected a user installation of {REF} with {RUNTIME}")
    check_permissions(command(["flatpak", "info", "--user", "--show-permissions", REF]))
    source = Path(__file__).resolve()
    result = subprocess.run(
        [
            "flatpak",
            "run",
            "--user",
            "--die-with-parent",
            "--command=python3",
            REF,
            "-I",
            "-",
            "--inside",
            str(source),
            os.readlink("/proc/self/ns/net"),
        ],
        check=False,
        input=source.read_text(),
        text=True,
        timeout=240,
    )
    raise SystemExit(result.returncode)


if __name__ == "__main__":
    try:
        main()
    except (
        OSError,
        RuntimeError,
        ValueError,
        subprocess.TimeoutExpired,
        wave.Error,
    ) as exc:
        raise SystemExit(f"Flatpak verification failed: {exc}") from None
