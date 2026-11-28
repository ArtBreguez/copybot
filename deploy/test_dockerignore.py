"""The Fly build context is an allowlist: it contains what the Dockerfile COPYs and nothing else.

Docker is not needed. The rules below are the ones Docker applies to .dockerignore (moby's
patternmatcher): patterns are read in order, the last one that matches a path or one of its
parent directories decides, a leading `!` re-includes, `*` stays inside one path segment, and
`**/` spans any number of directories.
"""
import re
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def load_patterns(text):
    patterns = []
    for line in text.splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        exclusion = line.startswith("!")
        body = line[1:].strip() if exclusion else line
        body = re.sub(r"/+", "/", body).lstrip("/").rstrip("/") or "."
        patterns.append((exclusion, body, _regex(body)))
    return patterns


def _regex(pattern):
    out, i = "^", 0
    while i < len(pattern):
        ch = pattern[i]
        if ch == "*":
            if pattern[i + 1 : i + 2] == "*":
                i += 1
                if pattern[i + 1 : i + 2] == "/":
                    i += 1
                out += ".*" if i + 1 >= len(pattern) else "(.*/)?"
            else:
                out += "[^/]*"
        elif ch == "?":
            out += "[^/]"
        elif ch in ".$+(){}|^":
            out += "\\" + ch
        else:
            out += ch
        i += 1
    return re.compile(out + "$")


def excluded(patterns, path):
    """True when the build context would NOT contain `path`."""
    parts = path.split("/")
    parents = ["/".join(parts[: n + 1]) for n in range(len(parts) - 1)]
    ignored = False
    for exclusion, _, regex in patterns:
        if exclusion != ignored:
            continue  # an include only matters once ignored, an exclude only until then
        if regex.match(path) or any(regex.match(parent) for parent in parents):
            ignored = not exclusion
    return ignored


def tracked_files():
    out = subprocess.run(
        ["git", "ls-files", "-z"], cwd=ROOT, check=True, capture_output=True, text=True
    ).stdout
    return [p for p in out.split("\0") if p]


def copy_sources(dockerfile_text):
    """Sources of every COPY that reads from the build context (not `--from=`)."""
    joined = re.sub(r"\\\n", " ", dockerfile_text)
    sources = []
    for line in joined.splitlines():
        # `a && b` chains inside RUN are not COPY instructions; COPY starts the line.
        if not re.match(r"^\s*COPY\s", line):
            continue
        args = [a for a in line.split()[1:] if not a.startswith("--")]
        if any(a.startswith("--from") for a in line.split()):
            continue
        sources.extend(args[:-1])
    return sources


class BuildContext(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.patterns = load_patterns((ROOT / ".dockerignore").read_text())
        cls.dockerfile = (ROOT / "deploy/fly/Dockerfile").read_text()
        cls.tracked = tracked_files()

    def test_the_dockerfile_copies_what_this_test_expects(self):
        # If the Dockerfile gains a COPY, this fails until .dockerignore is updated to match.
        self.assertEqual(
            sorted(copy_sources(self.dockerfile)),
            sorted(
                [
                    "rust-toolchain.toml",
                    "hot",
                    "deploy/dashboard/pool.html",
                    "deploy/fly/entrypoint.sh",
                ]
            ),
        )

    def test_every_file_the_dockerfile_copies_is_in_the_context(self):
        checked = 0
        for source in copy_sources(self.dockerfile):
            prefix = source.rstrip("/") + "/"
            files = [f for f in self.tracked if f == source or f.startswith(prefix)]
            self.assertTrue(files, f"COPY {source}: no tracked file")
            for path in files:
                checked += 1
                if path.startswith("hot/target/"):
                    continue
                self.assertFalse(excluded(self.patterns, path), f"COPY {source} needs {path}")
        self.assertGreater(checked, 20)

    def test_only_the_copied_paths_are_in_the_context(self):
        allowed = {
            f for f in self.tracked if not excluded(self.patterns, f)
        }
        sources = [s.rstrip("/") for s in copy_sources(self.dockerfile)]
        stray = sorted(
            f for f in allowed if not any(f == s or f.startswith(s + "/") for s in sources)
        )
        self.assertEqual(stray, [], "tracked files in the context that no COPY uses")
        self.assertIn("hot/src/main.rs", allowed)
        for path in ("docs/OPERATIONS.md", "scripts/check_release.py", "deploy/watcher.py"):
            self.assertTrue(excluded(self.patterns, path), path)

    def test_populated_files_never_reach_the_builder_at_any_depth(self):
        for path in (
            "deploy/copybot2.toml",
            "deploy/copybot2.local.toml",
            "deploy/data/ledger.jsonl",
            "deploy/run/operator.json",
            "deploy/control/flatten.json",
            "deploy/logs/engine.log",
            "deploy/archive/2026.tar.gz",
            "deploy/fly/secrets.csv",
            "deploy/fly/export.parquet",
            "deploy/fly/wallets.zip",
            "deploy/fly/key.hex",
            "deploy/fly/.env",
            "deploy/fly/prod.env",
            "hot/data/ledger.jsonl",
            "hot/run/operator.json",
            "hot/src/notes.local.txt",
            "hot/src/leaked.pem",
            "hot/src/id.key",
            "hot/src/dump.db",
            "hot/assets/trace.log",
            "hot/target/release/copybot-hot",
            "hot/target/debug/deps/x.rlib",
            ".env",
            ".git/config",
            "data/ledger.jsonl",
            "notes/anything.txt",
        ):
            self.assertTrue(excluded(self.patterns, path), f"{path} would be uploaded")

    def test_the_matcher_follows_docker_semantics(self):
        patterns = load_patterns("*\n!a/b\n!c.txt\na/b/skip\n**/t\n")
        self.assertFalse(excluded(patterns, "c.txt"))
        self.assertTrue(excluded(patterns, "d.txt"))
        self.assertFalse(excluded(patterns, "a/b/file"), "a re-included dir brings its files")
        self.assertTrue(excluded(patterns, "a/b/skip"), "a later exclusion wins")
        self.assertTrue(excluded(patterns, "a/x"))
        self.assertTrue(excluded(patterns, "a/b/t/f"), "**/t matches at any depth")
        self.assertTrue(excluded(patterns, "t"))


if __name__ == "__main__":
    unittest.main()
