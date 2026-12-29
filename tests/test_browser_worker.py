"""The browser-worker runners: the command line each engine gets and how the manager picks one.

    python3 -m unittest tests.test_browser_worker
"""

from __future__ import annotations

from pathlib import Path
import sys
import tempfile
import threading
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from core import engine as ai
from core.auto_applier import AutoApplyManager, WorkerStopped
from core.browser_worker import AntigravityRunner, ClaudeCodeRunner, ProcessSlot, claude_browser_command, make_runners
from core.db import JobDB


class TestClaudeCommand(unittest.TestCase):
    def test_playwright(self) -> None:
        self.assertEqual(claude_browser_command("/bin/claude", "opus", Path("/x/mcp.json")), [
            "/bin/claude", "-p", "--model", "opus", "--mcp-config", "/x/mcp.json", "--strict-mcp-config",
            "--tools", "", "--allowedTools", "mcp__playwright__*", "--permission-mode", "dontAsk", "--no-session-persistence",
        ])

    def test_chrome(self) -> None:
        self.assertEqual(claude_browser_command("/bin/claude", "sonnet", None), [
            "/bin/claude", "-p", "--model", "sonnet", "--chrome", "--strict-mcp-config",
            "--tools", "", "--allowedTools", "mcp__claude-in-chrome__*", "--permission-mode", "dontAsk", "--no-session-persistence",
        ])

    def test_never_bypasses_permissions(self) -> None:
        for mcp in (None, Path("/x")):
            cmd = claude_browser_command("c", "m", mcp)
            self.assertNotIn("bypassPermissions", cmd)
            self.assertNotIn("--dangerously-skip-permissions", cmd)


class TestRunnerChoice(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        (root / "data").mkdir()
        self.cfg: dict = {}
        self.mgr = AutoApplyManager(root, JobDB(root / "data" / "a.db"), {}, {}, lambda: self.cfg, root / "qa.json")
        self.addCleanup(self.mgr.shutdown)

    def test_one_runner_per_engine(self) -> None:
        runners = make_runners(Path("/r"), ProcessSlot(threading.Event()), lambda cfg: (None, None))
        self.assertIsInstance(runners[ai.CLAUDE], ClaudeCodeRunner)
        self.assertIsInstance(runners[ai.ANTIGRAVITY], AntigravityRunner)
        self.assertEqual(set(runners), set(ai.ENGINES))

    def test_the_manager_uses_the_runner_of_the_chosen_engine(self) -> None:
        fake = mock.Mock()
        fake.run.return_value = (0, "done", "")
        self.mgr._runners[ai.ANTIGRAVITY] = fake
        with mock.patch.object(ai, "choose", return_value=ai.ANTIGRAVITY):
            self.assertEqual(self.mgr._run_claude_browser("P", Path("/shots"), "playwright_mcp", 9), (0, "done", ""))
        args = fake.run.call_args.args
        self.assertEqual(args[:4], ("P", Path("/shots"), "playwright_mcp", 9))
        self.assertEqual(args[4]["apply_timeout_seconds"], 420)  # the settings, with defaults

    def test_nothing_runs_after_stop(self) -> None:
        fake = mock.Mock()
        self.mgr._runners = {ai.CLAUDE: fake, ai.ANTIGRAVITY: fake}
        self.mgr.stop_queue()
        with self.assertRaises(WorkerStopped):
            self.mgr._run_claude_browser("P", Path("/shots"))
        fake.run.assert_not_called()


class TestSnapshotBoxes(unittest.TestCase):
    """Antigravity's worker runs Playwright without --snapshot-boxes; Claude Code's keeps them."""

    def test_default_keeps_boxes_and_false_drops_them(self) -> None:
        from core.mcp_config import playwright_mcp_server

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.assertIn("--snapshot-boxes", playwright_mcp_server(root, None, root / "s")["args"])
            args = playwright_mcp_server(root, None, root / "s", snapshot_boxes=False)["args"]
        self.assertNotIn("--snapshot-boxes", args)
        self.assertEqual(args[:4], ["-y", "@playwright/mcp@latest", "--caps", "vision"])
        self.assertIn("--output-dir", args)

    def test_each_runner(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            shots = root / "s"
            target = lambda cfg: ("/usr/bin/brave", None)
            slot = ProcessSlot(threading.Event())
            with mock.patch.object(ai, "find_binary", return_value="/bin/agy"), \
                    mock.patch.object(ai, "run_streaming", return_value=(0, "", "", "")) as run, \
                    mock.patch.object(ai, "write_agy_workspace", return_value=root / "settings.json") as workspace, \
                    mock.patch.object(ai, "forget_conversation"):
                AntigravityRunner(root, slot, target).run("P", shots, "playwright_mcp", 5, {})
            run.assert_called_once()
            self.assertNotIn("--snapshot-boxes", workspace.call_args.kwargs["browser_mcp"]["args"])
            with mock.patch.object(ai, "find_binary", return_value="/bin/claude"), \
                    mock.patch("core.browser_worker.subprocess.Popen") as popen:
                popen.return_value.communicate.return_value = ("", "")
                ClaudeCodeRunner(root, slot, target).run("P", shots, "playwright_mcp", 5, {})
            config = (root / "data" / "playwright_mcp_config.json").read_text()
            self.assertIn("--snapshot-boxes", config)

    def test_antigravity_is_told_about_large_snapshots(self) -> None:
        self.assertIn("browser_evaluate", ai.AGY_BROWSER_PREAMBLE)
        self.assertIn("do NOT try `read_file`", ai.AGY_BROWSER_PREAMBLE)


class TestProcessSlot(unittest.TestCase):
    def test_terminate_without_a_process(self) -> None:
        self.assertFalse(ProcessSlot(threading.Event()).terminate())

    def test_finished_forgets_only_its_own_process(self) -> None:
        slot = ProcessSlot(threading.Event())
        first, second = mock.Mock(), mock.Mock()
        first.poll.return_value = second.poll.return_value = None
        slot.started(first)
        slot.started(second)
        slot.finished(first)
        with mock.patch("core.browser_worker.os.killpg") as killpg:
            self.assertTrue(slot.terminate())
        killpg.assert_called_once_with(second.pid, mock.ANY)


if __name__ == "__main__":
    unittest.main()
