// 对话说给谁：先选角色，再选这个角色用哪家、哪个模型。厂商和模型按项目、按角色记住，只影响对话，不改“模型”页的配置；不选就跟随。
import { useEffect, useState } from "react";
import { StateIcon } from "../common";
import { api } from "./api";
import type { ChatView, ModelsPage } from "./types";

export function ModelPicker({ view, role, disabled, onRole, onPick }: { view: ChatView; /** 选中的角色 */ role: string; disabled: boolean; onRole: (role: string) => void; onPick: (engine: string, model: string) => void }) {
  const [page, setPage] = useState<ModelsPage | null>(null);
  const [error, setError] = useState("");
  // 模型页改过之后回来要看到新的，所以每次打开对话都重新读
  useEffect(() => { api.models().then(setPage, (e) => setError(String(e))); }, []);

  const { name, pick, using, last_engine } = view.roles.find((r) => r.key === role) ?? view.roles[0];
  const labelOf = (engine: string) => page?.engines.find((e) => e.provider === engine)?.label ?? engine;
  const modelLabel = (engine: string, model: string) => page?.models.find((m) => m.provider === engine && m.model_id === model)?.label || model || "不指定模型";
  const own = page?.roles.find((r) => r.key === role);
  const follow = own ? `默认：${labelOf(own.engine)} · ${modelLabel(own.engine, own.model)}` : "默认";
  const engine = page?.engines.find((e) => e.provider === using.engine);
  const models = page?.models.filter((m) => m.provider === pick.engine && (m.enabled || m.model_id === pick.model)) ?? [];
  const switched = view.id !== "" && last_engine !== "" && last_engine !== using.engine;

  return (
    <div className="model-picker">
      <div className="row">
        <select className="pick-role" value={role} disabled={disabled} aria-label="说给谁" title="说给谁：每个角色有自己的上下文，换角色时会带上它没听到的对话" onChange={(e) => onRole(e.target.value)}>
          {view.roles.map((r) => <option key={r.key} value={r.key}>{r.name}</option>)}
        </select>
        <select value={pick.engine} disabled={disabled || !page} aria-label={`${name}用的厂商`} title={`${name}用哪家。只影响这个项目的对话，不改“模型”页的配置`} onChange={(e) => onPick(e.target.value, "")}>
          <option value="">{follow}</option>
          {page?.engines.filter((e) => e.enabled || e.provider === pick.engine).map((e) => (
            <option key={e.provider} value={e.provider} disabled={!e.installed && e.provider !== pick.engine}>{e.label}{!e.enabled ? "（已停用）" : !e.installed ? "（没装）" : ""}</option>
          ))}
          {!page && pick.engine && <option value={pick.engine}>{pick.engine}</option>}
        </select>
        {pick.engine && (
          <select value={pick.model} disabled={disabled || !page} aria-label={`${name}用的模型`} onChange={(e) => onPick(pick.engine, e.target.value)}>
            <option value="">不指定（由命令行决定）</option>
            {models.map((m) => <option key={m.model_id} value={m.model_id}>{m.label || m.model_id}{m.enabled ? "" : "（已停用）"}</option>)}
            {pick.model && !models.some((m) => m.model_id === pick.model) && <option value={pick.model}>{pick.model}</option>}
          </select>
        )}
      </div>
      {error && <div className="hint">读不到引擎和模型：{error}</div>}
      {engine && (!engine.enabled || !engine.installed) && <div className="note warn">{engine.label} {engine.enabled ? "没有检测到" : "已停用"}，发出去会失败。换一个，或到“模型”页处理。</div>}
      {switched && <div className="hint"><StateIcon name="refresh" /> 从 {labelOf(last_engine)} 换到 {labelOf(using.engine)}：它看不到之前的会话，发送时会带上最近的对话和已改的文件。</div>}
      {using.engine !== "claude" && <div className="hint">{labelOf(using.engine)} 不能中途提问或弹审批，有疑问会写在回复里。</div>}
    </div>
  );
}
