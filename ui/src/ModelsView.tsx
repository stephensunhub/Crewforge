// 模型页：执行引擎和可选模型，以及三个角色各用什么。数据在应用数据目录的 settings.toml 和 roles.toml。
import { StateIcon, Th } from "./common";
import { useCallback, useEffect, useState } from "react";
import { api } from "./studio/api";
import type { Engine, Model, ModelsPage } from "./studio/types";

const HINT: Record<string, string> = {
  claude: "使用本机已登录的 Claude 账号。",
  copilot: "使用本机的 GitHub Copilot CLI。它没有逐条审批通道，权限在启动时定好。",
  codex: "使用本机的 Codex CLI（没装到 PATH 时用 Codex 或 ChatGPT 应用自带的那份），账号是 codex login 登录的那个。它没有审批和提问通道，靠系统沙箱限制可写目录和网络域名。",
  antigravity: "使用本机的 Antigravity CLI（agy），账号是 agy login 登录的那个。它没有审批和提问通道，靠系统沙箱限制可写目录和网络域名。",
};

export function ModelsView({ onError }: { onError: (m: string) => void }) {
  const [page, setPage] = useState<ModelsPage | null>(null);
  const [selected, setSelected] = useState(() => { try { return localStorage.getItem("models.sel") || "roles"; } catch { return "roles"; } });
  const [busy, setBusy] = useState("");
  const [note, setNote] = useState("");

  const load = useCallback(() => api.models().then(setPage, (e) => onError(String(e))), [onError]);
  useEffect(() => { void load(); }, [load]);

  const pick = (key: string) => { setSelected(key); setNote(""); try { localStorage.setItem("models.sel", key); } catch { /* 记不住就算了 */ } };
  const act = async (key: string, run: () => Promise<unknown>, done?: string) => {
    setBusy(key);
    try {
      const result = await run();
      setNote(done ? (typeof result === "number" ? `${done}：新增 ${result} 个` : done) : "");
      if (key === "discover" && typeof result === "string") setNote(result);
      await load();
    } catch (e) {
      onError(String(e));
    } finally {
      setBusy("");
    }
  };

  if (!page) return <div className="hint" style={{ padding: 20 }}><StateIcon name="spinner" label="加载中" spin /></div>;
  const engine = page.engines.find((e) => e.provider === selected);

  return (
    <div className="split">
      <aside className="split-side" style={{ width: 230 }}>
        <div className="split-head"><b>引擎与模型</b></div>
        <div className="split-list">
          <button className={`mitem ${!engine ? "on" : ""}`} onClick={() => pick("roles")}>
            <div className="mitem-title">角色与模型</div>
            <div className="hint">架构师、测试、开发各用什么</div>
          </button>
          <div className="mitem-group">执行引擎</div>
          {page.engines.map((e) => (
            <button key={e.provider} className={`mitem ${selected === e.provider ? "on" : ""}`} onClick={() => pick(e.provider)}>
              <div className="mitem-title">{e.label}</div>
              <div className="hint">{!e.enabled ? <StateIcon name="stop" label="已停用" /> : e.installed ? <StateIcon name="check-circle" label="已就绪" /> : <StateIcon name="alert" label="未检测到" />}</div>
            </button>
          ))}
        </div>
      </aside>
      <div className="split-main" style={{ overflow: "auto" }}>
        <div className="page wide">
          {note && <div className="note" style={{ marginBottom: 10 }}>{note}</div>}
          {engine
            ? <EnginePanel key={engine.provider} engine={engine} models={page.models.filter((m) => m.provider === engine.provider)} busy={busy} act={act} />
            : <Roles page={page} act={act} />}
        </div>
      </div>
    </div>
  );
}

type Act = (key: string, run: () => Promise<unknown>, done?: string) => Promise<void>;

function Roles({ page, act }: { page: ModelsPage; act: Act }) {
  return (
    <>
      <div className="page-head"><div><h2>角色与模型</h2><div className="hint">改动对下一次执行生效。换引擎后，原来的会话不再续接。</div></div></div>
      <table className="cost-table">
        <thead><tr><Th icon="person" label="角色" /><Th icon="gear" label="引擎" /><Th icon="cube" label="模型" /></tr></thead>
        <tbody>{page.roles.map((r) => {
          const options = page.models.filter((m) => m.provider === r.engine && (m.enabled || m.model_id === r.model));
          return (
            <tr key={r.key}>
              <td><b>{r.name}</b></td>
              <td>
                <select value={r.engine} aria-label={`${r.name}的引擎`} onChange={(e) => void act(r.key, () => api.setRole(r.key, e.target.value, ""))}>
                  {page.engines.map((e) => <option key={e.provider} value={e.provider}>{e.label}{e.enabled ? "" : "（已停用）"}</option>)}
                </select>
              </td>
              <td>
                <select value={r.model} aria-label={`${r.name}的模型`} onChange={(e) => void act(r.key, () => api.setRole(r.key, r.engine, e.target.value))}>
                  <option value="">不指定（由命令行决定）</option>
                  {options.map((m) => <option key={m.model_id} value={m.model_id}>{m.label || m.model_id}{m.enabled ? "" : "（已停用）"}</option>)}
                  {r.model && !options.some((m) => m.model_id === r.model) && <option value={r.model}>{r.model}</option>}
                </select>
              </td>
            </tr>
          );
        })}</tbody>
      </table>
      <div className="hint" style={{ marginTop: 10 }}>实际用了哪个模型，可以在“用量”里核对。</div>
    </>
  );
}

function EnginePanel({ engine, models, busy, act }: { engine: Engine; models: Model[]; busy: string; act: Act }) {
  const copilot = engine.provider === "copilot";
  const [path, setPath] = useState(engine.program);
  const [id, setId] = useState("");
  const [label, setLabel] = useState("");
  return (
    <>
      <div className="page-head">
        <div><h2>{engine.label}</h2><div className="hint">{HINT[engine.provider]}</div></div>
        <label className="hint" style={{ display: "flex", gap: 6, alignItems: "center", whiteSpace: "nowrap", flex: "none" }}>
          <input type="checkbox" checked={engine.enabled} onChange={(e) => void act("enable", () => api.setEngineEnabled(engine.provider, e.target.checked))} /> 激活
        </label>
      </div>
      <section className="panel-box">
        <h4 className="group-title">状态</h4>
        <table className="cost-table"><tbody>
          <tr><td><b>可执行文件</b></td><td>{engine.installed ? <span><StateIcon name="check-circle" label="已检测到" /> {engine.version}</span> : <span className="bad"><StateIcon name="alert" label={`没有检测到可用的 ${engine.provider}`} /></span>}</td></tr>
          <tr><td><b>路径</b></td><td>
            {copilot ? (
              <div style={{ display: "flex", gap: 8 }}>
                <input style={{ flex: 1 }} value={path} onChange={(e) => setPath(e.target.value)} />
                <button className="btn" disabled={busy === "path"} onClick={() => void act("path", () => api.setCopilotProgram(path), "已保存路径")} title="保存" aria-label="保存"><StateIcon name="check" /></button>
                <button className="btn" disabled={busy === "install"} title="用 npm 装到应用自己的数据目录，不动系统全局" aria-label="安装" onClick={() => void act("install", () => api.installCopilot(), "已安装")}><StateIcon name="download" label={busy === "install" ? "安装中…" : "安装"} spin={busy === "install"} /></button>
              </div>
            ) : <code>{engine.program}</code>}
          </td></tr>
          {!engine.enabled && <tr><td colSpan={2}><span className="bad">已停用：用它的角色执行时会被拒绝。</span></td></tr>}
        </tbody></table>
      </section>
      <section className="panel-box">
        <div className="page-head" style={{ marginBottom: 6 }}>
          <h4 className="group-title" style={{ margin: 0 }}>可选模型（{models.length}）</h4>
          <button className="btn" disabled={busy === "discover"} title={`读取 ${engine.label} 自己列出的模型`} onClick={() => void act("discover", () => engine.provider === "claude" ? api.discoverClaudeModels() : copilot ? api.discoverCopilotModels() : engine.provider === "codex" ? api.discoverCodexModels() : api.discoverAntigravityModels(), "已读取模型清单")} aria-label="同步模型"><StateIcon name="refresh" spin={busy === "discover"} /> 同步模型</button>
        </div>
        <table className="cost-table">
          <thead><tr><Th icon="cube" label="模型" /><Th icon="doc" label="说明" /><Th icon="check" label="启用" /><th></th></tr></thead>
          <tbody>{models.map((m) => (
            <tr key={m.model_id}>
              <td><b>{m.label && m.label !== m.model_id ? m.label : m.model_id}</b>{m.label && m.label !== m.model_id && <div className="hint"><code>{m.model_id}</code></div>}</td>
              <td className="hint">{m.note || (!m.builtin && "同步或自己添加")}</td>
              <td><input type="checkbox" checked={m.enabled} onChange={(e) => void act(m.model_id, () => api.setModelEnabled(m.provider, m.model_id, e.target.checked))} /></td>
              <td>{!m.builtin && <button className="link" onClick={() => void act(m.model_id, () => api.removeModel(m.provider, m.model_id))} title="删除" aria-label="删除"><StateIcon name="trash" /></button>}</td>
            </tr>))}</tbody>
        </table>
        <div style={{ display: "flex", gap: 8, marginTop: 10 }}>
          <input style={{ width: 240 }} value={id} placeholder="模型名（传给 --model）" onChange={(e) => setId(e.target.value.trim())} />
          <input style={{ flex: 1 }} value={label} placeholder="显示名（可选）" onChange={(e) => setLabel(e.target.value)} />
          <button className="btn primary" disabled={!id} onClick={() => void act("add", async () => { await api.addModel(engine.provider, id, label); setId(""); setLabel(""); })} title="添加" aria-label="添加"><StateIcon name="plus" /></button>
        </div>
      </section>
    </>
  );
}
