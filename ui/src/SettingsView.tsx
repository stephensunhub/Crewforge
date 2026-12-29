// 设置页：并发、暂停与额度线、无响应上限、沙箱网络白名单、防睡眠。数据在应用数据目录的 settings.toml。
import { StateIcon } from "./common";
import { useCallback, useEffect, useState } from "react";
import { ask } from "@tauri-apps/plugin-dialog";
import { api } from "./studio/api";
import type { Settings, SettingsPage } from "./studio/types";

const RULES = [
  ["common", "通用", "所有角色都带"],
  ["architect", "架构师", "只给架构师"],
  ["tester", "测试", "只给测试"],
  ["developer", "开发", "只给开发"],
] as const;

export function SettingsView({ onError }: { onError: (m: string) => void }) {
  const [page, setPage] = useState<SettingsPage | null>(null);
  const [draft, setDraft] = useState<Settings | null>(null);
  const [domain, setDomain] = useState("");
  const [rules, setRules] = useState<Record<string, { saved: string; draft: string }>>({});

  const load = useCallback(async () => {
    try {
      const next = await api.settings();
      setPage(next);
      setDraft(next.settings);
      const texts = await Promise.all(RULES.map(([key]) => api.rules(key)));
      // 别的设置保存后也会重读：没保存的编辑要留着
      setRules((old) => Object.fromEntries(RULES.map(([key], i) => {
        const r = old[key];
        return [key, { saved: texts[i], draft: r && r.draft !== r.saved ? r.draft : texts[i] }];
      })));
    } catch (e) {
      onError(String(e));
    }
  }, [onError]);
  useEffect(() => { void load(); }, [load]);

  const act = async (run: () => Promise<unknown>) => {
    try { await run(); await load(); } catch (e) { onError(String(e)); }
  };

  if (!page || !draft) return <div className="hint" style={{ padding: 20 }}><StateIcon name="spinner" label="加载中" spin /></div>;
  const saved = page.settings;
  const dirty = JSON.stringify(draft) !== JSON.stringify(saved);
  const number = (key: "concurrency" | "silence_minutes" | "pause_at_percent", min: number, max: number) => (
    <input type="number" min={min} max={max} style={{ width: 90 }} value={draft[key]}
      onChange={(e) => setDraft({ ...draft, [key]: Math.max(min, Math.min(max, Math.round(Number(e.target.value)) || 0)) })} />
  );

  const addDomain = () => act(async () => {
    const checked = await api.checkDomain(domain);
    if (checked.warning && !(await ask(`把 ${checked.domain} 加入沙箱网络白名单？\n\n⚠ ${checked.warning}`, { title: "加入白名单", kind: "warning", okLabel: "加入", cancelLabel: "取消" }))) return;
    await api.addDomain(checked.domain);
    setDomain("");
  });

  return (
    <div className="page narrow">
      <div className="page-head"><div><h2>设置</h2><div className="hint">改动对下一次执行生效。</div></div></div>
      <div className="form">
        <div className="setting">
          <b>并发上限</b>
          <div className="hint">同时运行的会话数，超出的排队。所有会话共享同一份订阅额度。</div>
          {number("concurrency", 1, 50)}
        </div>
        <div className="setting">
          <b>额度与暂停</b>
          <div className="hint">订阅额度（5 小时或 7 天窗口）用到这个百分比后，不再开始新的执行，填 0 表示不限。读数来自最近一次调用，过了重置时间自动失效。只对 Claude 生效。</div>
          <label className="tog">暂停线 {number("pause_at_percent", 0, 100)} %</label>
          <label className="tog"><input type="checkbox" checked={draft.paused} onChange={(e) => setDraft({ ...draft, paused: e.target.checked })} />手动暂停新的执行</label>
        </div>
        <div className="setting">
          <b>无响应上限</b>
          <div className="hint">会话连续这么久没有任何输出就终止，填 0 表示不限。</div>
          <label className="tog">{number("silence_minutes", 0, 600)} 分钟</label>
        </div>
        <div className="setting">
          <b>执行期间防止 Mac 睡眠</b>
          <label className="tog"><input type="checkbox" checked={draft.keep_awake} onChange={(e) => setDraft({ ...draft, keep_awake: e.target.checked })} />有会话在跑时不让 Mac 因空闲而睡眠</label>
        </div>
        <div className="form-btns">
          {dirty && <button className="btn" onClick={() => setDraft(saved)} title="还原" aria-label="还原"><StateIcon name="undo" /></button>}
          <button className="btn primary" disabled={!dirty} onClick={() => void act(() => api.saveLimits(draft))} title="保存" aria-label="保存"><StateIcon name="check" /></button>
        </div>

        {RULES.map(([key, name, who]) => {
          const r = rules[key];
          if (!r) return null;
          const edit = (draft: string) => setRules({ ...rules, [key]: { ...r, draft } });
          return (
            <div className="setting" key={key}>
              <b>{name}规范</b>
              <div className="hint">{who}，所有项目每次执行时带上。和角色职责、项目自己的约定冲突时以后两者为准。清空则不带。</div>
              <textarea aria-label={`${name}规范`} style={{ maxHeight: "none", height: 170, resize: "vertical", margin: "8px 0" }} value={r.draft} onChange={(e) => edit(e.target.value)} />
              <div className="form-btns">
                {r.draft !== r.saved && <button className="btn" onClick={() => edit(r.saved)} title="还原" aria-label="还原"><StateIcon name="undo" /></button>}
                <button className="btn primary" disabled={r.draft === r.saved} onClick={() => void act(() => api.saveRules(key, r.draft))} title="保存" aria-label="保存"><StateIcon name="check" /></button>
              </div>
            </div>
          );
        })}

        <div className="setting">
          <b>沙箱网络白名单</b>
          <div className="hint">会话里的命令跑在沙箱里，只能连白名单里的域名，其他域名每次都要问你。</div>
          <div className="hint" style={{ marginTop: 6 }}>内置（不能删）：{page.builtin_domains.map((x) => <code key={x} style={{ marginRight: 8 }}>{x}</code>)}</div>
          <div style={{ margin: "8px 0", display: "grid", gap: 4 }}>
            {page.domains.length === 0 && <div className="hint">你还没有添加过。</div>}
            {page.domains.map((d) => (
              <div key={d.domain} style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" }}>
                <code>{d.domain}</code>
                {d.warning && <span className="badge" title={d.warning} style={{ color: "var(--warn)", borderColor: "var(--warn)" }}>共享托管，有外传风险</span>}
                <button className="link" onClick={() => void act(() => api.removeDomain(d.domain))} title="移除" aria-label="移除"><StateIcon name="trash" /></button>
              </div>
            ))}
          </div>
          <div className="row" style={{ gap: 8, alignItems: "center" }}>
            <input style={{ width: 280 }} placeholder="例如 proxy.golang.org" value={domain} onChange={(e) => setDomain(e.target.value)} />
            <button className="btn primary" disabled={!domain.trim()} onClick={() => void addDomain()} title="添加" aria-label="添加"><StateIcon name="plus" /></button>
          </div>
        </div>
        <div className="setting">
          <b>执行引擎</b>
          <div className="hint">Claude Code：<code>{page.claude_version}</code>。启停、模型和 Copilot 在“模型”页。</div>
        </div>
        <div className="setting">
          <b>数据目录</b>
          <code className="hint">{page.data_dir}</code>
        </div>
      </div>
    </div>
  );
}
