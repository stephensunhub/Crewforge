// 已有项目：选一个磁盘上的仓库，先预检。已经是 Crewforge 项目的直接登记；普通仓库开始导入（之后在导入页继续）。
// 见 docs/design-import-project.md。
import { useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { Field, Modal, StateIcon } from "../common";
import { api } from "./api";
import type { Company, Preflight } from "./types";

export function ExistingProject({ company, onClose, onProject }: { company: Company; onClose: () => void; onProject: (id: string) => void }) {
  const [path, setPath] = useState("");
  const [found, setFound] = useState<Preflight | null>(null);
  const [name, setName] = useState("");
  const [text, setText] = useState("");
  const [scope, setScope] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  const run = async (work: () => Promise<void>) => {
    setBusy(true); setError("");
    try { await work(); } catch (e) { setError(String(e)); }
    setBusy(false);
  };
  const pick = async () => {
    const dir = await open({ directory: true });
    if (typeof dir !== "string") return;
    setPath(dir); setFound(null);
    await run(async () => {
      const result = await api.preflightProject(dir);
      setFound(result); setName(result.name); setText(result.description); setScope(result.scope);
    });
  };

  return (
    <Modal title="已有项目" onClose={onClose} width={520}>
      <div className="form">
        <Field label="仓库位置" hint="选仓库的根目录。这一步只检查，不改任何文件。">
          <div className="row">
            <input value={path} readOnly placeholder="点右边选择" />
            <button type="button" className="btn" disabled={busy} onClick={() => void pick()} title="选择" aria-label="选择"><StateIcon name="folder" /></button>
          </div>
        </Field>
        {busy && !found && <div className="hint">正在检查…</div>}
        {found?.kind === "blocked" && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>{`这个目录现在不能用：\n${found.problems.map((p) => `- ${p}`).join("\n")}`}</div>}
        {found && found.kind !== "blocked" && found.notes.map((n) => <div key={n} className="hint">{n}</div>)}
        {found && found.kind !== "blocked" && <>
          {found.kind === "crewforge"
            ? <div className="note">这已经是 Crewforge 项目，可以直接登记到“{company.name}”，不改仓库里的文件（主分支 {found.branch}）。</div>
            : <div className="note">可以导入到“{company.name}”（主分支 {found.branch}）。点“开始导入”后架构师马上只读调查这个仓库，会消耗模型额度；仓库里只多一个 import 分支，不改文件。现在能做到调查和基线，接入仓库的最后一步还没做完。</div>}
          <Field label="名称"><input value={name} onChange={(e) => setName(e.target.value)} /></Field>
          <Field label="简介" hint="只存在 Crewforge 里，不改仓库里的文件。"><textarea value={text} onChange={(e) => setText(e.target.value)} /></Field>
          <Field label="边界"><textarea value={scope} onChange={(e) => setScope(e.target.value)} placeholder={"做：…\n不做：…"} /></Field>
        </>}
        {error && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>{error}</div>}
        <div className="form-btns">
          <button className="btn" onClick={onClose} title="关闭" aria-label="关闭"><StateIcon name="x" /></button>
          {found?.kind === "importable" && <button className="btn primary" disabled={!name.trim() || busy} onClick={() => void run(async () => onProject((await api.importStart(company.id, name, text, scope, path)).id))}><StateIcon name="forward" /> 开始导入</button>}
          {found?.kind === "crewforge" && <button className="btn primary" disabled={!name.trim() || busy} onClick={() => void run(async () => onProject((await api.reconnectProject(company.id, name, text, scope, path)).id))}><StateIcon name="check" /> 登记</button>}
        </div>
      </div>
    </Modal>
  );
}
