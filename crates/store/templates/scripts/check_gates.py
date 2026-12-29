#!/usr/bin/env python3
"""核对五类质量门禁（unit、arch、guard、e2e、ci）的接入情况。只用标准库，需要 git。

  check_gates.py                         只检查配置和接线，不执行任何测试
  check_gates.py --run unit arch         另外实际执行这些门禁的命令
  check_gates.py --require unit e2e      这些门禁不允许处于“待定”（合并前、发版前用）

配置：项目根目录的 quality-gates.json。退出码：0 通过；1 有失败；2 用法或配置无法读取。
局限：接线检查是文本匹配，能发现漏接和常见的吞错写法，证明不了脚本逻辑正确。
“注入验证”是人或 agent 填写的声明，本脚本不核实。
"""
import argparse
import datetime
import json
import os
import re
import subprocess
import sys

sys.dont_write_bytecode = True
from check_knowledge import git, load  # noqa: E402

CONFIG = "quality-gates.json"
GATES = ("unit", "arch", "guard", "e2e", "ci")
NEEDS_COUNT = ("unit", "e2e")
SWALLOW = re.compile(r"\|\|\s*(true\b|:(\s|$)|exit\s+0\b|echo\b)|continue-on-error:\s*true|\bset\s+\+e\b")


def code_lines(path):
    """去掉整行注释后的内容。"""
    with open(path, encoding="utf-8", errors="replace") as fh:
        return [line for line in fh.read().splitlines() if not line.lstrip().startswith(("#", "//"))]


def text_of(gate, key):
    return str(gate.get(key, "")).strip()


def calls_script(line, script):
    """这一行是否调用了这个脚本。名字相近的其他文件不算。"""
    return re.search(rf"(?<![\w./-])(?:\./)?{re.escape(script)}(?![\w./-])", line) is not None


def check_script(path, errors, label):
    lines = code_lines(path)
    for line in lines:
        if SWALLOW.search(line):
            errors.append(f"{label}：{path} 里有吞掉失败的写法：{line.strip()}。让失败原样传出。")
    with open(path, "rb") as fh:
        first = fh.readline()
    if first.startswith(b"#!") and re.search(rb"\b(ba|z|da)?sh\b", first):
        if not any(re.match(r"\s*set\s+-[a-z]*e", line) for line in lines):
            errors.append(f"{label}：{path} 是 shell 脚本但没有 set -e，中间步骤失败会被忽略。")
    return lines


def check_wired(name, gate, errors):
    command, entry = text_of(gate, "command"), text_of(gate, "entry")
    if not command or not entry:
        errors.append(f"{name}：已接入必须填 command 和 entry。")
        return
    if not os.path.isfile(entry):
        errors.append(f"{name}：入口 {entry} 不存在。")
        return
    if os.path.basename(entry) != "Makefile" and not os.access(entry, os.X_OK):
        errors.append(f"{name}：入口 {entry} 没有可执行权限。")
    if not any(command in line for line in check_script(entry, errors, name)):
        errors.append(f"{name}：入口 {entry} 里找不到命令“{command}”，门禁没有接进入口。")
    if name in NEEDS_COUNT:
        pattern = text_of(gate, "count_pattern")
        try:
            if not pattern or re.compile(pattern).groups != 1:
                errors.append(f"{name}：必须填 count_pattern（正则，唯一的捕获组是执行的测试数），用来拒绝零测试通过。")
        except re.error as error:
            errors.append(f"{name}：count_pattern 不是合法正则：{error}")


def check_ci(gates, errors):
    gate = gates["ci"]
    files, calls = gate.get("files") or [], gate.get("calls") or []
    if not files or not calls:
        errors.append("ci：已接入必须填 files（CI 配置文件）和 calls（CI 调用的项目脚本）。")
        return
    lines = []
    for path in files:
        if not os.path.isfile(path):
            errors.append(f"ci：{path} 不存在。")
            continue
        lines += check_script(path, errors, "ci")
    reachable = set()
    for call in calls:
        if not any(calls_script(line, call) for line in lines):
            errors.append(f"ci：CI 配置里没有调用 {call}。")
            continue
        reachable.add(call)
        if os.path.isfile(call):
            body = check_script(call, errors, "ci")
            # 只展开一层：被调用脚本里再调用的入口也算进了 CI
            reachable |= {g.get("entry") for g in gates.values()
                          if g.get("entry") and any(calls_script(line, g["entry"]) for line in body)}
    for name, other in gates.items():
        if name != "ci" and other.get("status") == "已接入":
            if other.get("entry") not in reachable and not text_of(other, "outside_ci"):
                errors.append(f"{name}：CI 没有运行它的入口。接进 CI，或用 outside_ci 写明为什么不在 CI 跑、由谁何时跑。")


def check_config(config):
    errors, pending, notes = [], [], []
    gates = config.get("gates")
    if not isinstance(gates, dict):
        return [f"{CONFIG} 缺少 gates。"], pending, notes
    for name in GATES:
        gate = gates.get(name)
        if not isinstance(gate, dict):
            errors.append(f"{name}：没有结论。必须是 已接入、待定 或 不适用。")
            continue
        status = gate.get("status")
        if status == "不适用":
            if not text_of(gate, "reason"):
                errors.append(f"{name}：不适用必须写 reason。")
            else:
                notes.append(f"{name} 不适用：{gate['reason']}")
        elif status == "待定":
            if not text_of(gate, "due"):
                errors.append(f"{name}：待定必须写 due（什么时候必须接入）。")
                continue
            date = text_of(gate, "due_date")
            if date:
                try:
                    if datetime.date.fromisoformat(date) < datetime.date.today():
                        errors.append(f"{name}：待定已超过 due_date {date}。")
                except ValueError:
                    errors.append(f"{name}：due_date 要写成 YYYY-MM-DD。")
            pending.append(f"{name} 待定：{gate['due']}")
        elif status == "已接入":
            if not text_of(gate, "injection"):
                errors.append(f"{name}：已接入必须在 injection 里记录一次故意制造失败的验证。")
            if name != "ci":
                check_wired(name, gate, errors)
        else:
            errors.append(f"{name}：status 只能是 已接入、待定、不适用。")
    if all(isinstance(gates.get(n), dict) for n in GATES) and gates["ci"].get("status") == "已接入":
        check_ci(gates, errors)
    return errors, pending, notes


def run_gate(name, gate):
    """实际执行门禁命令，返回错误说明或 None。"""
    result = subprocess.run(gate["command"], shell=True, capture_output=True, text=True, errors="replace")
    output = result.stdout + result.stderr
    count = None
    if name in NEEDS_COUNT:
        count = sum(int(n) for n in re.findall(gate["count_pattern"], output) if n.isdigit())
    suffix = "" if count is None else f"，识别到 {count} 个测试"
    print(f"执行 {name}：{gate['command']} → 退出码 {result.returncode}{suffix}")
    if result.returncode != 0:
        print("\n".join(output.splitlines()[-30:]))
        return f"{name}：命令失败，退出码 {result.returncode}。"
    if count == 0:
        return f"{name}：命令成功但没识别到任何已执行的测试。检查测试是否运行，或 count_pattern 是否匹配输出。"
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--run", nargs="+", default=[], choices=[g for g in GATES if g != "ci"])
    parser.add_argument("--require", nargs="+", default=[], choices=GATES)
    args = parser.parse_args()

    os.chdir(git("rev-parse", "--show-toplevel")[0])
    if not os.path.isfile(CONFIG):
        print(f"✗ 没有 {CONFIG}：质量门禁还没有配置。")
        return 1
    config = load(CONFIG, {})
    errors, pending, notes = check_config(config)
    gates = config.get("gates", {})
    for name in args.require:
        if gates.get(name, {}).get("status") == "待定":
            errors.append(f"{name}：本阶段要求已接入，当前是待定。")

    executed = []
    if args.run and not errors:
        head = subprocess.run(["git", "rev-parse", "--short", "HEAD"], capture_output=True, text=True)
        dirty = "有未提交改动" if git("status", "--porcelain") else "工作区干净"
        print(f"代码版本：{head.stdout.strip() or '尚无提交'}，{dirty}")
        for name in args.run:
            status = gates[name].get("status")
            if status != "已接入":
                errors.append(f"{name}：要求执行，但状态是{status}，没有可执行的内容。")
                continue
            failure = run_gate(name, gates[name])
            executed.append(name)
            if failure:
                errors.append(failure)

    for item in pending + notes:
        print(f"! {item}")
    for error in errors:
        print(f"✗ {error}")
    ran = "、".join(executed) if executed else "无（仅检查配置，未执行任何门禁）"
    print(f"结果：{'失败' if errors else '未发现问题'}；失败 {len(errors)} 项，待定 {len(pending)} 项；本次执行：{ran}")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
