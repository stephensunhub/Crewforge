#!/usr/bin/env python3
"""check_links.py 和 check_unit_gate.py 的自测：证明每类问题真的能拦住。运行：python3 test_spec_checks.py"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
CASE = "## C-退款-001 七天内可退款\n类型：集成　验证：自动　需求：001\n\n当支付不超过 7 天时，系统应当允许退款。\n"


class SpecChecksTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        subprocess.run(["git", "init", "-q"], cwd=self.tmp.name, check=True, capture_output=True)
        # 按装进项目后的位置放脚本
        target = os.path.join(self.tmp.name, "agent-playbook", "scripts")
        os.makedirs(target)
        for name in ("check_knowledge.py", "check_links.py", "check_unit_gate.py"):
            shutil.copy(os.path.join(HERE, name), target)
        self.write("docs/用例/退款.md", CASE)
        self.write("docs/需求/001-退款.md", "改动用例：C-退款-001\n[用例](../用例/退款.md)\n")
        self.write("docs/任务/001-退款.md", "- [ ] 退款申请（C-退款-001）\n")
        self.write("docs/bug/B001-重复退款.md", "用例：C-退款-001\n")
        self.gates("待定")

    def write(self, path, text):
        full = os.path.join(self.tmp.name, path)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, "w", encoding="utf-8") as fh:
            fh.write(text)

    def gates(self, status):
        self.write("quality-gates.json", json.dumps({"gates": {"unit": {"status": status}}}, ensure_ascii=False))

    def run_script(self, name):
        script = os.path.join(self.tmp.name, "agent-playbook", "scripts", name)
        # 从子目录运行，确认按仓库根目录检查
        return subprocess.run([sys.executable, "-B", script], cwd=os.path.join(self.tmp.name, "docs"),
                              capture_output=True, text=True)

    def links_fail_with(self, text):
        result = self.run_script("check_links.py")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn(text, result.stdout)

    def test_consistent_documents_pass(self):
        result = self.run_script("check_links.py")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_unknown_case_reference_fails(self):
        self.write("docs/任务/001-退款.md", "- [ ] 退款申请（C-退款-999）\n")
        self.links_fail_with("C-退款-999")

    def test_case_without_type_line_fails(self):
        self.write("docs/用例/退款.md", "## C-退款-001 七天内可退款\n\n正文\n")
        self.links_fail_with("标题下一行")

    def test_duplicate_case_id_fails(self):
        self.write("docs/用例/订单.md", CASE)
        self.links_fail_with("重复")

    def test_bug_without_case_fails(self):
        self.write("docs/bug/B002-其他.md", "现象\n")
        self.links_fail_with("没有写它对应的用例")

    def test_task_without_requirement_fails(self):
        self.write("docs/任务/002-没有需求.md", "- [ ] 事项\n")
        self.links_fail_with("编号 002")

    def test_dead_relative_link_fails(self):
        self.write("docs/需求/001-退款.md", "[缺失](../技术设计/没有.md)\n")
        self.links_fail_with("链接指向不存在的文件")

    def test_maps_in_the_fixed_format_pass(self):
        self.write("docs/技术地图.md", "| 模块 | 负责 | 不负责 | 允许依赖 |\n|---|---|---|---|\n| src | 退款 | 打款 | — |\n")
        self.write("docs/业务地图.md", "## 功能\n\n- 退款 → [用例](用例/退款.md)\n")
        result = self.run_script("check_links.py")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_technical_map_without_module_table_fails(self):
        self.write("docs/技术地图.md", "| 模块 | 职责 |\n|---|---|\n| src | 退款 |\n")
        self.links_fail_with("docs/技术地图.md 格式认不出")

    def test_business_map_without_feature_section_fails(self):
        self.write("docs/业务地图.md", "| 功能 | 现状 |\n|---|---|\n")
        self.links_fail_with("docs/业务地图.md 格式认不出")

    def test_unit_gate_passes_without_code(self):
        result = self.run_script("check_unit_gate.py")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_unit_gate_fails_once_code_exists(self):
        self.write("src/a.py", "x = 1\n")
        result = self.run_script("check_unit_gate.py")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("src/a.py", result.stdout)

    def test_unit_gate_passes_after_it_is_wired(self):
        self.write("src/a.py", "x = 1\n")
        self.gates("已接入")
        self.assertEqual(self.run_script("check_unit_gate.py").returncode, 0)


if __name__ == "__main__":
    unittest.main()
