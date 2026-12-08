#!/usr/bin/env python3
"""单元测试门禁还是“待定”时，仓库里一旦有代码就失败。没有代码的新项目通过。

代码的识别方式沿用 agent-playbook 的 check_knowledge.py（扩展名和 ignore_code）。
退出码：0 通过；1 失败；2 配置无法读取。
"""
import os
import sys

sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "agent-playbook", "scripts"))
from check_knowledge import git, is_code, load  # noqa: E402

OWN = {"scripts/check_links.py", "scripts/check_unit_gate.py"}


def main():
    os.chdir(git("rev-parse", "--show-toplevel")[0])
    unit = load("quality-gates.json", {}).get("gates", {}).get("unit", {})
    if unit.get("status") != "待定":
        return 0
    config = load("knowledge-map.json", {})
    files = set(git("ls-files")) | set(git("ls-files", "--others", "--exclude-standard"))
    code = sorted(f for f in files - OWN if os.path.isfile(f) and is_code(f, config))
    if not code:
        print("单元测试门禁待定：仓库里还没有代码。")
        return 0
    print(f"✗ 已经有代码（{code[0]} 等 {len(code)} 个文件），单元测试门禁还是待定。"
          "把测试命令接进 scripts/check，并在 quality-gates.json 把 unit 标为已接入。")
    return 1


if __name__ == "__main__":
    sys.exit(main())
