import copy
import importlib.util
import json
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("release_check", ROOT / "scripts/verify-release.py")
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)

class ReleasePlanTests(unittest.TestCase):
    def plan(self):
        plan = json.loads((ROOT / "release/manifest.json").read_text())
        for entry in plan["siblings"].values():
            entry["sha"] = "a" * 40
        return plan

    def test_complete_tag_plan_is_accepted(self):
        plan = self.plan()
        module.validate(ROOT, plan, "refs/tags/v" + plan["version"])

    def test_public_release_source(self):
        repository = "llmserde/llmserde-client"
        module.validate_public_source(repository, False)
        for name, private in [(repository, True), (repository, None),
                              ("other/llmserde-client", False), (repository + "-copy", False)]:
            with self.subTest(repository=name, private=private):
                with self.assertRaisesRegex(ValueError, "public"):
                    module.validate_public_source(name, private)

    def test_branch_dispatch_is_rejected(self):
        with self.assertRaisesRegex(ValueError, "tag"):
            module.validate(ROOT, self.plan(), "refs/heads/main")

    def test_mutable_and_unfrozen_revisions_are_rejected(self):
        for revision in [None, "main", "v0.1.0", "abcd"]:
            plan = self.plan()
            if not plan["siblings"]:
                return
            if not plan["siblings"]:
                return
            next(iter(plan["siblings"].values()))["sha"] = revision
            with self.assertRaisesRegex(ValueError, "commit SHA"):
                module.validate(ROOT, plan, "refs/tags/v" + plan["version"])

    def test_missing_sibling_is_rejected(self):
        plan = self.plan()
        if plan["siblings"]:
            plan["siblings"].pop(next(iter(plan["siblings"])))
        else:
            plan["siblings"]["unexpected"] = {"sha": "a" * 40, "version": "0.1.0"}
        with self.assertRaisesRegex(ValueError, "every required sibling"):
            module.validate(ROOT, plan, "refs/tags/v" + plan["version"])

if __name__ == "__main__":
    unittest.main()
