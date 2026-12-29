#!/usr/bin/env python3
"""check_gates.py 和 guard.py 的自测：证明失败情况真的会失败。运行：python3 test_quality_gates.py"""
import json
import os
import subprocess
import sys
import unittest

sys.dont_write_bytecode = True
from test_check_knowledge import CheckKnowledgeTest as _Base  # noqa: E402

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))  # 脚本在上一级
PASSING = "echo ran 3 tests"


class Repo(unittest.TestCase):
    setUp_base = _Base.setUp
    git = _Base.git
    commit = _Base.commit
    write = _Base.write

    def setUp(self):
        self.setUp_base()

    def script(self, name, *args):
        env = {**os.environ, "PYTHONDONTWRITEBYTECODE": "1"}
        return subprocess.run([sys.executable, os.path.join(HERE, name), *args],
                              cwd=self.tmp.name, capture_output=True, text=True, env=env)

    def expect(self, result, code, *fragments):
        self.assertEqual(result.returncode, code, result.stdout + result.stderr)
        for fragment in fragments:
            self.assertIn(fragment, result.stdout)

    def remove(self, path):
        os.remove(os.path.join(self.tmp.name, path))


class GatesTest(Repo):
    def entry(self, path, body):
        self.write(path, "#!/bin/sh\nset -eu\n" + body + "\n")
        os.chmod(os.path.join(self.tmp.name, path), 0o755)

    def configure(self, **overrides):
        self.entry("scripts/check", PASSING)
        self.write(".github/workflows/ci.yml", "steps:\n  - run: scripts/check\n")
        gate = {"status": "已接入", "command": PASSING, "entry": "scripts/check",
                "count_pattern": r"ran (\d+) tests", "injection": "注入失败用例，退出非零"}
        gates = {"unit": gate,
                 "arch": {"status": "不适用", "reason": "单文件脚本"},
                 "guard": {"status": "待定", "due": "首次提交前"},
                 "e2e": {"status": "待定", "due": "第一个用户流程交付前"},
                 "ci": {"status": "已接入", "files": [".github/workflows/ci.yml"],
                        "calls": ["scripts/check"], "injection": "推送失败分支，CI 变红"}}
        for name, value in overrides.items():
            gates[name] = value
        self.write("quality-gates.json", json.dumps({"gates": gates}, ensure_ascii=False))
        return gate

    def test_missing_config_fails(self):
        self.expect(self.script("check_gates.py"), 1, "还没有配置")

    def test_config_only_says_nothing_was_executed(self):
        self.configure()
        self.expect(self.script("check_gates.py"), 0, "未执行任何门禁", "待定 2 项")

    def test_every_gate_needs_a_conclusion(self):
        self.configure(e2e=None)
        self.expect(self.script("check_gates.py"), 1, "没有结论")

    def test_pending_needs_due_and_expires(self):
        self.configure(e2e={"status": "待定"})
        self.expect(self.script("check_gates.py"), 1, "必须写 due")
        self.configure(e2e={"status": "待定", "due": "发版前", "due_date": "2000-01-01"})
        self.expect(self.script("check_gates.py"), 1, "超过 due_date")

    def test_not_applicable_needs_reason(self):
        self.configure(arch={"status": "不适用"})
        self.expect(self.script("check_gates.py"), 1, "必须写 reason")

    def test_required_gate_may_not_be_pending(self):
        self.configure()
        self.expect(self.script("check_gates.py", "--require", "e2e"), 1, "要求已接入")

    def test_cannot_run_pending_gate(self):
        self.configure()
        self.expect(self.script("check_gates.py", "--run", "e2e"), 1, "没有可执行的内容")

    def test_claim_without_injection_record_fails(self):
        gate = self.configure()
        self.configure(unit={**gate, "injection": ""})
        self.expect(self.script("check_gates.py"), 1, "injection")

    def test_command_not_wired_into_entry_fails_even_if_commented(self):
        self.configure()
        self.entry("scripts/check", "# " + PASSING)
        self.expect(self.script("check_gates.py"), 1, "没有接进入口")

    def test_swallowed_failure_and_missing_set_e_fail(self):
        self.configure()
        self.entry("scripts/check", PASSING + " || true")
        self.expect(self.script("check_gates.py"), 1, "吞掉失败")
        self.write("scripts/check", "#!/bin/sh\n" + PASSING + "\n")
        self.expect(self.script("check_gates.py"), 1, "没有 set -e")

    def test_ci_must_call_entry_and_not_ignore_errors(self):
        self.configure()
        self.write(".github/workflows/ci.yml", "steps:\n  - run: echo hi\n")
        self.expect(self.script("check_gates.py"), 1, "没有调用 scripts/check")
        self.write(".github/workflows/ci.yml", "steps:\n  - run: scripts/check\n    continue-on-error: true\n")
        self.expect(self.script("check_gates.py"), 1, "吞掉失败")

    def test_similar_name_does_not_count_as_calling_entry(self):
        self.configure()
        for line in ["python3 scripts/crewforge/check_knowledge.py", "scripts/check_gates.py",
                     "other/scripts/check", "scripts/check.sh"]:
            self.write(".github/workflows/ci.yml", f"steps:\n  - run: {line}\n")
            self.expect(self.script("check_gates.py"), 1, "没有调用 scripts/check")
        for line in ["./scripts/check", "'scripts/check' --fast", "scripts/check; echo done"]:
            self.write(".github/workflows/ci.yml", f"steps:\n  - run: {line}\n")
            self.expect(self.script("check_gates.py"), 0)

    def test_gate_outside_ci_must_say_so(self):
        gate = self.configure()
        self.entry("scripts/e2e", PASSING)
        e2e = {**gate, "entry": "scripts/e2e"}
        self.configure(e2e=e2e)
        self.entry("scripts/e2e", PASSING)
        self.expect(self.script("check_gates.py"), 1, "CI 没有运行")
        self.configure(e2e={**e2e, "outside_ci": "需要真机，发版前由发布人运行"})
        self.expect(self.script("check_gates.py"), 0)

    def test_run_records_evidence(self):
        self.configure()
        self.expect(self.script("check_gates.py", "--run", "unit"), 0, "退出码 0，识别到 3 个测试", "代码版本", "本次执行：unit")

    def test_run_rejects_zero_tests_and_failures(self):
        gate = self.configure()
        for command, message in [("echo ran 0 tests", "没识别到任何"), ("echo ran 3 tests; exit 7", "退出码 7")]:
            self.configure(unit={**gate, "command": command})
            self.entry("scripts/check", command)
            self.expect(self.script("check_gates.py", "--run", "unit"), 1, message)


class GuardTest(Repo):
    def test_new_skip_markers_fail(self):
        for path, line in [("src/test/java/ATest.java", "@Disabled"), ("src/lib.rs", "#[ignore]"),
                           ("e2e/a.test.mjs", "test.only('x', () => {})"), ("tests/test_a.py", "@pytest.mark.skip"),
                           ("test/a_test.dart", "test('x', () {}, skip: true);")]:
            self.write(path, line + "\n")
            self.expect(self.script("guard.py", "--changed", "HEAD"), 1, path)
            self.remove(path)

    def test_only_added_lines_count(self):
        self.write("tests/a.rs", "#[ignore]\nfn a() {}\n")
        self.commit()
        self.write("tests/a.rs", "#[ignore]\nfn a() {}\nfn b() {}\n")
        self.expect(self.script("guard.py", "--changed", "HEAD"), 0)
        self.git("add", "-A")
        self.expect(self.script("guard.py", "--staged"), 0)

    def test_skip_registry_allows_until_expiry(self):
        item = {"path": "tests/a.rs", "reason": "依赖的外部沙箱停机", "owner": "dev", "until": "2999-01-01"}
        self.write("quality-gates.json", json.dumps({"skips": [item]}, ensure_ascii=False))
        self.write("tests/a.rs", "#[ignore]\nfn a() {}\n")
        self.expect(self.script("guard.py", "--changed", "HEAD"), 0, "登记中的跳过", "需要人审")
        self.write("quality-gates.json", json.dumps({"skips": [{**item, "until": "2000-01-01"}]}))
        self.expect(self.script("guard.py"), 1, "到期")
        self.write("quality-gates.json", json.dumps({"skips": [{**item, "owner": ""}]}))
        self.expect(self.script("guard.py"), 1, "缺少：owner")

    def test_deleting_test_needs_waiver(self):
        self.write("tests/a.rs", "fn a() {}\n")
        self.commit()
        self.remove("tests/a.rs")
        self.git("add", "-A")
        self.expect(self.script("guard.py", "--staged"), 1, "删除或移出")
        self.write(".git/MSG", "删除测试（tests/a.rs）：无\n")
        self.expect(self.script("guard.py", "--staged", "--message-file", ".git/MSG"), 1)
        self.write(".git/MSG", "删除测试（tests/a.rs）：对应功能已按决策下线\n")
        self.expect(self.script("guard.py", "--staged", "--message-file", ".git/MSG"), 0, "请人复核")

    def test_rename_within_tests_is_fine_but_moving_out_fails(self):
        self.write("tests/a.rs", "fn a() {}\nfn b() {}\nfn c() {}\n")
        self.commit()
        self.git("mv", "tests/a.rs", "tests/b.rs")
        self.expect(self.script("guard.py", "--staged"), 0)
        self.git("mv", "tests/b.rs", "src/b.rs")
        self.expect(self.script("guard.py", "--staged"), 1, "删除或移出")

    def test_protected_change_is_flagged_and_can_block(self):
        self.write("scripts/check", "echo\n")
        self.expect(self.script("guard.py", "--changed", "HEAD"), 0, "需要人审：scripts/check")
        self.expect(self.script("guard.py", "--changed", "HEAD", "--fail-on-protected"), 1)

    def test_without_scope_says_changes_not_checked(self):
        self.write("tests/a.rs", "#[ignore]\n")
        self.expect(self.script("guard.py"), 0, "未检查改动")


del _Base

if __name__ == "__main__":
    unittest.main()
