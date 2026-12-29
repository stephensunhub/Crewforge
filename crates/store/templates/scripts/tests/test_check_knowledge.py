#!/usr/bin/env python3
"""检查脚本的自测：证明每类问题真的能拦住。运行：python3 test_check_knowledge.py"""
import json
import os
import subprocess
import sys
import tempfile
import unittest

SCRIPT = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "check_knowledge.py")  # 脚本在上一级


class CheckKnowledgeTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.git("init", "-q")
        self.write("src/pay/a.py", "x = 1\n")
        self.write("docs/pay.md", "见 `src/pay/a.py`\n")
        self.write("AGENTS.md", "地图：`docs/pay.md`\n")
        self.commit()

    def git(self, *args):
        subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                        "-c", "core.hooksPath=/dev/null", *args],
                       cwd=self.tmp.name, check=True, capture_output=True)

    def commit(self):
        self.git("add", "-A")
        self.git("commit", "-qm", "c")

    def write(self, path, text):
        full = os.path.join(self.tmp.name, path)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, "w", encoding="utf-8") as fh:
            fh.write(text)

    def run_check(self, *args):
        return subprocess.run([sys.executable, SCRIPT, *args], cwd=self.tmp.name, capture_output=True, text=True)

    def test_clean_project_passes(self):
        self.assertEqual(self.run_check().returncode, 0, self.run_check().stdout)

    def test_dead_path_fails(self):
        self.write("AGENTS.md", "见 `docs/missing.md`\n")
        result = self.run_check()
        self.assertEqual(result.returncode, 1)
        self.assertIn("docs/missing.md", result.stdout)

    def test_chinese_document_paths(self):
        self.write("docs/决策记录/0001-服务协作.md", "# 服务协作\n")
        self.write("AGENTS.md", "见 `docs/决策记录/0001-服务协作.md`\n")
        self.commit()
        self.assertEqual(self.run_check().returncode, 0, self.run_check().stdout)
        self.write("docs/架构.md", "见 `docs/决策记录/0002-不存在.md`\n")
        result = self.run_check()
        self.assertEqual(result.returncode, 1)
        self.assertIn("0002-不存在.md", result.stdout)

    def test_removed_top_level_directory_is_detected(self):
        self.write("local-env/dev.sh", "echo\n")
        self.write("AGENTS.md", "运行 `local-env/dev.sh`\n")
        self.commit()
        os.remove(os.path.join(self.tmp.name, "local-env/dev.sh"))
        os.rmdir(os.path.join(self.tmp.name, "local-env"))
        self.git("add", "-A")
        self.assertEqual(self.run_check().returncode, 1)

    def test_long_line_cannot_bypass_line_budget(self):
        self.write("AGENTS.md", "a" * 600 + "\n")
        self.assertEqual(self.run_check().returncode, 1)

    def test_baseline_allows_old_but_blocks_growth_and_new(self):
        self.write("AGENTS.md", "行\n" * 200)
        self.assertEqual(self.run_check("--write-baseline").returncode, 0)
        self.assertEqual(self.run_check().returncode, 0)
        self.write("AGENTS.md", "行\n" * 201)
        self.assertEqual(self.run_check().returncode, 1)
        self.write("AGENTS.md", "行\n" * 200 + "`docs/new-missing.md`\n")
        self.assertEqual(self.run_check().returncode, 1)

    def use_map(self):
        self.write("knowledge-map.json", json.dumps(
            {"map": [{"name": "支付", "code": ["src/pay/*"], "docs": ["docs/pay.md"]}]}, ensure_ascii=False))
        self.commit()

    def test_changed_code_without_doc_fails_until_doc_updated(self):
        self.use_map()
        self.write("src/pay/a.py", "x = 2\n")
        result = self.run_check("--changed", "HEAD")
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("对应文档未改", result.stdout)
        self.write("docs/pay.md", "已更新\n")
        self.assertEqual(self.run_check("--changed", "HEAD").returncode, 0)

    def test_deleting_doc_does_not_count_as_update(self):
        self.use_map()
        self.write("src/pay/a.py", "x = 2\n")
        os.remove(os.path.join(self.tmp.name, "docs/pay.md"))
        self.write("AGENTS.md", "地图\n")
        self.git("add", "-A")
        result = self.run_check("--staged")
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("对应文档未改", result.stdout)

    def test_staged_waiver_from_message_file(self):
        self.use_map()
        self.write("src/pay/a.py", "x = 2\n")
        self.git("add", "-A")
        self.assertEqual(self.run_check("--staged").returncode, 1)
        for text, code in [
            ("改名\n\n文档无需更新（支付）：只重命名内部变量，行为不变\n", 0),
            ("改名\n\n文档无需更新(支付): 只重命名内部变量，行为不变\n", 0),
            ("改名\n\n文档无需更新（支付）：无\n", 1),
            ("改名\n\n文档无需更新（支付）：\n", 1),
            ("改名\n\n# 文档无需更新（支付）：这一行是注释不算数\n", 1),
            ("改名\n\n文档无需更新（全部）：只重命名内部变量，行为不变\n", 1),
        ]:
            self.write(".git/MSG", text)
            result = self.run_check("--staged", "--message-file", ".git/MSG")
            self.assertEqual(result.returncode, code, text + result.stdout)

    def test_range_waiver_comes_from_commit_message(self):
        self.use_map()
        self.write("src/pay/a.py", "x = 2\n")
        self.git("add", "-A")
        self.git("commit", "-qm", "改名", "-m", "文档无需更新（支付）：只重命名内部变量，行为不变")
        result = self.run_check("--changed", "HEAD~1")
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn("请人复核", result.stdout)

    def test_new_unregistered_module_fails(self):
        self.use_map()
        self.write("新模块/b.rs", "fn b() {}\n")
        result = self.run_check("--changed", "HEAD")
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("没有登记", result.stdout)

    def test_code_without_any_map_is_not_silently_passed(self):
        self.write("src/pay/a.py", "x = 2\n")
        self.assertEqual(self.run_check("--changed", "HEAD").returncode, 1)

    def test_entry_registered_as_needing_no_docs(self):
        self.write("knowledge-map.json", json.dumps(
            {"map": [{"name": "工具脚本", "code": ["src/*"], "docs": [], "reason": "内部脚本，无业务行为"}]},
            ensure_ascii=False))
        self.commit()
        self.write("src/pay/a.py", "x = 2\n")
        self.assertEqual(self.run_check("--changed", "HEAD").returncode, 0)

    def test_invalid_map_is_rejected(self):
        self.write("knowledge-map.json", json.dumps({"map": [{"name": "a", "code": ["src/*"], "docs": []}]}))
        self.assertEqual(self.run_check("--changed", "HEAD").returncode, 2)

    def test_map_change_is_flagged_for_review(self):
        self.use_map()
        self.write("knowledge-map.json", json.dumps({"map": [], "ignore_code": ["src/*"]}))
        result = self.run_check("--changed", "HEAD")
        self.assertIn("需要人审", result.stdout)

    def test_commit_msg_hook_blocks_real_commit(self):
        self.use_map()
        hook = os.path.join(self.tmp.name, ".githooks/commit-msg")
        self.write(".githooks/commit-msg",
                   f'#!/bin/sh\nexec "{sys.executable}" "{SCRIPT}" --staged --message-file "$1"\n')
        os.chmod(hook, 0o755)
        self.commit()  # 这一步用 core.hooksPath=/dev/null，不触发 hook
        self.write("src/pay/a.py", "x = 2\n")
        self.git("add", "-A")
        command = ["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                   "-c", "core.hooksPath=.githooks", "commit", "-q", "-m", "改支付"]
        blocked = subprocess.run(command, cwd=self.tmp.name, capture_output=True, text=True)
        self.assertNotEqual(blocked.returncode, 0, blocked.stdout + blocked.stderr)
        allowed = subprocess.run(command + ["-m", "文档无需更新（支付）：只重命名内部变量，行为不变"],
                                 cwd=self.tmp.name, capture_output=True, text=True)
        self.assertEqual(allowed.returncode, 0, allowed.stdout + allowed.stderr)

    def test_broken_config_is_reported(self):
        self.write("knowledge-map.json", "{")
        self.assertEqual(self.run_check().returncode, 2)


if __name__ == "__main__":
    unittest.main()
