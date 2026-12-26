"""Exercise only disposable prefixes, including a path with shell punctuation."""
import json
import os
from pathlib import Path
import subprocess as sp
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent


class Install(unittest.TestCase):
    def setUp(self):
        self.prefix = Path(tempfile.mkdtemp(prefix="prefix ' $ ", dir=ROOT/'target'))
        self.bin = self.prefix/'bin'
        self.bin.mkdir()
        (self.prefix/'share').mkdir()

    def install(self):
        return sp.run(['/usr/bin/python3', '-IB', ROOT/'install_local.py', self.prefix],
                      capture_output=True, text=True)

    def test_collision(self):
        (self.bin/'brain-oi').symlink_to('missing')
        self.assertNotEqual(self.install().returncode, 0)
        self.assertFalse(os.path.lexists(self.bin/'brain'))
        self.assertEqual(os.readlink(self.bin/'brain-oi'), 'missing')
        self.assertFalse(list((self.prefix/'share').iterdir()))

    def test_linked_bin(self):
        self.bin.rename(self.prefix/'other')
        self.bin.symlink_to('other')
        self.assertNotEqual(self.install().returncode, 0)
        self.assertFalse(list(self.bin.iterdir()))

    def test_live_layout(self):
        result = self.install()
        self.assertEqual(result.returncode, 0, result.stderr)
        brain = self.bin/'brain'
        self.assertEqual(brain.read_bytes(), (ROOT/'target/release/brain').read_bytes())
        self.assertEqual(brain.resolve().parents[2].stat().st_mode & 0o777, 0o700)
        self.assertNotEqual(self.install().returncode, 0)
        home = self.prefix/'events'
        home.mkdir(mode=0o700)
        def call(op, **data):
            return json.loads(sp.check_output([self.bin/'brain-oi', '--home', home,
                '--project', 'example', op], input=json.dumps(data).encode(), cwd=home))
        entry = call('record', task='one', topic='paperwork', problem='wrong file',
                     lesson='Check the title', evidence='test', outcome='fixed')
        call('approve', task='one', digest=entry['digest'], review='fixture')
        self.assertIn('Check the title', json.dumps(call('recall', task='two', query='paperwork')))
        self.assertEqual(sp.run([brain, '--help'], stdout=sp.DEVNULL).returncode, 0)


if __name__ == '__main__':
    unittest.main()
