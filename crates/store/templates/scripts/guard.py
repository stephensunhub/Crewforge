#!/usr/bin/env python3
"""规则守卫：拦住明显削弱测试的改动，提示需要人审的门禁改动。只用标准库，需要 git。

  guard.py                                      只检查跳过登记有没有过期或写错
  guard.py --staged [--message-file <文件>]      检查暂存区（commit-msg hook）
  guard.py --changed <基准> [--message-file ...] 检查与基准相比的全部改动（CI、任务收尾）

失败：新增了跳过或只跑部分测试的标记且没有登记；删除测试文件且没有豁免。
提示：门禁相关文件有改动，需要人审（加 --fail-on-protected 时按失败处理）。

跳过登记写在 quality-gates.json 的 skips，每项含 path、reason、owner、until（YYYY-MM-DD）。
删除测试的豁免是提交说明里单独一行：删除测试（文件路径）：具体原因

局限：按文本和文件名识别。查不出放宽断言、清空测试内容、删除代码文件内的单个测试。
--changed 范围内任一提交的删除豁免对整个范围生效。
"""
import argparse
import datetime
import os
import re
import sys

sys.dont_write_bytecode = True
from check_knowledge import CODE_EXTENSIONS, MIN_REASON, git, load, match  # noqa: E402

CONFIG = "quality-gates.json"
SKIP_MARKERS = [
    r"@Disabled\b", r"@Ignore\b", r"#\[ignore\b", r"@pytest\.mark\.(skip|xfail)", r"@unittest\.skip",
    r"\bpytest\.skip\(", r"\b(it|test|describe)\.(skip|only|todo)\b", r"\b(xit|xdescribe|fit|fdescribe)\(",
    r"\bt\.Skip(Now|f)?\(", r"\bskip\s*:\s*(true|['\"])", r"\btodo\s*:\s*(true|['\"])", r"\bXCTSkip",
]
TEST_PATHS = [
    "test/*", "tests/*", "*/test/*", "*/tests/*", "e2e/*", "integration_test/*", "*/integration_test/*",
    "*Test.java", "*Tests.java", "*Test.kt", "*Tests.swift", "*_test.go", "*_test.py", "test_*.py",
    "*/test_*.py", "*_test.dart", "*.test.*", "*.spec.*",
]
PROTECTED = [
    "quality-gates.json", "knowledge-map.json", "knowledge-baseline.json", "links-baseline.json", 
    "scripts/*", "Makefile", ".githooks/*", ".github/*", ".gitlab-ci.yml", "*ArchitectureTest*",
    "rules/*", "CODEOWNERS",
]
WAIVER = re.compile(r"^\s*删除测试\s*[（(](.+)[）)]\s*[:：](.*)$")


def is_test(path, config):
    extensions = CODE_EXTENSIONS | set(config.get("extra_code_extensions", []))
    return os.path.splitext(path)[1] in extensions and match(path, TEST_PATHS + config.get("test_paths", []))


def check_skips(config):
    """返回 (有效登记的路径, 错误)。"""
    valid, errors = set(), []
    for item in config.get("skips", []):
        path = str(item.get("path", "")).strip()
        missing = [k for k in ("path", "reason", "owner", "until") if not str(item.get(k, "")).strip()]
        if missing:
            errors.append(f"跳过登记 {path or '(无路径)'} 缺少：{'、'.join(missing)}。")
            continue
        try:
            until = datetime.date.fromisoformat(item["until"])
        except ValueError:
            errors.append(f"跳过登记 {path}：until 要写成 YYYY-MM-DD。")
            continue
        if until < datetime.date.today():
            errors.append(f"跳过登记 {path} 已于 {until} 到期（负责人 {item['owner']}）。恢复测试，或经人审批后续期。")
        else:
            valid.add(path)
    return valid, errors


def diff_args(base, staged):
    if staged:
        return ["--cached"]
    return [git("merge-base", base, "HEAD")[0]]


def changed_files(base, staged):
    """返回 [(状态, 旧路径, 新路径)]。识别改名，避免把移动测试当成删除。"""
    rows = []
    for row in git("diff", "--name-status", "-M", *diff_args(base, staged)):
        parts = row.split("\t")
        rows.append((parts[0][0], parts[1], parts[-1]))
    if not staged:
        rows += [("A", p, p) for p in git("ls-files", "--others", "--exclude-standard")]
    return rows


def added_lines(base, staged, status, old, new):
    if not staged and status == "A" and not git("ls-files", "--", new):
        with open(new, encoding="utf-8", errors="replace") as fh:
            return fh.read().splitlines()
    paths = [old, new] if old != new else [new]
    diff = git("diff", "-U0", "-M", "--no-color", *diff_args(base, staged), "--", *paths)
    result, in_hunk = [], False
    for line in diff:
        if line.startswith("diff --git"):
            in_hunk = False
        elif line.startswith("@@"):
            in_hunk = True
        elif in_hunk and line.startswith("+"):
            result.append(line[1:])
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    scope = parser.add_mutually_exclusive_group()
    scope.add_argument("--changed", metavar="基准")
    scope.add_argument("--staged", action="store_true")
    parser.add_argument("--message-file")
    parser.add_argument("--fail-on-protected", action="store_true")
    args = parser.parse_args()
    message_file = os.path.abspath(args.message_file) if args.message_file else None

    os.chdir(git("rev-parse", "--show-toplevel")[0])
    config = load(CONFIG, {})
    registered, errors = check_skips(config)
    protected_hits, waived = [], []

    if args.changed or args.staged:
        messages = ""
        if args.changed:
            merge_base = git("merge-base", args.changed, "HEAD")[0]
            messages = "\n".join(git("log", "--format=%B", f"{merge_base}..HEAD"))
        if message_file:
            with open(message_file, encoding="utf-8") as fh:
                messages += "\n" + "".join(line for line in fh if not line.startswith("#"))
        waivers = {}
        for line in messages.splitlines():
            found = WAIVER.match(line)
            if found and len(found.group(2).strip()) >= MIN_REASON:
                waivers[found.group(1).strip()] = found.group(2).strip()

        markers = [re.compile(p) for p in SKIP_MARKERS + config.get("skip_markers", [])]
        extensions = CODE_EXTENSIONS | set(config.get("extra_code_extensions", []))
        ignored = config.get("guard_ignore", [])
        for status, old, new in changed_files(args.changed, args.staged):
            for path in {old, new}:
                if match(path, PROTECTED + config.get("protected", [])):
                    protected_hits.append(path)
            if new.startswith(("scripts/crewforge/", "agent-playbook/")) or match(new, ignored):
                continue
            # 删除，或改名后不再被识别为测试
            removed = old if (status == "D" or (status == "R" and not is_test(new, config))) else None
            if removed and is_test(removed, config):
                if removed in waivers:
                    waived.append(f"删除测试 {removed}：{waivers[removed]}")
                else:
                    errors.append(f"删除或移出了测试文件：{removed}。恢复它；确需删除，在提交说明里单独写一行："
                                  f"删除测试（{removed}）：具体原因")
            if status == "D" or os.path.splitext(new)[1] not in extensions or new in registered:
                continue
            for line in added_lines(args.changed, args.staged, status, old, new):
                if any(m.search(line) for m in markers):
                    errors.append(f"{new} 新增了跳过或只跑部分测试的写法：{line.strip()[:120]}。"
                                  f"去掉它；确需跳过，在 {CONFIG} 的 skips 里登记原因、负责人和到期日，经人审批。")

    for path in sorted(set(protected_hits)):
        message = f"门禁相关文件有改动，需要人审：{path}"
        if args.fail_on_protected:
            errors.append(message)
        else:
            print(f"! {message}")
    for item in waived:
        print(f"! 已豁免，请人复核：{item}")
    for path in sorted(registered):
        print(f"! 登记中的跳过：{path}")
    for error in errors:
        print(f"✗ {error}")
    scope_text = "改动检查" if (args.changed or args.staged) else "仅检查跳过登记，未检查改动"
    print(f"规则守卫（{scope_text}）：失败 {len(errors)} 项。")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
