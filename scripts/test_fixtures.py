from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Barrier
import unittest
from unittest.mock import patch

import fixtures


class CheckoutTests(unittest.TestCase):
    def test_simultaneous_initializers_use_the_same_completed_checkouts(self):
        with TemporaryDirectory() as temp, patch.object(fixtures, "INPUT", Path(temp)):
            build = fixtures.build_checkout
            barrier = Barrier(2, timeout=30)

            def simultaneous(repo, scope):
                build(repo, scope)
                barrier.wait()

            with patch.object(fixtures, "build_checkout", simultaneous), ThreadPoolExecutor(2) as pool:
                first, second = list(pool.map(lambda _: fixtures.make_repos(), range(2)))
            self.assertEqual(first, second)
            self.assertEqual(first, fixtures.make_repos())

    def test_interrupted_repository_creation_can_be_retried(self):
        with TemporaryDirectory() as temp, patch.object(fixtures, "INPUT", Path(temp)):
            git = fixtures.run_git

            def interrupt(repo, *args):
                if args == ("tag", "remediation"):
                    raise RuntimeError("interrupted before tagging remediation")
                return git(repo, *args)

            with patch.object(fixtures, "run_git", interrupt), self.assertRaises(RuntimeError):
                fixtures.make_repos()
            self.assertFalse((Path(temp) / "repos/core").exists())
            revisions = fixtures.make_repos()
            self.assertEqual(set(revisions), set(fixtures.REPOS))
            self.assertEqual(fixtures.make_repos(), revisions)
