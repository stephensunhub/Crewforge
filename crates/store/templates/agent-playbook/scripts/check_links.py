#!/usr/bin/env python3
"""检查 spec 结构项目里文档之间的链接（见 playbooks/spec.md）。只用标准库，需要 git。

  check_links.py                    检查（基线内的失效链接放行）
  check_links.py --write-baseline   把现有的失效链接记为基线（接管老项目时用，之后只拦新增）

失败：
  - 用例编号重复定义，或标题下一行不是“类型：集成|单元　验证：自动|人工”
  - 需求、任务、bug、业务地图、技术地图、技术设计里引用了不存在的用例编号
  - docs/bug/ 里带编号的 bug（B001-名称.md）文件头没有写“用例：”
  - 任务文件没有同编号的需求文件
  - Markdown 里的相对链接指向不存在的文件
  - 业务地图缺“## 功能”一节，或技术地图缺“模块 | 负责 | 不负责 | 允许依赖”表（有这两个文件且有内容时）
  - docs/设计/ 里带编号的设计（001-名称.md）没有同名的需求文件（一个需求一份设计）
  - 总体设计（docs/技术设计/总体设计.md，有这个文件且有内容时）缺小节，或技术栈、总体架构里没有固定表头的表、表是空的，
    或技术栈表里没有“集成测试”一行（写明像用户一样操作真实产品的方式）
docs/设计/、docs/bug/、docs/任务/ 里不带编号的是普通文档（老项目可能本来就有这些目录），只查链接和用例引用。
代码块和行内代码里的内容不检查。退出码：0 通过；1 有问题；2 用法或配置错误。
基线：links-baseline.json，按“文件 → 链接目标”记个数，不记行号。只收失效链接，其他问题（格式、编号、对应关系）不能放行。
"""
import argparse
import collections
import json
import os
import re
import sys
import urllib.parse

sys.dont_write_bytecode = True
from check_knowledge import git, load  # noqa: E402

BASELINE = "links-baseline.json"

CASE_ID = re.compile(r"(?<![A-Za-z0-9])C-\w[\w-]*?-\d{3,}(?!\d)")
CASE_HEADING = re.compile(r"^##\s+(C-\w[\w-]*?-\d{3,})(?!\d)")
CASE_META = re.compile(r"^类型\s*[:：]\s*(集成|单元)\s+验证\s*[:：]\s*(自动|人工)")
LINK = re.compile(r"\[[^\]\n]*\]\(\s*(<[^>\n]+>|[^)\s]+)[^)\n]*\)")
MAPS = (
    ("docs/技术地图.md", re.compile(r"^\|\s*模块\s*\|\s*负责\s*\|\s*不负责\s*\|\s*允许依赖\s*\|", re.M), "表头为“模块 | 负责 | 不负责 | 允许依赖”的表"),
    ("docs/业务地图.md", re.compile(r"^## 功能\s*$", re.M), "“## 功能”一节"),
)
OVERALL = "docs/技术设计/总体设计.md"
# 技术栈表里必须有的一行：集成测试怎么操作真实的产品
INTEGRATION_ROW = "集成测试"
# (小节, 表头)：表头为空表示这一节只要求有内容
OVERALL_PARTS = (
    ("目标与约束", None),
    ("技术栈", ("项目", "选型", "版本", "原因")),
    ("总体架构", ("部分", "类型", "技术", "负责", "依赖")),
    ("外部依赖", None),
)
REFERENCING = ("docs/需求/", "docs/任务/", "docs/bug/", "docs/技术设计/", "docs/业务地图.md", "docs/技术地图.md")


def markdown_files():
    found = [name for name in ("README.md", "AGENTS.md") if os.path.isfile(name)]
    for folder, _, names in os.walk("docs"):
        found += [os.path.join(folder, n).replace(os.sep, "/") for n in names if n.endswith(".md")]
    return sorted(found)


def prose(path):
    """逐行给出 (行号, 内容)，去掉代码块和行内代码。"""
    fence = None
    with open(path, encoding="utf-8", errors="replace") as fh:
        for number, line in enumerate(fh.read().splitlines(), 1):
            mark = line.lstrip()[:3]
            if fence:
                fence = None if mark == fence else fence
            elif mark in ("```", "~~~"):
                fence = mark
            else:
                yield number, re.sub(r"`[^`]*`", "", line)


def section_of(text, name):
    """“## 名称”到下一个“## ”之间的正文；没有这一节返回 None。"""
    body, inside = [], False
    for line in text.splitlines():
        if line.startswith("## "):
            if inside:
                break
            inside = line.rstrip() == f"## {name}"
        elif inside:
            body.append(line)
    return "\n".join(body) if inside or body else None


def has_table(body, header):
    """这一节里有没有这个表头的表，并且至少有一行内容。"""
    def cells(row):
        return [c.strip() for c in row.strip().strip("|").split("|")]
    rows = [r for r in body.splitlines() if r.lstrip().startswith("|")]
    heads = [i for i, r in enumerate(rows) if cells(r) == list(header)]
    if not heads:
        return False
    return any(any(cells(r)) and not all(re.fullmatch(r":?-+:?", c) for c in cells(r)) for r in rows[heads[0] + 1:])


def overall_problems(text):
    found = []
    for name, header in OVERALL_PARTS:
        body = section_of(text, name)
        if body is None:
            found.append(f"缺少“## {name}”一节")
        elif header is None and not body.strip():
            found.append(f"“## {name}”是空的")
        elif header is not None and not has_table(body, header):
            found.append(f"“## {name}”里没有表头为“{' | '.join(header)}”的表，或表里没有内容")
        elif name == "技术栈" and not has_row(body, INTEGRATION_ROW):
            found.append(f"“## 技术栈”的表里没有“{INTEGRATION_ROW}”一行，或这一行的选型是空的：写明集成测试怎么像用户一样操作真实的产品（网页用浏览器、桌面应用启动真实应用、手机应用用模拟器、命令行和服务起真实进程）")
    return found


def has_row(body, first):
    """表里有没有第一格是 first、第二格不空的一行。"""
    for row in body.splitlines():
        cells = [c.strip() for c in row.strip().strip("|").split("|")]
        if row.lstrip().startswith("|") and len(cells) > 1 and cells[0] == first and cells[1]:
            return True
    return False


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--write-baseline", action="store_true")
    args = parser.parse_args()
    os.chdir(git("rev-parse", "--show-toplevel")[0])
    files = markdown_files()
    errors, defined = [], {}
    # (文件, 链接目标) → 出现的位置
    dead = collections.defaultdict(list)
    for path in files:
        if path.startswith("docs/用例/"):
            lines = list(prose(path))
            for index, (number, line) in enumerate(lines):
                found = CASE_HEADING.match(line)
                if not found:
                    continue
                where = f"{path}:{number}"
                if found.group(1) in defined:
                    errors.append(f"{where} 用例编号 {found.group(1)} 重复，已定义在 {defined[found.group(1)]}")
                defined.setdefault(found.group(1), where)
                meta = next((text.strip() for _, text in lines[index + 1:] if text.strip()), "")
                if not CASE_META.match(meta):
                    errors.append(f"{where} 用例 {found.group(1)} 标题下一行要写“类型：集成|单元　验证：自动|人工”")

    requirements = {n.split("-")[0] for n in os.listdir("docs/需求")} if os.path.isdir("docs/需求") else set()
    for path in files:
        has_case = False
        for number, line in prose(path):
            for link in LINK.findall(line):
                target = link.strip("<>").split("#")[0]
                if not target or re.match(r"[a-zA-Z][\w+.-]*:", target):
                    continue
                target = urllib.parse.unquote(target)
                base = "." if target.startswith("/") else os.path.dirname(path) or "."
                if not os.path.exists(os.path.join(base, target.lstrip("/"))):
                    dead[(path, target)].append(number)
            if path.startswith("docs/bug/") and re.match(r"^用例\s*[:：]", line) and CASE_ID.search(line):
                has_case = True
            if path.startswith(REFERENCING):
                for case in CASE_ID.findall(line):
                    if case not in defined:
                        errors.append(f"{path}:{number} 引用的用例不存在：{case}")
        if re.match(r"docs/bug/B\d+-", path) and not has_case:
            errors.append(f"{path} 没有写它对应的用例（文件头的“用例：C-功能-001”）")
        task = re.match(r"docs/任务/(\d+)-", path)
        if task and task.group(1) not in requirements:
            errors.append(f"{path} 没有编号 {task.group(1)} 的需求文件")
        if re.match(r"docs/设计/\d+-", path) and not os.path.isfile("docs/需求/" + path[len("docs/设计/"):]):
            errors.append(f"{path} 没有同名的需求文件（一个需求一份设计，和需求同名）")

    for path, pattern, wanted in MAPS:
        if path in files:
            text = "\n".join(line for _, line in prose(path))
            if text.strip() and not pattern.search(text):
                errors.append(f"{path} 格式认不出：需要{wanted}")

    if OVERALL in files:
        text = "\n".join(line for _, line in prose(OVERALL))
        if text.strip():
            errors += [f"{OVERALL} 格式认不出：{problem}" for problem in overall_problems(text)]

    if args.write_baseline:
        found = collections.defaultdict(dict)
        for (path, target), numbers in sorted(dead.items()):
            found[path][target] = len(numbers)
        with open(BASELINE, "w", encoding="utf-8") as fh:
            json.dump(found, fh, ensure_ascii=False, indent=2)
            fh.write("\n")
        print(f"已写入基线 {BASELINE}：{sum(map(len, dead.values()))} 处失效链接。基线只应减少，增加需要人批准。")
        return 0

    baseline = load(BASELINE, {})
    allowed = 0
    for (path, target), numbers in dead.items():
        known = baseline.get(path, {}).get(target, 0)
        if len(numbers) <= known:
            allowed += len(numbers)
            continue
        # 同一个目标多出来时分不清哪处是新的，全部列出
        errors += [f"{path}:{number} 链接指向不存在的文件：{target}" for number in numbers]
    recorded = sum(sum(targets.values()) for targets in baseline.values())
    for error in errors:
        print(f"✗ {error}")
    if recorded > allowed and not errors:
        print("基线中有已修复的失效链接，可用 --write-baseline 收紧基线。")
    note = f"，基线内放行 {allowed} 处失效链接" if allowed else ""
    print(f"链接检查：{len(files)} 个文档，{len(defined)} 条用例，问题 {len(errors)} 项{note}。")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
