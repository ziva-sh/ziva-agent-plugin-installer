#!/usr/bin/env python3
"""Exercise the public installer CLI against isolated local release fixtures."""
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import importlib.util
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile
import threading
import unittest
import zipfile

ROOT = Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location('packager', ROOT / 'gdext/scripts/make-installer-archive.py')
packager = importlib.util.module_from_spec(spec)
spec.loader.exec_module(packager)
BINARY = Path(sys.argv.pop(1)).resolve()
SUFFIX = {'Windows': 'windows', 'Linux': 'linux', 'Darwin': 'macos'}[platform.system()]
SUFFIX += '-universal' if SUFFIX == 'macos' else ('-arm64' if platform.machine().lower() in ('aarch64', 'arm64') else '-x64')
NAME = f'ziva-ai-agent-v9.8.7-godot-v4.2.0-{SUFFIX}'


class PluginArchiveTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='ziva-archive-cli-')
        self.root = Path(self.temp.name)
        self.zip = self.root / f'{NAME}.zip'
        self.payload = b'plugin executable fixture' * 10000
        with zipfile.ZipFile(self.zip, 'w', compression=zipfile.ZIP_DEFLATED) as archive:
            archive.writestr('addons/ziva_agent/ziva_agent.gdextension', '[configuration]')
            archive.writestr('addons/ziva_agent/bin/fixture.bin', self.payload)
        self.zstd = packager.make_archive(self.zip)
        self.assets = [self.zip, self.zstd]
        self.bad_checksum = False
        fixture = self

        class Handler(BaseHTTPRequestHandler):
            def do_HEAD(self):
                self.serve(False)

            def do_GET(self):
                self.serve(True)

            def serve(self, body):
                if self.path == '/latest':
                    content = json.dumps({'tag_name': 'v9.8.7', 'assets': [
                        {'name': path.name, 'browser_download_url': f'{fixture.origin}/v9.8.7/{path.name}',
                         'digest': 'sha256:' + ('0' * 64 if fixture.bad_checksum else hashlib.sha256(path.read_bytes()).hexdigest())}
                        for path in fixture.assets]}).encode()
                else:
                    path = fixture.root / self.path.rsplit('/', 1)[-1]
                    if not path.is_file():
                        self.send_error(404)
                        return
                    content = path.read_bytes()
                self.send_response(200)
                self.send_header('Content-Length', str(len(content)))
                self.end_headers()
                if body:
                    self.wfile.write(content)

            def log_message(self, *args):
                pass

        self.server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        self.origin = f'http://127.0.0.1:{self.server.server_port}'
        self.thread = threading.Thread(target=self.server.serve_forever)
        self.thread.start()
        self.project = self.root / 'project'
        self.project.mkdir()
        (self.project / 'project.godot').write_text('[application]\nconfig/name="Fixture"\n')
        self.previous = self.project / 'addons/ziva_agent/previous.txt'
        self.previous.parent.mkdir(parents=True)
        self.previous.write_text('previous addon')

    def tearDown(self):
        self.server.shutdown()
        self.thread.join()
        self.server.server_close()
        self.temp.cleanup()

    def install(self):
        env = os.environ.copy()
        for key in ('HOME', 'USERPROFILE', 'APPDATA', 'LOCALAPPDATA', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME'):
            env[key] = str(self.root / 'user-data')
        env['ZIVA_PLUGIN_RELEASE_API_URL'] = f'{self.origin}/latest'
        env['ZIVA_PLUGIN_DOWNLOAD_BASE_URL'] = self.origin
        result = subprocess.run([str(BINARY), '--output', 'json', 'install', '--no-download-godot', str(self.project)],
                                env=env, capture_output=True, text=True, timeout=30)
        return result, json.loads(result.stdout)

    def assert_installed(self, suffix):
        result, output = self.install()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(output['status'], 'success', output)
        self.assertIn(suffix, json.dumps(output))
        self.assertEqual((self.previous.parent / 'bin/fixture.bin').read_bytes(), self.payload)
        self.assertFalse(self.previous.exists())

    def test_prefers_real_zstd_compressed_archive(self):
        self.assert_installed('.tar.zst')

    def test_legacy_zip_release_still_installs(self):
        self.assets = [self.zip]
        self.assert_installed('.zip')

    def test_checksum_failure_preserves_previous_addon(self):
        self.bad_checksum = True
        result, output = self.install()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('PLUGIN_CHECKSUM_MISMATCH', json.dumps(output))
        self.assertEqual(self.previous.read_text(), 'previous addon')

    def test_malformed_zstd_preserves_previous_addon(self):
        self.zstd.write_bytes(b'not a zstd frame')
        result, output = self.install()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('ARCHIVE_INVALID', json.dumps(output))
        self.assertEqual(self.previous.read_text(), 'previous addon')


if __name__ == '__main__':
    unittest.main()
