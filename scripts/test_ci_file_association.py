"""Packaging contracts for the .floatproj file association on Linux (Issue #139)."""
import json
from pathlib import Path
import re
import unittest
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
TAURI = ROOT / 'apps/desktop/src-tauri'
CONFIG = json.loads((TAURI / 'tauri.conf.json').read_text())
RELEASE = (ROOT / '.github/workflows/release.yml').read_text()
MIME_NS = '{http://www.freedesktop.org/standards/shared-mime-info}'


class LinuxFileAssociationPackagingTests(unittest.TestCase):
    def association(self):
        (association,) = CONFIG['bundle']['fileAssociations']
        return association

    def test_deb_and_rpm_use_the_same_desktop_template_and_mime_definition(self):
        for package in ('deb', 'rpm'):
            linux = CONFIG['bundle']['linux'][package]
            self.assertEqual(linux['desktopTemplate'], 'linux/float-daw.desktop', package)
            self.assertEqual(
                linux['files'],
                {'/usr/share/mime/packages/float-daw-project.xml': 'linux/float-daw-project.xml'},
                package,
            )
            for source in [linux['desktopTemplate'], *linux['files'].values()]:
                self.assertTrue((TAURI / source).is_file(), f'{package}: {source} is missing')

    def test_desktop_template_passes_the_document_to_the_app(self):
        template = (TAURI / 'linux/float-daw.desktop').read_text().splitlines()
        self.assertIn('Exec={{exec}} %f', template)
        # The bundler fills MimeType from bundle.fileAssociations; the template must keep it.
        self.assertIn('MimeType={{mime_type}}', template)

    def test_mime_definition_maps_the_extension_to_the_configured_type(self):
        mime_type = self.association()['mimeType']
        self.assertEqual(self.association()['ext'], ['floatproj'])
        root = ET.parse(TAURI / 'linux/float-daw-project.xml').getroot()
        (entry,) = root.findall(f'{MIME_NS}mime-type')
        self.assertEqual(entry.get('type'), mime_type)
        self.assertEqual([glob.get('pattern') for glob in entry.findall(f'{MIME_NS}glob')], ['*.floatproj'])

    def test_release_workflow_runs_the_association_checks(self):
        self.assertIn('scripts/verify-linux-file-association.sh --install-deb', RELEASE)
        self.assertIn('scripts/verify-document-launch.sh --bin-dir /usr/bin --gui', RELEASE)
        self.assertIn('scripts/verify_windows_file_association.ps1', RELEASE)
        for script in (
            'verify-linux-file-association.sh',
            'verify-document-launch.sh',
            'verify_windows_file_association.ps1',
        ):
            self.assertTrue((ROOT / 'scripts' / script).is_file(), script)

    def test_release_workflow_never_publishes_from_the_verification_steps(self):
        for name in ('Install deb and verify', 'Verify the installed app opens', 'Verify .floatproj file association'):
            step = re.search(rf'(?ms)^      - name: {re.escape(name)}.*?(?=^      - |\Z)', RELEASE)
            self.assertIsNotNone(step, name)
            self.assertNotIn('gh release', step.group(0), name)


if __name__ == '__main__':
    unittest.main()
