// 执行记录：按对话来排。你和 Crewforge 说的在右边，角色回复的在左边，都写明是谁；中间的操作和思考合成一行，点开看明细。
import { useState, type ReactNode } from "react";
import { Md, ROLE_ICON, StateIcon } from "../common";
import type { AiCheck, Entry, Live } from "./types";
import { HumanText } from "./HumanText";

const ROLE: Record<string, string> = { architect: "架构师", tester: "测试", developer: "开发" };
export const PURPOSE: Record<string, string> = { design: "写设计", review: "复核设计", check: "核对", cases: "写用例", split: "拆任务", revise: "按意见修改", discuss: "讨论", arch: "架构会话", compact: "压缩会话", setup: "搭测试框架", test: "写测试", implement: "实现", maps: "更新地图", vibe: "小改动", manual: "手动执行", import_survey: "导入调查", import_draft: "起草接入文档", import_independent: "独立看代码", import_review: "核对接入文档", import_recheck: "再次核对", ai_test: "集成测试", arch_assess: "评估要不要改架构", check_route: "汇总核对意见", gates_review: "建议门禁", integration_draft: "整理集成测试清单", unit_draft: "整理单元测试清单", merge: "解决合并冲突", scaffold: "搭工程骨架", tidy: "整理需求" };
export const PURPOSE_ICON: Record<string, string> = { design: "pencil", review: "search", check: "search", cases: "spec", split: "branch", revise: "refresh", discuss: "chat", arch: "arch", compact: "compress", setup: "gear", test: "flask", implement: "code", maps: "map", vibe: "bolt", manual: "hand", import_survey: "search", import_draft: "pencil", import_independent: "eye", import_review: "search", import_recheck: "refresh" };
/** 执行用途：一个图标，文字在悬停提示里；没见过的用途退回文字。 */
export function PurposeIcon({ purpose }: { purpose: string }) {
  return PURPOSE_ICON[purpose] ? <StateIcon name={PURPOSE_ICON[purpose]} label={PURPOSE[purpose]} /> : <>{PURPOSE[purpose] ?? purpose}</>;
}

type Result = { content: string; is_error: boolean };
const text = (value: unknown) => (typeof value === "string" ? value : value == null ? "" : JSON.stringify(value, null, 2));

/** 工具的一句话摘要。 */
function summary(name: string, input: Record<string, unknown>): string {
  const path = text(input.file_path ?? input.path ?? "");
  const short = path.split("/").slice(-3).join("/");
  if (name === "Bash") return text(input.command).split("\n")[0];
  if (OWN.test(name)) return debugSummary(input);
  if (Array.isArray(input.actions)) return input.actions.map((a: { name?: string; input?: Record<string, unknown> }) => summary(a.name ?? "", a.input ?? {})).filter(Boolean).join(" → ");
  if (input.action) return [ACTION[text(input.action)] ?? text(input.action), text(input.text), Array.isArray(input.coordinate) ? `(${input.coordinate.join(", ")})` : ""].filter(Boolean).join(" ");
  if (short) return short;
  return text(input.pattern ?? input.query ?? input.description ?? input.url ?? input.tool ?? "");
}

/** 浏览器操作的中文说法 */
const ACTION: Record<string, string> = { screenshot: "截图", zoom: "放大看", left_click: "点击", right_click: "右键点击", double_click: "双击", triple_click: "三击选中", type: "输入", key: "按键", scroll: "滚动", scroll_to: "滚动到", wait: "等待", hover: "悬停", left_click_drag: "拖动" };
const BROWSER = /^mcp__(claude-in-chrome|playwright)__/;
/** Crewforge 自己的调试工具：每个工作区自己的产品服务和浏览器 */
const OWN = /^mcp__crewforge__/;
const DEBUG: Record<string, string> = {
  service_start: "启动产品服务", service_restart: "重启产品服务", service_stop: "停止产品服务", service_logs: "看服务日志",
  browser_open: "打开页面", browser_read: "读页面", browser_click: "点击", browser_hover: "悬停", browser_drag: "拖动", browser_tabs: "标签页", browser_requests: "看接口请求", browser_type: "输入", browser_key: "按键", browser_scroll: "滚动",
  browser_back: "后退", browser_dialog: "处理弹窗", browser_screenshot: "截图", browser_problems: "看页面报错",
  app_run: "编译并打开应用", app_read: "读手机界面", app_tap: "点手机", app_type: "手机输入", app_scroll: "手机滚动", app_home: "回手机桌面", app_screenshot: "手机截图", app_logs: "看应用日志",
};
/** 工具的中文名字 */
const label = (name: string) => VERB[name] ?? (OWN.test(name) ? DEBUG[name.replace(OWN, "")] ?? name.replace(OWN, "") : name.replace(BROWSER, "浏览器 "));
/** 调试工具的参数：点的是什么在结果里写着，这里只说第几项 */
function debugSummary(input: Record<string, unknown>) {
  const flag = typeof input.accept === "boolean" ? (input.accept ? "确定" : "取消") : "";
  const way = input.direction === "up" ? "向上" : input.direction === "down" ? "向下" : input.direction === "left" ? "向左" : input.direction === "right" ? "向右" : "";
  return [input.url, input.ref === undefined ? "" : `第 ${text(input.ref)} 项`, input.key, input.x === undefined ? "" : `(${text(input.x)}, ${text(input.y)})`, input.action, input.contains, flag, way, input.text].map((v) => text(v ?? "")).filter(Boolean).join(" ");
}
/** 这一步是哪类操作 */
const verb = (name: string) => VERB[name] ?? (BROWSER.test(name) || OWN.test(name) && name.includes("browser_") ? "操作浏览器" : OWN.test(name) && name.includes("__app_") ? "操作手机" : OWN.test(name) ? "产品服务" : "其他");
const VERB: Record<string, string> = { Read: "读取", Write: "写入", Edit: "修改", MultiEdit: "修改", Bash: "运行", Grep: "搜索", Glob: "查找文件", TodoWrite: "更新计划" };

function Lines({ value, tone }: { value: string; tone: "add" | "del" }) {
  return <>{value.split("\n").map((line, i) => <div key={i} className={tone}>{tone === "add" ? "+" : "-"} {line}</div>)}</>;
}

/** 展开后的内容：改动看前后对比，命令看输出。 */
function Body({ name, input, result }: { name: string; input: Record<string, unknown>; result?: Result }) {
  let call: ReactNode = null;
  if (name === "Edit" && typeof input.old_string === "string") {
    call = <pre className="diff"><Lines value={input.old_string} tone="del" /><Lines value={text(input.new_string)} tone="add" /></pre>;
  } else if (name === "Write" && typeof input.content === "string") {
    call = <pre className="diff"><Lines value={input.content} tone="add" /></pre>;
  } else if (name === "Bash") {
    call = <pre className="tool-pre">{text(input.command)}</pre>;
  } else if (name !== "Read") {
    call = <pre className="tool-pre">{text(input)}</pre>;
  }
  return (
    <div className="tool-body">
      {call}
      {result && result.content && (name !== "Edit" && name !== "Write" || result.is_error) && (
        <pre className={`tool-pre out ${result.is_error ? "bad" : ""}`}>{result.content}</pre>
      )}
    </div>
  );
}

function Tool({ entry, result, running }: { entry: Entry; result?: Result; running: boolean }) {
  const [open, setOpen] = useState(false);
  const name = text(entry.data.name);
  const input = (entry.data.input ?? {}) as Record<string, unknown>;
  const state = result ? (result.is_error ? "bad" : "ok") : running ? "run" : "unknown";
  return (
    <div className={`tool ${open ? "open" : ""}`}>
      <button className="tool-head" aria-expanded={open} onClick={() => setOpen((v) => !v)} title={summary(name, input)}>
        <i className={`dot ${state}`} aria-label={state === "bad" ? "出错" : state === "run" ? "进行中" : "完成"} />
        <b>{label(name)}</b>
        <span className="mono">{summary(name, input)}</span>
        <i className={`chevron ${open ? "open" : ""}`} aria-hidden="true" />
      </button>
      {open && <Body name={name} input={input} result={result} />}
    </div>
  );
}

function Footer({ data }: { data: Record<string, unknown> }) {
  const parts = [
    typeof data.duration_ms === "number" ? `${Math.max(1, Math.round(data.duration_ms / 1000))} s` : "",
    typeof data.cost_usd === "number" ? `约 $${data.cost_usd.toFixed(3)}` : "",
    typeof data.output_tokens === "number" ? `输出 ${data.output_tokens} token` : "",
    typeof data.premium_requests === "number" ? `${data.premium_requests} 高级请求` : "",
  ].filter(Boolean);
  return (
    <>
      {data.is_error === true && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>{text(data.error) || "这次执行以错误结束"}</div>}
      <div className="run-end hint">{parts.join(" · ")}</div>
    </>
  );
}

/** 用时：“45 秒”“12 分 3 秒”。 */
export function duration(ms: number) {
  const s = Math.max(0, Math.round(ms / 1000));
  return s < 60 ? `${s} 秒` : `${Math.floor(s / 60)} 分 ${s % 60} 秒`;
}

/** AI 逐项核对的表：预期、实际看到、符不符合。 */
export function Checks({ checks }: { checks: AiCheck[] }) {
  return <table className="md-table case-table"><thead><tr><th>预期</th><th>实际看到</th><th></th></tr></thead><tbody>{checks.map((k, i) => <tr key={i}><td>{k.expect}</td><td>{k.saw}</td><td style={{ whiteSpace: "nowrap" }}><span className={`nav-state ${k.result === "符合" ? "done" : k.result === "不符合" ? "bad" : "attention"}`}>{k.result}</span></td></tr>)}</tbody></table>;
}

type Report = { cases: { id: string; checks: AiCheck[] }[]; unavailable?: string };
/** 集成测试的回复是按固定格式交的报告，走的是工具通道；交成功的那次当成它说的话。 */
function reportOf(e: Entry, results: Map<string, Result>): Report | null {
  if (e.kind !== "tool" || e.data.name !== "StructuredOutput" || results.get(text(e.data.id))?.is_error) return null;
  const input = e.data.input as Partial<Report> | undefined;
  return Array.isArray(input?.cases) && input.cases.every((c) => Array.isArray(c?.checks)) ? (input as Report) : null;
}

const clock = (at: number) => new Date(at).toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit" });

/** 长的只先露出开头几行，点一下看全文。 */
const LINES = 6, CHARS = 300;
function Folded({ value }: { value: string }) {
  const [open, setOpen] = useState(false);
  const head = value.split("\n").slice(0, LINES).join("\n").slice(0, CHARS);
  const long = head.length < value.trimEnd().length;
  return (
    <>
      <Md text={open || !long ? value : `${head}…`} compact />
      {long && <button className="link said-more" aria-expanded={open} onClick={() => setOpen((v) => !v)}>{open ? "收起" : `展开全文（${value.length} 字）`}</button>}
    </>
  );
}

/** 这段指示里人说的那部分；整段都是系统写的返回 null。 */
function humanPart(purpose: string, instruction: string): string | null {
  if (purpose !== "vibe" && purpose !== "arch") return null;
  if (instruction.startsWith("系统检查") || instruction.includes("。这些文件在对话里不能改（")) return null;
  // 换了模型接手、对话挂在需求下时，系统在人的话前面补了要先知道的
  const mark = "\n\n提出人现在说：\n";
  const at = instruction.indexOf(mark);
  return at < 0 ? instruction : instruction.slice(at + mark.length);
}

/** 你说的话：右边，橙色。 */
export function Mine({ about, children }: { /** 说给谁、什么时候 */ about?: ReactNode; children: ReactNode }) {
  return <div className="told mine"><div className="said-by"><span className="who me"><StateIcon name="person" />你</span>{about}</div>{children}</div>;
}
/** Crewforge 说的话：右边，灰色。 */
function System({ about, children }: { about?: ReactNode; children: ReactNode }) {
  return <div className="told"><div className="said-by"><span className="who system"><StateIcon name="bot" />Crewforge</span>{about}</div>{children}</div>;
}

/** 角色说的：名字、什么时候。 */
function Who({ role, children }: { role: string; children?: ReactNode }) {
  return <div className="said-by"><span className={`who ${role}`}>{ROLE_ICON[role] && <StateIcon name={ROLE_ICON[role]} />}{ROLE[role] ?? role}</span>{children}</div>;
}

type Item = { key: string; e: Entry };
/** 两句话之间的操作和思考：合成一行，点开看每一步。 */
function Steps({ items, results, running }: { items: Item[]; results: Map<string, Result>; /** 正在做最后这一步 */ running: boolean }) {
  const [open, setOpen] = useState(false);
  const tools = items.filter(({ e }) => e.kind === "tool");
  const earlier = items.reduce((n, { e }) => n + (e.kind === "omitted" ? Number(e.data.count) || 0 : 0), 0);
  const counts = new Map<string, number>();
  for (const { e } of tools) counts.set(verb(text(e.data.name)), (counts.get(verb(text(e.data.name))) ?? 0) + 1);
  const bad = tools.filter(({ e }) => results.get(text(e.data.id))?.is_error).length;
  const refused = items.filter(({ e }) => e.kind === "approval" && !e.data.allowed).length;
  const last = tools[tools.length - 1]?.e;
  const now = running && last && !results.has(text(last.data.id)) ? last : null;
  const total = tools.length + earlier;
  return (
    <div className={`steps ${open ? "open" : ""}`}>
      <button className="steps-head" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
        <i className={`chevron ${open ? "open" : ""}`} aria-hidden="true" />
        <span>{total === 0 ? (refused > 0 ? "操作被拦下" : "思考过程") : <>操作 {total} 步{counts.size > 0 && `：${[...counts].map(([v, n]) => `${v} ${n}`).join("、")}`}</>}</span>
        {bad > 0 && <span className="steps-bad">{bad} 步出错</span>}
        {refused > 0 && total > 0 && <span className="steps-bad">{refused} 步被拦下</span>}
        {now && <span className="steps-now">正在{verb(text(now.data.name)) === "其他" ? "执行" : verb(text(now.data.name))} {summary(text(now.data.name), (now.data.input ?? {}) as Record<string, unknown>)}</span>}
      </button>
      {open && <div className="steps-body">{items.map(({ key, e }) => {
        if (e.kind === "omitted") return <div key={key} className="hint">较早的 {Number(e.data.count) || 0} 步没有载入明细。</div>;
        if (e.kind === "thinking") return <details key={key} className="thinking"><summary><StateIcon name="brain" /> 思考</summary><div>{text(e.data.text)}</div></details>;
        if (e.kind === "approval") return <Approval key={key} e={e} />;
        return <Tool key={key} entry={e} result={results.get(text(e.data.id))} running={running} />;
      })}</div>}
    </div>
  );
}

function Approval({ e }: { e: Entry }) {
  const tone = `note ${e.data.allowed ? "ok" : "warn"}`;
  const name = text(e.data.tool);
  const input = (e.data.input ?? {}) as Record<string, unknown>;
  if (name === "AskUserQuestion") {
    const answers = (input as { answers?: Record<string, string> }).answers;
    return <div className={tone}>{answers ? <><b>你回答了</b>{Object.entries(answers).map(([q, a]) => <div key={q}>{q} → <b>{a}</b></div>)}</> : "你跳过了这个问题"}</div>;
  }
  return <div className={tone}>{e.data.by === "human" ? "你" : "系统规则"}{e.data.allowed ? "允许了" : "拒绝了"} {VERB[name] ?? name}：{summary(name, input)}</div>;
}

/** 一次系统检查的结果。red：刚写好的测试，功能还没实现，失败才对（must）；已有一版实现时通过、失败都正常（may）。 */
function CheckEnd({ e }: { e: Entry }) {
  const { ok, waiting, red } = e.data;
  const error = text(e.data.error);
  const [good, said] = error ? [false, error]
    : waiting ? [true, "轮到了"]
    : red === "must" ? (ok ? [false, "现在就通过了，说明没有测到要实现的东西"] : [true, "按预期失败（功能还没实现）"])
    : red === "may" && !ok ? [true, "没通过，等开发按新用例改（正常）"]
    : ok ? [true, "通过"] : [false, "没通过"];
  return <span className={good ? "" : "told-bad"}><StateIcon name={!good ? "alert" : waiting ? "clock" : "check-circle"} /> {text(e.data.what)}：{said} · {duration(Number(e.data.duration_ms) || 0)}</span>;
}

export function Transcript({ entries, live, running }: { entries: Entry[]; live: Live; running: boolean }) {
  const results = new Map<string, Result>();
  for (const e of entries) if (e.kind === "result") results.set(text(e.data.id), { content: text(e.data.content), is_error: e.data.is_error === true });

  // 较早的操作会逐渐不带上，不能用序号当 key，不然展开的会跳到别处
  const seen = new Map<string, number>();
  const keyOf = (e: Entry) => { const k = `${e.at}-${e.kind}`; const n = seen.get(k) ?? 0; seen.set(k, n + 1); return `${k}-${n}`; };

  const out: ReactNode[] = [];
  let steps: Item[] = [];
  /** 连着的系统检查和提示，合成 Crewforge 的一段话 */
  let notes: { key: string; at: number; body: ReactNode }[] = [];
  /** 刚才是谁在说：同一个角色接着说就不再重复名字 */
  let speaker = "";
  let role = "";
  const flush = (current = false) => {
    if (steps.length > 0) out.push(<Steps key={`steps-${steps[0].key}`} items={steps} results={results} running={current} />);
    steps = [];
    if (notes.length > 0) out.push(<System key={`notes-${notes[0].key}`} about={<span className="hint">{clock(notes[0].at)}</span>}>{notes.map((n) => <div key={n.key}>{n.body}</div>)}</System>);
    notes = [];
  };
  const say = (key: string, e: Entry, body: ReactNode) => {
    out.push(<div key={key} className={`say ${e.role}`}>{speaker !== e.role && <Who role={e.role}><span className="hint">{clock(e.at)}</span></Who>}{body}</div>);
    speaker = e.role;
  };
  for (const e of entries) {
    if (e.kind === "result" || e.kind === "check_start") continue;
    const key = keyOf(e);
    const report = reportOf(e, results);
    if (!report && (["tool", "thinking", "omitted"].includes(e.kind) || e.kind === "approval" && e.data.by !== "human" && e.data.tool !== "AskUserQuestion")) {
      steps.push({ key, e });
      continue;
    }
    if (e.kind === "check_end" || e.kind === "note") {
      if (steps.length > 0) flush();
      speaker = "";
      notes.push({ key, at: e.at, body: e.kind === "note" ? <Md text={text(e.data.text)} compact />
        : <CheckEnd e={e} /> });
      continue;
    }
    flush();
    if (e.role) role = e.role;
    if (report) {
      say(key, e, <>{report.unavailable && <div className="note bad">没法继续测：{report.unavailable}</div>}{report.cases.map((c) => <div key={c.id}><b>{c.id}</b><Checks checks={c.checks} /></div>)}</>);
      continue;
    }
    if (e.kind === "text") {
      say(key, e, <Md text={text(e.data.text)} compact />);
      continue;
    }
    speaker = "";
    switch (e.kind) {
      case "run_start": {
        const purpose = text(e.data.purpose);
        const instruction = text(e.data.instruction);
        const human = humanPart(purpose, instruction);
        const to = <span className="hint">对{ROLE[e.role] ?? e.role}说 · {PURPOSE[purpose] ?? purpose} · {clock(e.at)}{text(e.data.model) && ` · ${text(e.data.model)}`}</span>;
        out.push(human !== null
          ? <Mine key={key} about={to}><HumanText text={human} /></Mine>
          : <System key={key} about={to}><Folded value={instruction} /></System>);
        break;
      }
      case "approval": out.push(<Approval key={key} e={e} />); break;
      case "run_end": out.push(<Footer key={key} data={e.data} />); break;
    }
  }
  flush(running);

  return (
    <div className="talk">
      {out}
      {running && live.thinking && <details className="thinking" open><summary><StateIcon name="brain" label="思考中" spin /> 正在思考</summary><div>{live.thinking}</div></details>}
      {running && live.text && <div className={`say typing ${role}`}>{speaker !== role && role && <Who role={role} />}<Md text={live.text} compact /></div>}
    </div>
  );
}
