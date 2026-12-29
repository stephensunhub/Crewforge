#!/usr/bin/env python3
"""检查项目里给 AI 看的知识文件。只用标准库，需要 git。

  check_knowledge.py                    检查体积和失效路径（基线内的问题放行）
  check_knowledge.py --write-baseline   把当前问题记为基线（接管老项目时用，之后只拦新增）
  check_knowledge.py --changed <基准>   另外做对齐检查：与基准相比的全部改动（用于 CI 和任务收尾）
  check_knowledge.py --staged --message-file <文件>
                                        对暂存区做对齐检查（用于 commit-msg hook）

对齐检查在以下情况失败：改了登记过的代码、对应文档没改且没有合格豁免；
改动的代码文件没有登记在 map 里；豁免写了不存在的名称。
豁免是提交说明里单独的一行：文档无需更新（名称）：具体原因

配置：项目根目录的 knowledge-map.json（可选）。基线：knowledge-baseline.json。
退出码：0 通过；1 有新问题；2 用法或配置错误。
局限：只查反引号里带 / 的路径；只知道文档有没有改，不判断改得对不对。
--changed 范围内任一提交的豁免对整个范围生效。只按扩展名识别代码文件。
"""
import argparse
import fnmatch
import json
import os
import re
import subprocess
import sys

CONFIG, BASELINE = "knowledge-map.json", "knowledge-baseline.json"
ENTRY_NAMES = {"AGENTS.md", "CLAUDE.md"}
CODE_EXTENSIONS = {
    ".rs", ".java", ".kt", ".kts", ".scala", ".go", ".py", ".rb", ".php", ".cs", ".c", ".h", ".cc",
    ".cpp", ".hpp", ".m", ".mm", ".swift", ".dart", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs",
    ".vue", ".svelte", ".sql", ".proto",
}
WAIVER = re.compile(r"^\s*文档无需更新\s*[（(]([^（()）]+)[）)]\s*[:：](.*)$")
MIN_REASON = 6


# 这些目录里的不算项目自己的内容：Crewforge 的检查脚本，和还没迁移的项目里的旧框架副本
OWN = ("scripts/crewforge/", "agent-playbook/")

def git(*args):
    out = subprocess.run(["git", "-c", "core.quotepath=false", *args], capture_output=True, text=True)
    if out.returncode != 0:
        print(f"git {' '.join(args)} 失败：{out.stderr.strip()}", file=sys.stderr)
        sys.exit(2)
    return [line for line in out.stdout.splitlines() if line]


def match(path, patterns):
    return any(fnmatch.fnmatch(path, p) for p in patterns)


def budget_for(path):
    """返回 (行数, 字符数) 预算；None 表示不限。"""
    parts = path.split("/")
    if parts[-1] in ENTRY_NAMES:
        return (150, 8000) if len(parts) == 1 else (100, 5000)
    if parts[0] == "rules" or "/.claude/rules/" in f"/{path}":
        return (100, 5000)
    if parts[-1] == "SKILL.md":
        return (200, None)
    return None


def knowledge_files(files, ignore):
    for f in files:
        if not f.endswith(".md") or match(f, ignore) or f.startswith(OWN):
            continue
        if budget_for(f) or f.startswith(("docs/", "skills/")):
            if os.path.isfile(f) and not os.path.islink(f):
                yield f


def find_paths(line, top_level):
    """取反引号里看起来像仓库路径的内容。只认以现有顶层目录或常见知识目录开头的，减少误报。"""
    for token in re.findall(r"`([^`\n]+)`", line):
        if "/" not in token or re.search(r"[\s<>*{}$…]|\.\.\.|://", token):
            continue
        token = re.split(r"[#:]", token)[0].rstrip("/")
        if token.startswith(("./", "../")) or token.split("/")[0] in top_level:
            yield token


def check(files, config):
    problems = {}  # 稳定的键 -> 给人看的说明
    top_level = {f.split("/")[0] for f in files if "/" in f} | {"docs", "rules", "skills", "scripts"}
    # 历史里出现过的顶层目录也算：整个目录被删后，指向它的引用仍要能发现
    top_level |= {p.split("/")[0] for p in git("log", "--all", "--name-only", "--pretty=format:") if "/" in p}
    external = tuple(config.get("external_prefixes", []))
    overrides = config.get("budgets", {})
    for f in knowledge_files(files, config.get("ignore", [])):
        with open(f, encoding="utf-8", errors="replace") as fh:
            text = fh.read()
        lines = text.splitlines()
        budget = budget_for(f)
        if budget:
            limits = {"lines": budget[0], "chars": budget[1], "line_chars": 500, **overrides.get(f, {})}
            actual = {"lines": len(lines), "chars": len(text), "line_chars": max(map(len, lines), default=0)}
            labels = {"lines": "行数", "chars": "字符数", "line_chars": "最长行字符数"}
            for key, limit in limits.items():
                if limit and actual[key] > limit:
                    problems[f"budget:{key}:{f}"] = (
                        actual[key],
                        f"{f} {labels[key]} {actual[key]}，超过预算 {limit}。先删除、合并或改为按需加载。")
        for number, line in enumerate(lines, 1):
            for p in find_paths(line, top_level):
                if external and p.startswith(external):
                    continue
                here = os.path.normpath(os.path.join(os.path.dirname(f), p))
                if not os.path.exists(p) and not os.path.exists(here):
                    problems.setdefault(
                        f"path:{f}:{p}",
                        (1, f"{f}:{number} 引用的路径不存在：{p}。改正引用；历史记录可在 {CONFIG} 的 ignore 中排除。"))
    return problems


def load_rules(config):
    """校验对应关系配置。配置写错必须报错，不能悄悄变成不检查。"""
    rules, names = config.get("map", []), set()
    for rule in rules:
        name = rule.get("name") if isinstance(rule, dict) else None
        code, docs = (rule.get("code"), rule.get("docs", [])) if name else (None, None)
        problem = None
        if not name or name in names:
            problem = "每项要有不重复的 name"
        elif not isinstance(code, list) or not code or not isinstance(docs, list):
            problem = f"{name}：code 必须是非空列表，docs 必须是列表"
        elif not docs and not str(rule.get("reason", "")).strip():
            problem = f"{name}：不需要文档时 docs 留空，并用 reason 写明原因"
        if problem:
            print(f"{CONFIG} 的 map 配置有误：{problem}", file=sys.stderr)
            sys.exit(2)
        names.add(name)
    return rules


def collect_changes(base, staged):
    """返回 (改动的文件, 其中删除的文件, 提交说明)。"""
    if staged:
        rows = git("diff", "--cached", "--name-status", "--no-renames")
        untracked, messages = [], ""
    else:
        merge_base = git("merge-base", base, "HEAD")[0]
        # 与基准比较，包含未提交的改动和未跟踪的新文件
        rows = git("diff", "--name-status", "--no-renames", merge_base)
        untracked = git("ls-files", "--others", "--exclude-standard")
        messages = "\n".join(git("log", "--format=%B", f"{merge_base}..HEAD"))
    changed, deleted = set(untracked), set()
    for row in rows:
        status, path = row.split("\t", 1)
        changed.add(path)
        if status == "D":
            deleted.add(path)
    return changed, deleted, messages


def is_code(path, config):
    extensions = CODE_EXTENSIONS | set(config.get("extra_code_extensions", []))
    return (os.path.splitext(path)[1] in extensions
            and not path.startswith(OWN)
            and not match(path, config.get("ignore_code", [])))


def align(changed, deleted, messages, config):
    """返回 (失败, 已豁免, 需要人看的提示)。"""
    rules = load_rules(config)
    errors, waived, notes = [], [], []
    waivers = {}
    for line in messages.splitlines():
        found = WAIVER.match(line)
        if found:
            waivers[found.group(1).strip()] = found.group(2).strip()
    for name in sorted(set(waivers) - {r["name"] for r in rules}):
        errors.append(f"豁免写的“{name}”不在 {CONFIG} 的 map 里。请使用已登记的 name。")

    unmapped = sorted(c for c in changed - deleted
                      if is_code(c, config) and not any(match(c, r["code"]) for r in rules))
    if unmapped:
        more = f" 等 {len(unmapped)} 个文件" if len(unmapped) > 1 else ""
        errors.append(f"代码没有登记对应文档：{unmapped[0]}{more}。在 {CONFIG} 的 map 中登记；"
                      "确实不需要文档的，docs 留空并写 reason。")

    for rule in rules:
        name = rule["name"]
        hit = sorted(c for c in changed if match(c, rule["code"]) and not c.startswith(OWN))
        if not hit or not rule.get("docs"):
            continue
        # 删掉文档不算更新
        if any(match(c, rule["docs"]) for c in changed - deleted):
            continue
        reason = waivers.get(name)
        if reason is not None and len(reason) >= MIN_REASON:
            waived.append(f"{name}：{reason}")
            continue
        short = "（豁免原因太短）" if reason is not None else ""
        errors.append(f"{name}：改了 {hit[0]} 等 {len(hit)} 个文件，对应文档未改：{', '.join(rule['docs'])}{short}。"
                      f"请在同一批改动里更新文档；确实无需更新，在提交说明里单独写一行：文档无需更新（{name}）：具体原因")

    for guard in (CONFIG, BASELINE):
        if guard in changed:
            notes.append(f"{guard} 有改动。它决定检查范围，需要人审。")
    return errors, waived, notes


def load(path, default):
    if not os.path.exists(path):
        return default
    try:
        with open(path, encoding="utf-8") as fh:
            return json.load(fh)
    except (json.JSONDecodeError, OSError) as error:
        print(f"无法读取 {path}：{error}", file=sys.stderr)
        sys.exit(2)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--write-baseline", action="store_true")
    scope = parser.add_mutually_exclusive_group()
    scope.add_argument("--changed", metavar="基准")
    scope.add_argument("--staged", action="store_true")
    parser.add_argument("--message-file", help="提交说明文件，从中读取豁免")
    args = parser.parse_args()
    message_file = os.path.abspath(args.message_file) if args.message_file else None

    os.chdir(git("rev-parse", "--show-toplevel")[0])
    config = load(CONFIG, {})
    files = sorted(set(git("ls-files")) | set(git("ls-files", "--others", "--exclude-standard")))
    problems = check(files, config)

    if args.write_baseline:
        with open(BASELINE, "w", encoding="utf-8") as fh:
            json.dump({k: v[0] for k, v in sorted(problems.items())}, fh, ensure_ascii=False, indent=2)
        print(f"已写入基线 {BASELINE}：{len(problems)} 项。基线只应减少，增加需要人批准。")
        return 0

    baseline = load(BASELINE, {})
    # 体积类问题：基线内也不允许继续变大
    new = [message for key, (value, message) in problems.items() if key not in baseline or value > baseline[key]]
    for message in new:
        print(f"✗ {message}")
    failures = len(new)
    if args.staged and os.path.exists(git("rev-parse", "--git-path", "MERGE_HEAD")[0]):
        print("! 正在合并提交，跳过暂存区对齐检查；请由 CI 的 --changed 检查。")
    elif args.changed or args.staged:
        changed, deleted, messages = collect_changes(args.changed, args.staged)
        if message_file:
            with open(message_file, encoding="utf-8") as fh:
                # git 会把 # 开头的行从提交说明里去掉
                messages += "\n" + "".join(line for line in fh if not line.startswith("#"))
        errors, waived, notes = align(changed, deleted, messages, config)
        for error in errors:
            print(f"✗ {error}")
        for item in waived:
            print(f"! 已豁免，请人复核：{item}")
        for note in notes:
            print(f"! {note}")
        failures += len(errors)
        print(f"对齐检查：未通过 {len(errors)} 项，豁免 {len(waived)} 项。")
    fixed = len(set(baseline) - set(problems))
    if fixed:
        print(f"基线中有 {fixed} 项已修复，可用 --write-baseline 收紧基线。")
    print(f"新问题 {len(new)} 项，基线内放行 {len(problems) - len(new)} 项。")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
