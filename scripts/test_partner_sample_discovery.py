"""Build-free contracts for Partner sample discovery (not a model evaluation).

Runs the production Rust ranking functions with a minimal catalog type, without
building Tauri. Prompt assertions cover shipped guidance, not model compliance.
"""
from pathlib import Path
import os
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
PARTNER = ROOT / "apps/desktop/src-tauri/src/partner"
SKILLS = ROOT / "crates/float-tools/skills"


class SampleDiscoveryContracts(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.directory = tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR") or None)
        directory = Path(cls.directory.name)
        source = (PARTNER / "tools.rs").read_text()
        ranking = source[source.index("fn expand_japanese_query_keywords"):source.index("#[cfg(test)]")]
        # Preserve the real visibility policy, not a mock allow-all search.
        hidden = source[source.index("const HIDDEN_SHARED_TOOLS"):source.index("/// Shared operations that use")]
        harness = source[source.index("pub(crate) const HARNESS_TOOLS"):source.index("/// Shared music operations")]
        visibility = source[source.index("pub(crate) fn visible_shared_tool"):source.index("/// Translates common Japanese")]
        rust = '''mod float_tools {
            pub struct AgentToolDescription { pub method: String, pub description: String }
        }
        ''' + hidden + harness + visibility + ranking + '''
        fn main() {
            let catalog: Vec<_> = [
                ("search_loop_library", "Search user-approved local loop folders"),
                ("inspect_loop_library_item", "Read analyzed format and source details"),
                ("get_loop_library_index_status", "Read loop indexing progress"),
                ("load_loop_into_track", "Load a loop by stable library ID"),
                ("get_import_status", "Read terminal state for an imported audio job"),
                ("get_agent_tool_schema", "Read load_loop_into_track schema"),
                ("load_factory_instrument", "Load sample instrument"),
                ("load_instrument_sample", "Load a sample into sampler"),
                ("clear_instrument_sample", "Clear a sampler sample"),
                ("set_track_mix", "Change track gain"),
                ("set_transport_loop", "Set transport loop range"),
                ("execute_commands", "Commit local samples")
            ].into_iter().map(|(method, description)| float_tools::AgentToolDescription {
                method: method.into(), description: description.into()
            }).collect();
            let query = std::env::args().nth(1).unwrap();
            for tool in search_tools(&query, &catalog, 6) { println!("{}", tool.method); }
        }
        '''
        path = directory / "ranking.rs"
        path.write_text(rust)
        cls.binary = directory / "ranking"
        subprocess.run(["rustc", "--edition=2021", str(path), "-o", str(cls.binary)], check=True)

    @classmethod
    def tearDownClass(cls):
        cls.directory.cleanup()

    def ranked(self, query):
        return subprocess.check_output([str(self.binary), query], text=True).splitlines()

    def test_registered_sample_workflow_is_discoverable_in_english_and_japanese(self):
        required = {"search_loop_library", "inspect_loop_library_item", "load_loop_into_track", "get_import_status"}
        for query in ["registered samples", "local samples", "登録サンプル", "ワンショット"]:
            with self.subTest(query=query):
                found = self.ranked(query)
                self.assertTrue(required.issubset(found), found)
                self.assertNotIn("execute_commands", found)

    def test_exact_import_operation_outranks_its_schema_reader(self):
        self.assertEqual(self.ranked("load_loop_into_track")[0], "load_loop_into_track")

    def test_simple_parameter_discovery_does_not_expand_to_sample_workflow(self):
        found = self.ranked("set_track_mix")
        self.assertEqual(found[0], "set_track_mix")
        self.assertNotIn("load_loop_into_track", found)
        self.assertNotIn("search_loop_library", found)

    def test_always_injected_prompt_routes_music_requests_but_not_gain_or_no_samples(self):
        prompt = (PARTNER / "mod.rs").read_text()
        for phrase in ["## Registered samples", "composition, arrangement, or sound selection",
                       "simple gain/parameter edits", "no samples", "search_loop_library",
                       "inspect_loop_library_item", "get_import_status", "Do not automatically change tempo or pitch"]:
            self.assertIn(phrase, prompt)

    def test_shipped_root_and_composition_route_to_sample_selection(self):
        root = (SKILLS / "production/SKILL.md").read_text()
        composition = (SKILLS / "composition/SKILL.md").read_text()
        sound = (SKILLS / "sound-selection/SKILL.md").read_text()
        self.assertIn("登録サンプル", root)
        self.assertIn("登録サンプル", composition)
        self.assertIn("登録サンプル", (SKILLS / "arrangement/SKILL.md").read_text())
        for phrase in ["search_loop_library", "inspect_loop_library_item", "テンポ", "調性", "自動", "禁止"]:
            self.assertIn(phrase, sound)
        self.assertEqual(sound.count("ループは`load_loop_into_track`へ"), 1)


if __name__ == "__main__":
    unittest.main()
