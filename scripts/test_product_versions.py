"""Keep independently consumed product version manifests and path locks in sync.

Run with: python3 -m unittest discover -s scripts -p 'test_product_versions.py'
Protocol/schema versions, historical releases and fixture package versions are
intentionally not tied to the development product version.
"""

import json
from pathlib import Path
import tomllib
import unittest


ROOT = Path(__file__).resolve().parents[1]


def read_toml(path):
    return tomllib.loads(path.read_text(encoding="utf-8"))


class ProductVersionTests(unittest.TestCase):
    def setUp(self):
        self.workspace = read_toml(ROOT / "Cargo.toml")["workspace"]
        self.version = self.workspace["package"]["version"]
        self.members = {}
        for member in self.workspace["members"]:
            for directory in ROOT.glob(member):
                package = read_toml(directory / "Cargo.toml")["package"]
                self.members[package["name"]] = package

    def test_frontend_and_tauri_match_workspace(self):
        for name in (
            "apps/desktop/package.json",
            "apps/desktop/src-tauri/tauri.conf.json",
        ):
            with self.subTest(manifest=name):
                manifest = json.loads((ROOT / name).read_text(encoding="utf-8"))
                self.assertEqual(manifest["version"], self.version)

    def test_workspace_packages_and_lock_match_product(self):
        packages = read_toml(ROOT / "Cargo.lock")["package"]
        local = {p["name"]: p for p in packages if "source" not in p}
        self.assertEqual(set(local), set(self.members))
        for name, package in self.members.items():
            with self.subTest(package=name):
                declared = package["version"]
                version = self.version if declared == {"workspace": True} else declared
                self.assertEqual(version, self.version)
                self.assertEqual(local[name]["version"], self.version)

    def test_isolated_harness_lock_tracks_product_dependencies_only(self):
        harness = ROOT / "crates/float-engine/tests/semantic_graph_ir_harness"
        manifest = read_toml(harness / "Cargo.toml")
        packages = read_toml(harness / "Cargo.lock")["package"]
        local = {p["name"]: p for p in packages if "source" not in p}
        fixture = manifest["package"]
        self.assertEqual(local[fixture["name"]]["version"], fixture["version"])
        for name, dependency in manifest["dependencies"].items():
            if isinstance(dependency, dict) and "path" in dependency:
                with self.subTest(package=name):
                    self.assertIn(name, self.members)
                    self.assertEqual(local[name]["version"], self.version)


if __name__ == "__main__":
    unittest.main()
