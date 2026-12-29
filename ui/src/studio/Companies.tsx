// 公司和项目的管理（左下角“公司”打开）：基础资料属于 Crewforge，增删改查都在这里；不动项目仓库里的文档。
// 见 docs/决策记录/公司和项目的基础资料归Crewforge.md。
import { ifConfirmed } from "../confirm";
import { useState } from "react";
import { Field, Modal, StateIcon } from "../common";
import { api } from "./api";
import type { Company, Project } from "./types";
import { whileBusy } from "../pending";

export function CompanyManager({ companies, projects, current, currentProject, onSwitch, onOpenProject, onNewProject, onExisting, onStandards, onChanged, onClose }: {
  companies: Company[];
  projects: Project[];
  /** 当前公司 */
  current: string;
  currentProject: string;
  /** 切到这家公司（回到它上次打开的项目） */
  onSwitch: (companyId: string) => void;
  onOpenProject: (companyId: string, projectId: string) => void;
  /** 新建项目要选文件夹，用原来的表单 */
  onNewProject: (company: Company) => void;
  /** 选一个已有的目录登记进来 */
  onExisting: (company: Company) => void;
  onStandards: (company: Company) => void;
  /** 资料改了，重新读一遍 */
  onChanged: () => Promise<void> | void;
  onClose: () => void;
}) {
  const [picked, setPicked] = useState(current || companies[0]?.id || "");
  const [adding, setAdding] = useState(companies.length === 0);
  const company = companies.find((c) => c.id === picked);
  const own = projects.filter((p) => p.company_id === picked);
  const [error, setError] = useState("");
  const run = async (work: () => Promise<unknown>) => {
    setError("");
    await whileBusy(async () => { try { await work(); await onChanged(); } catch (e) { setError(String(e)); } });
  };

  return (
    <Modal title="公司和项目" onClose={onClose} width={860}>
      <div className="manager">
        <div className="manager-list" role="listbox" aria-label="公司">
          {companies.map((c) => (
            <button key={c.id} role="option" aria-selected={c.id === picked} className={`nav-item ${c.id === picked && !adding ? "on" : ""}`} onClick={() => { setPicked(c.id); setAdding(false); }} title={c.description || c.name}>
              <span className="scope-name">{c.name}</span>
              {c.id === current && <span className="nav-state done"><StateIcon name="check" label="当前公司" /></span>}
            </button>
          ))}
          <button className={`nav-item ${adding ? "on" : ""}`} onClick={() => setAdding(true)}><StateIcon name="plus" /> 新公司</button>
        </div>
        <div className="manager-body">
          {error && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>{error}</div>}
          {adding ? <NewCompany onCreate={(name, text) => run(async () => { const made = await api.createCompany(name, text); setPicked(made.id); setAdding(false); })} />
            : !company ? <div className="hint">还没有公司，先建一家。</div>
            : <>
              <CompanyForm key={company.id} company={company} isCurrent={company.id === current}
                onSave={(name, text) => run(() => api.updateCompany(company.id, name, text))}
                onDelete={() => { void ifConfirmed(`删除公司“${company.name}”？名下还有项目时不能删；公司规范会一起删。`, () => run(async () => { await api.deleteCompany(company.id); setPicked(companies.find((c) => c.id !== company.id)?.id ?? ""); })); }}
                onSwitch={() => onSwitch(company.id)}
                onStandards={() => onStandards(company)} />
              <div className="manager-section">
                <b>项目（{own.length}）</b>
                <button className="link" onClick={() => onNewProject(company)} title="新项目：选文件夹，建一个新仓库"><StateIcon name="plus" /> 新项目</button>
                <button className="link" onClick={() => onExisting(company)} title="已有项目：选已经在磁盘上的仓库，先检查能不能用"><StateIcon name="folder" /> 已有项目</button>
              </div>
              {own.length === 0 && <div className="hint">这家公司还没有项目。</div>}
              {own.map((p) => (
                <ProjectRow key={p.id} project={p} companies={companies} isCurrent={p.id === currentProject}
                  onOpen={() => onOpenProject(company.id, p.id)}
                  onSave={(name, text, scope, owner) => run(() => api.updateProject(p.id, name, text, scope, owner))}
                  onDelete={() => { void ifConfirmed(`从 Crewforge 移除项目“${p.name}”？\n\n项目仓库（${p.path}）里的文件、分支和提交都不动；Crewforge 建的需求工作区会删掉，里面没提交的改动会丢。`, () => run(() => api.deleteProject(p.id))); }} />
              ))}
            </>}
        </div>
      </div>
    </Modal>
  );
}

function NewCompany({ onCreate }: { onCreate: (name: string, text: string) => Promise<void> }) {
  const [name, setName] = useState("");
  const [text, setText] = useState("");
  return (
    <div className="form">
      <b>新公司</b>
      <Field label="名称"><input autoFocus value={name} onChange={(e) => setName(e.target.value)} /></Field>
      <Field label="简介"><input value={text} onChange={(e) => setText(e.target.value)} /></Field>
      <div className="form-btns"><button className="btn primary" disabled={!name.trim()} onClick={() => void onCreate(name, text)}><StateIcon name="check" /> 建公司</button></div>
    </div>
  );
}

function CompanyForm({ company, isCurrent, onSave, onDelete, onSwitch, onStandards }: { company: Company; isCurrent: boolean; onSave: (name: string, text: string) => Promise<void>; onDelete: () => void; onSwitch: () => void; onStandards: () => void }) {
  const [name, setName] = useState(company.name);
  const [text, setText] = useState(company.description);
  const changed = name !== company.name || text !== company.description;
  return (
    <div className="form">
      <Field label="名称"><input value={name} onChange={(e) => setName(e.target.value)} /></Field>
      <Field label="简介"><input value={text} onChange={(e) => setText(e.target.value)} /></Field>
      <div className="form-btns">
        <button className="btn danger" onClick={onDelete} title="删除公司（名下还有项目时不能删）"><StateIcon name="trash" /> 删除</button>
        <button className="btn" onClick={onStandards} title="公司工程规范：只影响之后新建的项目"><StateIcon name="shield" /> 公司规范</button>
        <span className="spacer" />
        {!isCurrent && <button className="btn" onClick={onSwitch} title="切到这家公司"><StateIcon name="forward" /> 切到这家公司</button>}
        <button className="btn primary" disabled={!changed || !name.trim()} onClick={() => void onSave(name, text)}><StateIcon name="check" /> 保存</button>
      </div>
    </div>
  );
}

function ProjectRow({ project, companies, isCurrent, onOpen, onSave, onDelete }: { project: Project; companies: Company[]; isCurrent: boolean; onOpen: () => void; onSave: (name: string, text: string, scope: string, owner: string) => Promise<void>; onDelete: () => void }) {
  const [editing, setEditing] = useState(false);
  const [name, setName] = useState(project.name);
  const [text, setText] = useState(project.description);
  const [scope, setScope] = useState(project.scope);
  const [owner, setOwner] = useState(project.company_id);
  return (
    <div className="manager-project">
      <div className="manager-project-head">
        <span>
          <b>{project.name}</b>{isCurrent && <span className="hint"> · 当前项目</span>}
          <div className="hint">{project.description || "没写简介"}</div>
        </span>
        <span className="spacer" />
        {!isCurrent && <button className="link" onClick={onOpen} title="打开这个项目"><StateIcon name="forward" /> 打开</button>}
        <button className="link" onClick={() => setEditing((v) => !v)} title="编辑：名称、简介、边界、所属公司，或删除"><StateIcon name={editing ? "collapse" : "pencil"} /> {editing ? "收起" : "编辑"}</button>
      </div>
      {editing && (
        <div className="form">
          <Field label="名称"><input value={name} onChange={(e) => setName(e.target.value)} /></Field>
          <Field label="简介" hint="给谁用、解决什么问题。只改 Crewforge 里的资料，项目里的 docs/范围.md 由角色维护。"><textarea value={text} onChange={(e) => setText(e.target.value)} /></Field>
          <Field label="边界"><textarea value={scope} onChange={(e) => setScope(e.target.value)} placeholder={"做：…\n不做：…"} /></Field>
          <Field label="所属公司"><select value={owner} onChange={(e) => setOwner(e.target.value)}>{companies.map((c) => <option key={c.id} value={c.id}>{c.name}</option>)}</select></Field>
          <Field label="仓库位置" hint="项目仓库放在这里，不能改。"><input value={project.path} readOnly /></Field>
          <div className="form-btns">
            <button className="btn danger" onClick={onDelete} title="从 Crewforge 移除（仓库不动）"><StateIcon name="trash" /> 删除</button>
            <span className="spacer" />
            <button className="btn primary" disabled={!name.trim()} onClick={() => void onSave(name, text, scope, owner).then(() => setEditing(false))}><StateIcon name="check" /> 保存</button>
          </div>
        </div>
      )}
    </div>
  );
}
