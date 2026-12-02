import hashlib
import json
from pathlib import Path
import shutil
import stat
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import bootstrap


class BootstrapTests(unittest.TestCase):
    def test_two_initializers_publish_one_matching_set(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "scripts").mkdir()
            script = root / "scripts/bootstrap.py"
            shutil.copyfile(bootstrap.__file__, script)
            with subprocess.Popen([sys.executable, str(script)], stdout=subprocess.PIPE) as first:
                subprocess.run([sys.executable, str(script)], check=True, stdout=subprocess.PIPE)
                self.assertEqual(first.wait(timeout=20), 0)
            lab = root / ".lab"
            tokens = json.loads((lab / "tokens.json").read_text())
            policy = json.loads((lab / "policy/policy.json").read_text())
            self.assertEqual({bootstrap.digest(t) for t in tokens.values()},
                             {p["token_sha256"] for p in policy["principals"]})
            env = dict(line.split("=", 1) for line in (root / ".env").read_text().splitlines())
            self.assertEqual(env["METRICS_HASH"], hashlib.sha256((lab / "metrics-token").read_bytes()).hexdigest())
            self.assertIn(bootstrap.digest(env["READ_PASSWORD"]), (lab / "database/reader.xml").read_text())
            if sys.platform != "win32":
                self.assertEqual(stat.S_IMODE((root / ".env").stat().st_mode), 0o600)

    def test_retry_after_partial_write_preserves_issued_tokens(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            lab = root / ".lab"
            write = bootstrap.atomic_text

            def interrupt(path, content, mode=0o600):
                if path.name == "reader.xml":
                    raise OSError("injected interruption")
                write(path, content, mode)

            with patch.object(bootstrap, "ROOT", root), patch.object(bootstrap, "LAB", lab):
                with patch.object(bootstrap, "atomic_text", interrupt), self.assertRaises(OSError):
                    bootstrap.main()
                tokens = (lab / "tokens.json").read_bytes()
                bootstrap.main()
                self.assertEqual(tokens, (lab / "tokens.json").read_bytes())
                self.assertFalse((lab / ".bootstrap.pending.json").exists())
                (lab / "policy/policy.json").write_text('{"principals":[]}')
                bootstrap.main()
                self.assertEqual(json.loads((lab / "policy/policy.json").read_text()), {"principals": []})
                (lab / "tokens.json").unlink()
                with self.assertRaisesRegex(SystemExit, "tokens.json"):
                    bootstrap.main()
