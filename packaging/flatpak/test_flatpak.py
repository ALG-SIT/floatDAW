"""Offline Flatpak packaging contract tests (no runtime downloads)."""

import io
import json
import os
import shutil
import subprocess
import tempfile
import unittest
import wave
import xml.etree.ElementTree as ET
from pathlib import Path

FLATPAK = Path(__file__).resolve().parent
APP_ID = "com.floatdaw.desktop"
PERMISSIONS = {
    "--share=ipc",
    "--socket=wayland",
    "--socket=fallback-x11",
    "--socket=pulseaudio",
    "--device=dri",
    "--env=FONTCONFIG_FILE=/app/etc/fonts/float-daw.conf",
}


class PackagingTest(unittest.TestCase):
    def test_manifest_matches_exported_desktop_metadata(self):
        manifest = json.loads((FLATPAK / f"{APP_ID}.json").read_text())
        self.assertEqual(manifest["id"], APP_ID)
        self.assertEqual(manifest["runtime"], "org.gnome.Platform")
        self.assertEqual(manifest["runtime-version"], "50")
        self.assertEqual(manifest["sdk"], "org.gnome.Sdk")
        self.assertCountEqual(manifest["finish-args"], PERMISSIONS)
        self.assertTrue(manifest["build-options"]["no-debuginfo"])
        self.assertFalse(manifest["build-options"]["strip"])
        desktop = (FLATPAK / f"{APP_ID}.desktop").read_text().splitlines()
        self.assertIn(f"Exec={manifest['command']}", desktop)
        self.assertIn(f"Icon={APP_ID}", desktop)
        self.assertFalse(any(line.startswith("MimeType=") for line in desktop))
        metainfo = ET.parse(FLATPAK / f"{APP_ID}.metainfo.xml").getroot()
        self.assertEqual(metainfo.findtext("id"), APP_ID)
        self.assertEqual(metainfo.findtext("launchable"), f"{APP_ID}.desktop")

    def test_build_rejects_wrong_hash_before_invoking_builder(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            archive = root / "float-daw.tar.gz"
            archive.write_bytes(b"not the verified portable artifact")
            out = root / "out"
            result = subprocess.run(
                ["bash", FLATPAK / "build.sh", archive, "0" * 64, out],
                env={**os.environ, "PATH": os.defpath},
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("SHA-256 mismatch", result.stderr)
            self.assertFalse(out.exists())

    @unittest.skipUnless(shutil.which("flatpak-builder"), "flatpak-builder unavailable")
    def test_builder_can_parse_manifest(self):
        with tempfile.TemporaryDirectory() as directory:
            result = subprocess.run(
                ["flatpak-builder", "--show-manifest", FLATPAK / f"{APP_ID}.json"],
                cwd=directory,
                capture_output=True,
                text=True,
                check=True,
            )
        self.assertEqual(result.stderr, "")
        manifest = json.loads(result.stdout)
        archives = [
            source
            for module in manifest["modules"]
            for source in module["sources"]
            if source["type"] == "archive"
        ]
        self.assertEqual(len(archives), 1)
        self.assertEqual(archives[0]["path"], "portable.tar.gz")
        # The normalized manifest omits properties set to their default.
        self.assertEqual(archives[0].get("strip-components", 1), 1)
        self.assertNotIn("url", archives[0])


class AcceptanceTest(unittest.TestCase):
    def test_permission_metadata_rejects_broader_sandbox(self):
        from verify import check_permissions

        metadata = (
            "[Context]\nshared=ipc;\nsockets=wayland;fallback-x11;pulseaudio;\n"
            "devices=dri;\n"
        )
        check_permissions(metadata)
        # Flatpak 1.16 serializes the fallback socket with its legacy alias.
        check_permissions(metadata.replace("sockets=", "sockets=x11;"))
        with self.assertRaisesRegex(RuntimeError, "permissions"):
            check_permissions(metadata.replace("fallback-x11;", "x11;"))
        for extra in ("filesystems=home;\n", "\n[Session Bus Policy]\na.b=talk\n"):
            with self.assertRaisesRegex(RuntimeError, "permissions"):
                check_permissions(metadata + extra)
        with self.assertRaisesRegex(RuntimeError, "permissions"):
            check_permissions(metadata.replace("shared=ipc;", "shared=ipc;network;"))

    def test_wave_analysis_rejects_silence_and_truncation(self):
        from verify import wave_metrics

        def wav(frame):
            buffer = io.BytesIO()
            with wave.open(buffer, "wb") as writer:
                writer.setparams((2, 2, 48000, 0, "NONE", "not compressed"))
                writer.writeframes(frame * 48000)
            return buffer.getvalue()

        loud = wav(b"\x01\x08\x00\x09")
        self.assertEqual(wave_metrics(loud)["frames"], 48000)
        with self.assertRaisesRegex(RuntimeError, "silent"):
            wave_metrics(wav(b"\x00" * 4))
        with self.assertRaisesRegex(RuntimeError, "truncated"):
            wave_metrics(loud[:-4])


if __name__ == "__main__":
    unittest.main()
