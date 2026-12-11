// 中间区域下方的终端。收起时保留进程；换工作区要点“在当前工作区重开”。
import { StateIcon } from "../common";
import { useCallback, useEffect, useRef, useState } from "react";
import { FitAddon } from "@xterm/addon-fit";
import { Terminal as Xterm } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { api } from "./api";
import type { ResumeTarget } from "./types";

const css = (name: string) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();

export function TerminalPanel({ visible, projectId, workspace, label, resumable, run, onHide, onError }: {
  visible: boolean;
  projectId: string;
  workspace: string;
  label: string;
  /** 当前需求或对话里可以接管的会话 */
  resumable: ResumeTarget[];
  /** 代码块里点“在终端运行”的命令（key 变了就跑一次） */
  run: { key: number; command: string };
  onHide: () => void;
  onError: (message: string) => void;
}) {
  const host = useRef<HTMLDivElement>(null);
  const term = useRef<Xterm | null>(null);
  const fit = useRef<FitAddon | null>(null);
  const id = useRef("");
  /** 已经为哪个终端控件启动过 shell：打开是异步的，不能靠状态来防重复 */
  const started = useRef<Xterm | null>(null);
  /** 并发的打开里只认最后一次 */
  const latest = useRef(0);
  /** 终端实际开在哪 */
  const [at, setAt] = useState<{ projectId: string; workspace: string; label: string; takeover?: boolean } | null>(null);
  const [exited, setExited] = useState(false);

  const start = useCallback(async (target: { projectId: string; workspace: string; label: string }, command?: string, takeover = false) => {
    const view = term.current;
    if (!view) return;
    const turn = ++latest.current;
    started.current = view;
    if (id.current) await api.termClose(id.current).catch(() => undefined);
    id.current = "";
    view.reset();
    setExited(false);
    try {
      fit.current?.fit();
      const opened = await api.termOpen(target.projectId, target.workspace, view.cols, view.rows, takeover);
      // 期间又开了一次，或控件已经换掉：多出来的这个关掉
      if (turn !== latest.current || term.current !== view) {
        await api.termClose(opened).catch(() => undefined);
        return;
      }
      id.current = opened;
      setAt({ ...target, takeover });
      view.focus();
      if (command) await api.termWrite(id.current, `${command}\r`);
    } catch (e) {
      onError(String(e));
    }
  }, [onError]);

  // 终端控件建一次；面板收起时只是隐藏
  useEffect(() => {
    const view = new Xterm({
      fontFamily: 'ui-monospace, "SF Mono", Menlo, monospace', fontSize: 12, lineHeight: 1.25, cursorBlink: true, scrollback: 5000,
      theme: { background: css("--bg"), foreground: css("--text"), cursor: css("--accent"), selectionBackground: css("--line-strong") },
    });
    const addon = new FitAddon();
    view.loadAddon(addon);
    view.open(host.current!);
    term.current = view;
    fit.current = addon;
    view.onData((data) => { if (id.current) void api.termWrite(id.current, data).catch(() => undefined); });
    view.onResize(({ cols, rows }) => { if (id.current) void api.termResize(id.current, cols, rows).catch(() => undefined); });
    const watch = new ResizeObserver(() => { if (host.current?.offsetHeight) addon.fit(); });
    watch.observe(host.current!);
    const data = api.onTermData((out) => { if (out.id === id.current) view.write(new Uint8Array(out.bytes)); });
    const exit = api.onTermExit((closed) => { if (closed === id.current) { id.current = ""; setExited(true); } });
    return () => {
      watch.disconnect();
      void data.then((f) => f());
      void exit.then((f) => f());
      if (id.current) void api.termClose(id.current).catch(() => undefined);
      view.dispose();
    };
  }, []);

  // 第一次展开时按当前工作区打开
  useEffect(() => {
    if (visible && projectId && started.current !== term.current) void start({ projectId, workspace, label });
  }, [visible, at, projectId, workspace, label, start]);

  const moved = at && (at.projectId !== projectId || at.workspace !== workspace);

  // 运行代码块里的命令：终端开在当前工作区、还活着、不在接管中就直接在里面执行；否则在当前工作区重开再执行
  const ran = useRef(0);
  useEffect(() => {
    if (!run.key || run.key === ran.current || !term.current) return;
    ran.current = run.key;
    if (id.current && !exited && !moved && !at?.takeover) {
      term.current.focus();
      void api.termWrite(id.current, `${run.command}\r`).catch((e) => onError(String(e)));
    } else {
      void start({ projectId, workspace, label }, run.command);
    }
  }, [run.key]);

  return (
    <section className="terminal" hidden={!visible} aria-label="终端">
      <div className="terminal-head">
        <b title="终端"><StateIcon name="terminal" label="终端" /></b>
        <span className="hint scope-name">{at ? at.label : label}{exited ? <> <StateIcon name="x" label="已退出" /></> : at?.takeover && <> <StateIcon name="terminal" label="接管中，系统暂停在这里派角色" /></>}</span>
        <span className="spacer" />
        {resumable.map((r) => (
          <button key={r.role} className="link" title={`在终端里继续${r.name}的会话：${r.command}`}
            onClick={() => void start({ projectId, workspace: r.workspace, label: `${r.name}的会话` }, r.command, true)}>
            <StateIcon name="terminal" />{r.name}
          </button>
        ))}
        {(moved || exited || at?.takeover) && <button className="link" onClick={() => void start({ projectId, workspace, label })} title={at?.takeover && !exited ? "结束接管" : "在当前工作区重开"} aria-label={at?.takeover && !exited ? "结束接管" : "在当前工作区重开"}><StateIcon name={at?.takeover && !exited ? "x" : "refresh"} /></button>}
        <button className="link" onClick={onHide} title="收起" aria-label="收起"><StateIcon name="collapse" /></button>
      </div>
      <div className="terminal-body" ref={host} />
    </section>
  );
}
