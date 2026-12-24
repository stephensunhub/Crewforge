// 执行记录：每次执行一段（谁、做什么），里面是文字、思考和可展开的工具卡片，末尾是耗时和费用。
import { useState, type ReactNode } from "react";
import { Md, ROLE_ICON, StateIcon } from "../common";
import type { Entry, Live } from "./types";
import { HumanText } from "./HumanText";

const ROLE: Record<string, string> = { architect: "架构师", tester: "测试", developer: "开发" };
export const PURPOSE: Record<string, string> = { design: "写设计", review: "复核设计", check: "核对", cases: "写用例", split: "拆任务", revise: "按意见修改", discuss: "讨论", arch: "架构会话", compact: "压缩会话", setup: "搭测试框架", test: "写测试", implement: "实现", maps: "更新地图", vibe: "小改动", manual: "手动执行", import_survey: "导入调查", import_draft: "起草接入文档", import_independent: "独立看代码", import_review: "核对接入文档", import_recheck: "再次核对" };
export const PURPOSE_ICON: Record<string, string> = { design: "pencil", review: "search", check: "search", cases: "spec", split: "branch", revise: "refresh", discuss: "chat", arch: "arch", compact: "compress", setup: "gear", test: "flask", implement: "code", maps: "map", vibe: "bolt", manual: "hand", import_survey: "search", import_draft: "pencil", import_independent: "eye", import_review: "search", import_recheck: "refresh" };
/** 执行用途：一个图标，文字在悬停提示里；没见过的用途退回文字。 */
export function PurposeIcon({ purpose }: { purpose: string }) {
  return PURPOSE_ICON[purpose] ? <StateIcon name={PURPOSE_ICON[purpose]} label={PURPOSE[purpose]} /> : <>{purpose}</>;
}

type Result = { content: string; is_error: boolean };
const text = (value: unknown) => (typeof value === "string" ? value : value == null ? "" : JSON.stringify(value, null, 2));

/** 工具的一句话摘要。 */
function summary(name: string, input: Record<string, unknown>): string {
  const path = text(input.file_path ?? input.path ?? "");
  const short = path.split("/").slice(-3).join("/");
  if (name === "Bash") return text(input.command).split("\n")[0];
  if (short) return short;
  return text(input.pattern ?? input.query ?? input.description ?? input.url ?? "");
}

const VERB: Record<string, string> = { Read: "读取", Write: "写入", Edit: "修改", MultiEdit: "修改", Bash: "运行", Grep: "搜索", Glob: "查找文件", TodoWrite: "更新计划" };
const VERB_ICON: Record<string, string> = { Read: "doc", Write: "pencil", Edit: "pencil", MultiEdit: "pencil", Bash: "terminal", Grep: "search", Glob: "folder", TodoWrite: "list" };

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
        <b>{VERB_ICON[name] ? <StateIcon name={VERB_ICON[name]} label={VERB[name]} /> : name}</b>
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

export function Transcript({ entries, live, running }: { entries: Entry[]; live: Live; running: boolean }) {
  const results = new Map<string, Result>();
  for (const e of entries) if (e.kind === "result") results.set(text(e.data.id), { content: text(e.data.content), is_error: e.data.is_error === true });

  return (
    <>
      {entries.map((e, i) => {
        switch (e.kind) {
          case "run_start": {
            const purpose = text(e.data.purpose);
            const instruction = text(e.data.instruction);
            // 小改动里第一句就是人说的话；其余指令由系统生成，收起来
            if (purpose === "vibe" && !instruction.startsWith("系统检查")) {
              return <div key={i} className="studio-message me"><div className="hint"><StateIcon name="person" label="你" /></div><HumanText text={instruction} /></div>;
            }
            return (
              <details key={i} className="run-start">
                <summary><span className={`who ${e.role}`}>{ROLE_ICON[e.role] ? <StateIcon name={ROLE_ICON[e.role]} label={ROLE[e.role]} /> : ROLE[e.role] ?? e.role}</span><PurposeIcon purpose={purpose} /><span className="hint">{new Date(e.at).toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit" })}{text(e.data.model) && ` · ${text(e.data.model)}`}</span></summary>
                <div className="hint" style={{ whiteSpace: "pre-wrap" }}>{instruction}</div>
              </details>
            );
          }
          case "text": return <div key={i} className="say"><Md text={text(e.data.text)} compact /></div>;
          case "thinking": return <details key={i} className="thinking"><summary><StateIcon name="brain" label="思考" /></summary><div>{text(e.data.text)}</div></details>;
          case "tool": return <Tool key={i} entry={e} result={results.get(text(e.data.id))} running={running} />;
          case "approval": if (e.data.tool === "AskUserQuestion") {
            const answers = ((e.data.input ?? {}) as { answers?: Record<string, string> }).answers;
            return <div key={i} className={`note ${e.data.allowed ? "ok" : "warn"}`}>{answers ? <><StateIcon name="person" label="你回答了" />{Object.entries(answers).map(([q, a]) => <div key={q}>{q} → <b>{a}</b></div>)}</> : <><StateIcon name="person" label="你" /> <StateIcon name="next" label="跳过了这个问题" /></>}</div>;
          } else return <div key={i} className={`note ${e.data.allowed ? "ok" : "warn"}`}>{e.data.by === "human" ? <StateIcon name="person" label="你" /> : <StateIcon name="shield" label="系统规则" />} {e.data.allowed ? <StateIcon name="check" label="允许了" /> : <StateIcon name="x" label="拒绝了" />} {text(e.data.tool)}：{summary(text(e.data.tool), (e.data.input ?? {}) as Record<string, unknown>)}</div>;
          case "note": return <div key={i} className="note ok" style={{ whiteSpace: "pre-wrap" }}>{text(e.data.text)}</div>;
          case "check_end": return <div key={i} className="hint">{e.data.waiting ? "" : "系统跑"}{text(e.data.what)}：{e.data.ok ? (e.data.waiting ? "轮到了" : "通过") : text(e.data.error) || "没通过"} · {duration(Number(e.data.duration_ms) || 0)}</div>;
          case "run_end": return <Footer key={i} data={e.data} />;
          default: return null;
        }
      })}
      {running && live.thinking && <details className="thinking" open><summary><StateIcon name="brain" label="思考中" spin /></summary><div>{live.thinking}</div></details>}
      {running && live.text && <div className="say typing"><Md text={live.text} compact /></div>}
    </>
  );
}
