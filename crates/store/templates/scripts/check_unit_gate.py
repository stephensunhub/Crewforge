#!/usr/bin/env python3
"""单元测试门禁还是“待定”时，仓库里一旦有代码就失败。还没有代码的新项目通过。只用标准库，需要 git。

给从空仓库起步的项目用：入口脚本不必默认失败，也不会在有了代码后空跑通过。
代码的识别方式沿用 check_knowledge.py（扩展名、extra_code_extensions、ignore_code），不算检查脚本自己。
退出码：0 通过；1 失败；2 配置无法读取。
"""
import os
import sys

sys.dont_write_bytecode = True
from check_knowledge import git, is_code, load  # noqa: E402


def main():
    os.chdir(git("rev-parse", "--show-toplevel")[0])
    unit = load("quality-gates.json", {}).get("gates", {}).get("unit", {})
    if unit.get("status") != "待定":
        return 0
    config = load("knowledge-map.json", {})
    files = set(git("ls-files")) | set(git("ls-files", "--others", "--exclude-standard"))
    code = sorted(f for f in files
                  if not f.startswith(("scripts/crewforge/", "agent-playbook/")) and os.path.isfile(f) and is_code(f, config))
    if not code:
        print("单元测试门禁待定：仓库里还没有代码。")
        return 0
    print(f"✗ 已经有代码（{code[0]} 等 {len(code)} 个文件），单元测试门禁还是待定。"
          "把测试命令接进 scripts/check，并在 quality-gates.json 把 unit 标为已接入。")
    return 1


if __name__ == "__main__":
    sys.exit(main())
