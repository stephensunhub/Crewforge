// 最右边的工具侧边栏，在对话的右边：变更、浏览器、终端、模拟器。上面一排是打开着的标签和“+”，没选中时列出能打开的。
import { useEffect, useState } from "react";
import type { ReactNode } from "react";
import { StateIcon } from "../common";
import { api } from "./api";
import type { FileChange } from "./types";
import { Diff } from "./Work";

export type Tool = "changes" | "browser" | "terminal" | "simulator";
/** `match` 用按键的位置认，不受输入法和 Shift 影响 */
export const TOOLS: { tool: Tool; name: string; icon: string; keys: string; match?: (e: KeyboardEvent) => boolean; missing?: string }[] = [
  { tool: "changes", name: "变更", icon: "changes", keys: "⇧⌘D", match: (e) => e.metaKey && e.shiftKey && e.code === "KeyD" },
  { tool: "browser", name: "浏览器", icon: "browser", keys: "⇧⌘B", match: (e) => e.metaKey && e.shiftKey && e.code === "KeyB" },
  { tool: "terminal", name: "终端", icon: "terminal", keys: "⌘J", match: (e) => e.metaKey && !e.shiftKey && e.code === "KeyJ" || e.ctrlKey && e.key === "`" },
  { tool: "simulator", name: "iOS 模拟器", icon: "phone", keys: "", missing: "还没接入" },
];

export function ToolsPanel({ tabs, active, onOpen, onPick, onCloseTab, onClose, width, children }: {
  tabs: Tool[];
  /** 空是列出能打开的 */
  active: Tool | "";
  onOpen: (tool: Tool) => void;
  onPick: (tool: Tool | "") => void;
  onCloseTab: (tool: Tool) => void;
  onClose: () => void;
  width: number;
  children: ReactNode;
}) {
  return (
    <aside className="tools" aria-label="工具" style={width ? { width } : undefined}>
      <div className="tools-head">
        <div className="tools-tabs" role="tablist" aria-label="打开的工具">
          {TOOLS.filter((t) => tabs.includes(t.tool)).map((t) => (
            <div key={t.tool} className={`tools-tab ${active === t.tool ? "on" : ""}`}>
              <button role="tab" aria-selected={active === t.tool} onClick={() => onPick(t.tool)}><StateIcon name={t.icon} /> {t.name}</button>
              <button onClick={() => onCloseTab(t.tool)} title={`关掉${t.name}标签`} aria-label={`关掉${t.name}标签`}><StateIcon name="x" /></button>
            </div>
          ))}
        </div>
        <button className={`icon-btn ${active === "" ? "on" : ""}`} onClick={() => onPick("")} title="打开别的工具" aria-label="打开别的工具"><StateIcon name="plus" /></button>
        <span className="spacer" />
        <button className="icon-btn" onClick={onClose} title="收起工具栏（里面的东西还在）" aria-label="收起工具栏"><StateIcon name="x" /></button>
      </div>
      {active === "" && (
        <div className="tools-list">
          {TOOLS.map((t) => (
            <button key={t.tool} disabled={!!t.missing} onClick={() => onOpen(t.tool)}>
              <StateIcon name={t.icon} /><span>{t.name}</span><span className="hint">{t.missing ?? t.keys}</span>
            </button>
          ))}
        </div>
      )}
      {children}
    </aside>
  );
}

/** 当前需求或对话相对主分支改了什么，包括还没提交的。 */
export function ChangesPage({ projectId, workspace, label }: { projectId: string; workspace: string; label: string }) {
  const [files, setFiles] = useState<FileChange[] | null>(null);
  const [error, setError] = useState("");
  const [open, setOpen] = useState<Set<string>>(new Set());
  useEffect(() => {
    let gone = false;
    const load = () => api.changes(projectId, workspace).then((f) => { if (!gone) { setFiles(f); setError(""); } }).catch((e) => { if (!gone) setError(String(e)); });
    void load();
    const timer = setInterval(load, 3000);
    return () => { gone = true; clearInterval(timer); };
  }, [projectId, workspace]);
  const toggle = (path: string) => setOpen((old) => { const next = new Set(old); if (!next.delete(path)) next.add(path); return next; });
  const sum = (key: "added" | "removed") => (files ?? []).reduce((n, f) => n + f[key], 0);
  return (
    <section className="changes" aria-label="变更">
      <div className="terminal-head">
        <b className="scope-name">{label}</b>
        {files && files.length > 0 && <span className="hint">{files.length} 个文件 <span className="add">+{sum("added")}</span> <span className="del">-{sum("removed")}</span></span>}
      </div>
      {error ? <div className="note bad browser-note">{error}</div>
        : !files ? <div className="placeholder"><StateIcon name="spinner" label="加载中" spin /></div>
        : files.length === 0 ? <div className="placeholder"><div className="hint">{workspace ? "和主分支一样，没有改动" : "没有还没提交的改动"}</div></div>
        : <div className="changes-list">
          {files.map((f) => (
            <div key={f.path}>
              <button className="changes-file" aria-expanded={open.has(f.path)} onClick={() => toggle(f.path)} title={f.path}>
                <i className={`chevron ${open.has(f.path) ? "open" : ""}`} aria-hidden="true" />
                <span className="scope-name">{f.path}</span>
                <span className="hint">{f.status} <span className="add">+{f.added}</span> <span className="del">-{f.removed}</span></span>
              </button>
              {open.has(f.path) && (f.text ? <Diff text={f.text} /> : <div className="hint changes-none">{f.note}</div>)}
            </div>
          ))}
        </div>}
    </section>
  );
}
