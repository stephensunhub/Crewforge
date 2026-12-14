import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { StateIcon, Th } from "./common";
import { PURPOSE_ICON } from "./studio/Transcript";
import { api } from "./studio/api";
import type { CallRec, CostGroup, SeriesPoint, Totals, UsageFilter, UsageOverview, UsagePageData } from "./studio/types";

// ---------- 格式化 ----------
const fmtInt = (n: number) => n.toLocaleString("zh-CN");
const fmtTok = (n: number) => (n >= 1e9 ? `${(n / 1e9).toFixed(2)}B` : n >= 1e6 ? `${(n / 1e6).toFixed(2)}M` : n >= 1e4 ? `${(n / 1e3).toFixed(1)}K` : fmtInt(n));
const fmtCost = (n: number) => `$${n < 1 ? n.toFixed(4) : n.toFixed(2)}`;
const pct = (n: number | null) => (n == null ? "—" : `${(n * 100).toFixed(1)}%`);
const dur = (ms: number) => (ms >= 60_000 ? `${(ms / 60_000).toFixed(1)} 分钟` : `${(ms / 1000).toFixed(1)} 秒`);
const durC = (ms: number) => (ms >= 60_000 ? `${(ms / 60_000).toFixed(1)}分` : `${(ms / 1000).toFixed(0)}秒`);
const hm = (ts: number) => { const d = new Date(ts); const p = (n: number) => String(n).padStart(2, "0"); return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`; };
const ctxOf = (t: Totals) => t.input_tokens + t.cache_read_tokens + t.cache_creation_tokens;
const allTok = (t: Totals) => ctxOf(t) + t.output_tokens;
const hit = (t: Totals) => (ctxOf(t) > 0 ? t.cache_read_tokens / ctxOf(t) : null);
const okRate = (t: Totals) => (t.turns > 0 ? (t.turns - t.errors) / t.turns : null);
const callTok = (r: CallRec) => (r.input_tokens ?? 0) + (r.output_tokens ?? 0) + (r.cache_read_tokens ?? 0) + (r.cache_creation_tokens ?? 0);
const hasTok = (r: CallRec) => [r.input_tokens, r.output_tokens, r.cache_read_tokens, r.cache_creation_tokens].some((x) => x != null);

// ---------- 时间范围 ----------
type Preset = "today" | "1d" | "7d" | "14d" | "30d" | "all" | "custom";
/** 时间范围：图标表示种类，几天的数字本身就是内容，保留。 */
const PRESET_VIEW: Record<Preset, { icon: string; n?: string }> = {
  today: { icon: "sun" }, "1d": { icon: "clock", n: "24" }, "7d": { icon: "calendar", n: "7" }, "14d": { icon: "calendar", n: "14" },
  "30d": { icon: "calendar", n: "30" }, all: { icon: "infinity" }, custom: { icon: "sliders" },
};
const PRESETS: [Preset, string][] = [["today", "今天"], ["1d", "24 小时"], ["7d", "7 天"], ["14d", "14 天"], ["30d", "30 天"], ["all", "全部"], ["custom", "自定义"]];
const dayStart = (d: Date) => { const x = new Date(d); x.setHours(0, 0, 0, 0); return x.getTime(); };
function resolveRange(p: Preset, from: string, to: string): { since: number | null; until: number | null } {
  const now = Date.now();
  switch (p) {
    case "today": return { since: dayStart(new Date()), until: null };
    case "1d": return { since: now - 86_400_000, until: null };
    case "7d": return { since: now - 7 * 86_400_000, until: null };
    case "14d": return { since: now - 14 * 86_400_000, until: null };
    case "30d": return { since: now - 30 * 86_400_000, until: null };
    case "custom": {
      const s = from ? dayStart(new Date(from + "T00:00:00")) : null;
      const u = to ? dayStart(new Date(to + "T00:00:00")) + 86_400_000 - 1 : null;
      return { since: s, until: u };
    }
    default: return { since: null, until: null };
  }
}

// ---------- 记住用户的选择 ----------
function useRemembered<T extends string | number | boolean>(key: string, init: T): [T, (v: T) => void] {
  const [v, setV] = useState<T>(() => { try { const s = localStorage.getItem(key); return s == null ? init : (JSON.parse(s) as T); } catch { return init; } });
  const set = useCallback((x: T) => { setV(x); try { localStorage.setItem(key, JSON.stringify(x)); } catch { /* 忽略 */ } }, [key]);
  return [v, set];
}

// ---------- 指标与图表 ----------
type Metric = "requests" | "cost" | "tokens";
const METRIC_LABEL: Record<Metric, string> = { requests: "请求数", cost: "估算费用", tokens: "Token 总量" };
const metricVal = (t: Totals, m: Metric) => (m === "requests" ? t.turns : m === "cost" ? t.cost_usd : allTok(t));
const TOKEN_PARTS: [keyof Totals, string, string][] = [
  ["cache_read_tokens", "缓存读", "var(--ok)"], ["cache_creation_tokens", "缓存写", "var(--warn)"], ["input_tokens", "新输入", "var(--accent)"], ["output_tokens", "输出", "#9aa0a6"],
];

function MetricCell({ label, value, sub, selected, onSelect, help }: { label: string; value: string; sub?: string; selected?: boolean; onSelect?: () => void; help?: string }) {
  const body = (<><span className="u-cell-label" title={help}>{label}{help && <i className="u-q">?</i>}</span><b className="u-cell-value">{value}</b>{sub && <span className="u-cell-sub">{sub}</span>}</>);
  return onSelect
    ? <button className={`u-cell ${selected ? "on" : ""}`} onClick={onSelect} aria-pressed={selected}>{body}</button>
    : <div className="u-cell static">{body}</div>;
}

function Trend({ series, metric, hourly }: { series: SeriesPoint[]; metric: Metric; hourly: boolean }) {
  const [hover, setHover] = useState<number | null>(null);
  if (series.length === 0 || series.every((p) => p.totals.turns === 0)) return <div className="hint" style={{ padding: "26px 16px" }}>这个范围内还没有调用。</div>;
  const W = 900, H = 170, padL = 6, padB = 22;
  const vals = series.map((p) => metricVal(p.totals, metric));
  const max = Math.max(1e-9, ...vals);
  const step = (W - padL) / series.length;
  const bw = Math.max(2, Math.min(40, step - 3));
  const tickEvery = Math.ceil(series.length / (hourly ? 12 : 10));
  return (
    <div style={{ position: "relative" }}>
      <svg viewBox={`0 0 ${W} ${H + padB}`} className="u-chart" role="img" aria-label={`${METRIC_LABEL[metric]}趋势`} onMouseLeave={() => setHover(null)}>
        {[0.25, 0.5, 0.75, 1].map((g) => <line key={g} x1={padL} x2={W} y1={H - g * (H - 12)} y2={H - g * (H - 12)} stroke="var(--line)" strokeDasharray="3 4" opacity=".6" />)}
        {series.map((p, i) => {
          const x = padL + i * step + (step - bw) / 2;
          const total = vals[i];
          const h = (total / max) * (H - 12);
          let y = H;
          const segs: [number, string][] = metric === "tokens"
            ? TOKEN_PARTS.map(([k, , c]) => [Number(p.totals[k]) / Math.max(1, total) * h, c])
            : [[h, "var(--accent)"]];
          return (
            <g key={p.ts} onMouseEnter={() => setHover(i)}>
              <rect x={padL + i * step} y={0} width={step} height={H} fill="transparent" />
              {total > 0 && segs.map(([sh, c], j) => { y -= sh; return sh > 0 ? <rect key={j} x={x} y={y} width={bw} height={sh} fill={c} opacity={hover === i ? 1 : 0.85} rx="1.5" /> : null; })}
              {i % tickEvery === 0 && <text x={x + bw / 2} y={H + 15} textAnchor="middle" fontSize="10" fill="var(--muted)">{hourly ? p.label.slice(6) : p.label.slice(5)}</text>}
            </g>
          );
        })}
      </svg>
      {hover != null && (() => {
        const p = series[hover], t = p.totals;
        return (
          <div className="u-tip" style={{ left: `${Math.min(80, Math.max(2, ((hover + 0.5) / series.length) * 100 - 8))}%` }}>
            <b>{p.label}</b>
            <div>请求 {fmtInt(t.turns)}{t.errors > 0 && <span className="bad"> · {t.errors} 出错</span>}</div>
            <div>费用 {t.turns_with_cost === 0 ? "—" : fmtCost(t.cost_usd)}</div>
            <div>Token {t.turns_with_tokens === 0 ? "—" : fmtTok(allTok(t))}</div>
            {t.turns_with_tokens > 0 && <div className="hint">新输入 {fmtTok(t.input_tokens)} · 输出 {fmtTok(t.output_tokens)} · 缓存读 {fmtTok(t.cache_read_tokens)} · 缓存写 {fmtTok(t.cache_creation_tokens)}</div>}
          </div>
        );
      })()}
      {metric === "tokens" && <div className="u-legend">{TOKEN_PARTS.map(([, l, c]) => <span key={l}><i style={{ background: c }} />{l}</span>)}</div>}
    </div>
  );
}

function Heatmap({ days, metric }: { days: SeriesPoint[]; metric: Metric }) {
  const map = new Map(days.map((d) => [d.label, d.totals]));
  const today = new Date(); today.setHours(0, 0, 0, 0);
  const weeks = 53;
  const start = new Date(today); start.setDate(start.getDate() - (weeks * 7 - 1) - 0);
  start.setDate(start.getDate() - start.getDay());
  const cells: { date: string; v: number; t?: Totals; future: boolean }[][] = [];
  const iso = (d: Date) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
  const d = new Date(start);
  while (d <= today || cells.length === 0 || cells[cells.length - 1].length < 7) {
    if (d.getDay() === 0) cells.push([]);
    const key = iso(d); const t = map.get(key);
    cells[cells.length - 1].push({ date: key, v: t ? metricVal(t, metric) : 0, t, future: d > today });
    d.setDate(d.getDate() + 1);
    if (cells.length > weeks + 1) break;
  }
  const vs = cells.flat().map((c) => c.v).filter((v) => v > 0).sort((a, b) => a - b);
  const level = (v: number) => (v <= 0 ? 0 : vs.length === 0 ? 0 : 1 + Math.min(3, Math.floor((vs.indexOf(v) / vs.length) * 4)));
  const shade = ["var(--line)", "color-mix(in srgb, var(--accent) 30%, var(--panel))", "color-mix(in srgb, var(--accent) 55%, var(--panel))", "color-mix(in srgb, var(--accent) 80%, var(--panel))", "var(--accent)"];
  const size = 12, gap = 3;
  return (
    <div style={{ overflowX: "auto", padding: "12px 16px" }}>
      <svg width={cells.length * (size + gap)} height={7 * (size + gap)} role="img" aria-label={`${METRIC_LABEL[metric]}热力图`}>
        {cells.map((col, x) => col.map((c, y) => (c.future ? null : (
          <rect key={c.date} x={x * (size + gap)} y={y * (size + gap)} width={size} height={size} rx="2.5" fill={shade[level(c.v)]}>
            <title>{`${c.date}：${c.t ? `${fmtInt(c.t.turns)} 次请求 · ${c.t.turns_with_cost ? fmtCost(c.t.cost_usd) : "—"} · ${fmtTok(allTok(c.t))} token` : "没有调用"}`}</title>
          </rect>
        ))))}
      </svg>
      <div className="hint" style={{ marginTop: 6 }}>最近一年每天的{METRIC_LABEL[metric]}，颜色越深越多。</div>
    </div>
  );
}

// ---------- 下拉过滤 ----------
function FilterSelect({ label, icon, value, groups, onChange }: { icon: string; label: string; value: string | null | undefined; groups: CostGroup[]; onChange: (v: string | null) => void }) {
  return (
    <span className="u-filter" title={label}>
    <StateIcon name={icon} />
    <select className={`u-pill ${value ? "active" : ""}`} value={value ?? ""} onChange={(e) => onChange(e.target.value || null)} aria-label={label}>
      <option value="">全部</option>
      {groups.map((g) => <option key={g.key} value={g.key}>{g.label}（{g.totals.turns}）</option>)}
      {value && !groups.some((g) => g.key === value) && <option value={value}>{value}</option>}
    </select>
    </span>
  );
}

// ---------- 请求明细 ----------
type ColId = "time" | "engine" | "employee" | "subject" | "model" | "cost" | "input" | "output" | "cacheRead" | "cacheWrite" | "hit" | "speed" | "ttft" | "dur" | "status";
const COL_ICON: Record<string, string> = { time: "calendar", engine: "gear", employee: "person", subject: "tag", model: "cube", cost: "coin", input: "download", output: "upload", cacheRead: "cache-read", cacheWrite: "cache-write", hit: "percent", speed: "bolt", ttft: "stopwatch", dur: "clock", status: "check-circle" };
const COLS: { id: ColId; label: string; on: boolean; locked?: boolean }[] = [
  { id: "time", label: "时间", on: true, locked: true }, { id: "engine", label: "引擎", on: true }, { id: "employee", label: "角色", on: true },
  { id: "subject", label: "用途 / 内容", on: true }, { id: "model", label: "模型", on: true }, { id: "cost", label: "费用", on: true },
  { id: "input", label: "新输入", on: true }, { id: "output", label: "输出", on: true }, { id: "cacheRead", label: "缓存读", on: true },
  { id: "cacheWrite", label: "缓存写", on: false }, { id: "hit", label: "命中率", on: false }, { id: "speed", label: "速度", on: false },
  { id: "ttft", label: "首字", on: true }, { id: "dur", label: "耗时", on: true }, { id: "status", label: "状态", on: false },
];
const ENGINE_SHORT: Record<string, string> = { copilot: "Copilot", codex: "Codex", antigravity: "Antigravity" };
const ENGINE_NAME: Record<string, string> = { ...ENGINE_SHORT, copilot: "GitHub Copilot" };
const modelOf = (r: CallRec) => (r.models.length > 0 ? r.models.map((m) => m.model.replace(/^claude-/, "")).join("、") : r.model ?? "未记录");
const speedOf = (r: CallRec) => (r.duration_ms && r.output_tokens ? r.output_tokens / (r.duration_ms / 1000) : null);
const hitOf = (r: CallRec) => { const c = (r.input_tokens ?? 0) + (r.cache_read_tokens ?? 0) + (r.cache_creation_tokens ?? 0); return c > 0 ? (r.cache_read_tokens ?? 0) / c : null; };
const costCell = (r: CallRec) => (r.cost_usd != null ? fmtCost(r.cost_usd) : r.premium_requests != null ? `${r.premium_requests} 高级请求` : "—");

function LogTable({ filter, refreshKey, onOpen }: { filter: UsageFilter; refreshKey: number; onOpen: (r: CallRec) => void }) {
  const [page, setPage] = useState(0);
  const [size, setSize] = useRemembered<number>("usage.pageSize", 20);
  const [cols, setCols] = useRemembered<string>("usage.cols", COLS.filter((c) => c.on).map((c) => c.id).join(","));
  const [menu, setMenu] = useState(false);
  const [data, setData] = useState<UsagePageData | null>(null);
  const key = JSON.stringify(filter);
  useEffect(() => { setPage(0); }, [key, size]);
  useEffect(() => { void api.usageCalls(filter, page, size).then(setData).catch(() => undefined); }, [key, page, size, refreshKey]); // eslint-disable-line react-hooks/exhaustive-deps
  const visible = COLS.filter((c) => c.locked || cols.split(",").includes(c.id));
  const pages = data ? Math.max(1, Math.ceil(data.total / size)) : 1;
  const cell = (r: CallRec, id: ColId) => {
    switch (id) {
      case "time": return hm(r.ts);
      case "engine": return ENGINE_SHORT[r.provider] ?? "Claude";
      case "employee": return <b>{r.employee}</b>;
      case "subject": return <>{r.purpose_label}{r.subject && <div className="hint" title={r.subject}>{r.subject.length > 26 ? `${r.subject.slice(0, 26)}…` : r.subject}</div>}</>;
      case "model": return <span className="hint">{modelOf(r)}</span>;
      case "cost": return costCell(r);
      case "input": return r.input_tokens == null ? "—" : fmtTok(r.input_tokens);
      case "output": return r.output_tokens == null ? "—" : fmtTok(r.output_tokens);
      case "cacheRead": return r.cache_read_tokens == null ? "—" : fmtTok(r.cache_read_tokens);
      case "cacheWrite": return r.cache_creation_tokens == null ? "—" : fmtTok(r.cache_creation_tokens);
      case "hit": return pct(hitOf(r));
      case "speed": { const s = speedOf(r); return s == null ? "—" : `${s.toFixed(1)} tok/s`; }
      case "ttft": return r.ttft_ms == null ? "—" : dur(r.ttft_ms);
      case "dur": return r.duration_ms == null ? "—" : dur(r.duration_ms);
      case "status": return r.is_error ? <span className="bad">出错 · {r.subtype}</span> : "成功";
    }
  };
  return (
    <div>
      <div className="u-toolbar">
        <div style={{ position: "relative" }}>
          <button className="btn" onClick={() => setMenu((v) => !v)} aria-label="显示的列" title="显示的列"><StateIcon name="columns" /></button>
          {menu && (
            <div className="u-menu" onMouseLeave={() => setMenu(false)}>
              {COLS.map((c) => (
                <label key={c.id}><input type="checkbox" checked={c.locked || cols.split(",").includes(c.id)} disabled={c.locked}
                  onChange={(e) => { const s = new Set(cols.split(",")); e.target.checked ? s.add(c.id) : s.delete(c.id); setCols(COLS.filter((x) => s.has(x.id)).map((x) => x.id).join(",")); }} /> {c.label}</label>
              ))}
            </div>
          )}
        </div>
      </div>
      {!data ? <div className="hint" style={{ padding: 16 }}><StateIcon name="spinner" label="加载中" spin /></div> : data.rows.length === 0 ? <div className="hint" style={{ padding: 16 }}>没有符合条件的调用。</div> : (
        <div style={{ overflowX: "auto" }}>
          <table className="cost-table u-table">
            <thead><tr>{visible.map((c) => <Th key={c.id} icon={COL_ICON[c.id] ?? "dot"} label={c.label} />)}</tr></thead>
            <tbody>{data.rows.map((r) => (
              <tr key={r.event_id} className={`clickable ${r.is_error ? "row-bad" : ""}`} onClick={() => onOpen(r)} tabIndex={0} onKeyDown={(e) => e.key === "Enter" && onOpen(r)}>
                {visible.map((c) => <td key={c.id}>{cell(r, c.id)}</td>)}
              </tr>))}</tbody>
          </table>
        </div>
      )}
      <div className="u-pager">
        <span className="hint">共 {data?.total ?? 0} 条</span>
        <span style={{ flex: 1 }} />
        <select value={size} onChange={(e) => setSize(Number(e.target.value))} aria-label="每页条数">{[10, 20, 50, 100].map((n) => <option key={n} value={n}>{n} 条/页</option>)}</select>
        <button className="btn" disabled={page === 0} onClick={() => setPage(page - 1)} title="上一页" aria-label="上一页"><StateIcon name="prev" /></button>
        <span className="hint">{page + 1} / {pages}</span>
        <button className="btn" disabled={page + 1 >= pages} onClick={() => setPage(page + 1)} title="下一页" aria-label="下一页"><StateIcon name="next" /></button>
      </div>
    </div>
  );
}

// ---------- 请求详情 ----------
function Detail({ r, onClose }: { r: CallRec; onClose: () => void }) {
  const sp = speedOf(r);
  const ROW_ICON: Record<string, string> = { 时间: "calendar", 引擎: "gear", 角色: "person", 项目: "folder", 用途: "tag", 内容: "doc", 模型: "cube", "事件 ID": "dot", 会话: "chat", 新输入: "download", 输出: "upload", 缓存读: "cache-read", 缓存写: "cache-write", 命中率: "percent", 真实总量: "layers", 估算费用: "coin", 高级请求: "coin", 耗时: "clock", 首字时间: "stopwatch", 输出速度: "bolt" };
  const row = (k: string, v: React.ReactNode) => <tr><td className="hint" style={{ width: 120 }}>{ROW_ICON[k] ? <StateIcon name={ROW_ICON[k]} label={k} /> : k}</td><td>{v}</td></tr>;
  return (
    <div className="u-drawer-wrap" onClick={onClose}>
      <aside className="u-drawer" onClick={(e) => e.stopPropagation()} role="dialog" aria-label="请求详情">
        <div className="page-head"><h3 style={{ margin: 0 }}>请求详情</h3><button className="btn" onClick={onClose} title="关闭" aria-label="关闭"><StateIcon name="x" /></button></div>
        <h4 className="group-title">基本信息</h4>
        <table className="cost-table"><tbody>
          {row("时间", hm(r.ts))}{row("引擎", ENGINE_NAME[r.provider] ?? "Claude Code")}{row("角色", r.employee)}
          {row("项目", r.project || "—")}{row("用途", r.purpose_label)}{row("内容", r.subject || "—")}{row("模型", modelOf(r))}
          {row("事件 ID", <code>{r.event_id}</code>)}{r.session_id && row("会话", <code>{r.session_id}</code>)}
        </tbody></table>
        <h4 className="group-title">Token</h4>
        {!hasTok(r) ? <div className="hint">这次调用没有 token 数据{r.provider === "copilot" ? "（Copilot 只按高级请求计量）" : ""}。</div> : (
          <table className="cost-table"><tbody>
            {row("新输入", fmtInt(r.input_tokens ?? 0))}{row("输出", fmtInt(r.output_tokens ?? 0))}{row("缓存读", fmtInt(r.cache_read_tokens ?? 0))}{row("缓存写", fmtInt(r.cache_creation_tokens ?? 0))}
            {row("命中率", pct(hitOf(r)))}{row("真实总量", <b>{fmtInt(callTok(r))}</b>)}
          </tbody></table>
        )}
        <h4 className="group-title">费用</h4>
        <table className="cost-table"><tbody>
          {row("估算费用", r.cost_usd != null ? fmtCost(r.cost_usd) : "—")}
          {r.premium_requests != null && row("高级请求", r.premium_requests)}
          {r.models.length > 1 && r.models.map((m) => row(m.model, `${m.cost_usd != null ? fmtCost(m.cost_usd) : "—"} · 输出 ${fmtTok(m.output)} · 缓存读 ${fmtTok(m.cache_read)}`))}
        </tbody></table>
        <div className="hint">费用是 CLI 报告的等值估算，不是订阅账单上的实际扣费。</div>
        <h4 className="group-title">性能</h4>
        <table className="cost-table"><tbody>
          {row("耗时", r.duration_ms == null ? "—" : dur(r.duration_ms))}{row("首字时间", r.ttft_ms == null ? "没有记录" : dur(r.ttft_ms))}
          {row("输出速度", sp == null ? "—" : `${sp.toFixed(1)} token/秒（输出 token ÷ 整轮耗时，包含工具执行时间）`)}
        </tbody></table>
        {r.is_error && (<><h4 className="group-title">错误</h4><div className="note bad">{r.subtype || "执行出错"}</div></>)}
      </aside>
    </div>
  );
}

// ---------- 统计表 ----------
const TAB_ICON_BY_LABEL: Record<string, string> = { 模型: "cube", 角色: "person", 项目: "folder", 用途: "tag" };
function StatsTable({ groups, nameLabel }: { groups: CostGroup[]; nameLabel: string }) {
  if (groups.length === 0) return <div className="hint" style={{ padding: 16 }}>这个范围内还没有数据。</div>;
  return (
    <div style={{ overflowX: "auto" }}>
      <table className="cost-table u-table">
        <thead><tr><Th icon={TAB_ICON_BY_LABEL[nameLabel] ?? "tag"} label={nameLabel} /><Th icon="list" label="请求" /><Th icon="layers" label="Token 总量" /><Th icon="download" label="新输入" /><Th icon="upload" label="输出" /><Th icon="cache-read" label="缓存读" /><Th icon="cache-write" label="缓存写" /><Th icon="percent" label="命中率" /><Th icon="coin" label="费用" /><Th icon="coin-avg" label="平均费用/次" /><Th icon="check-circle" label="成功率" /></tr></thead>
        <tbody>{groups.map((g) => {
          const t = g.totals, tk = t.turns_with_tokens > 0, co = t.turns_with_cost > 0;
          return (
            <tr key={g.key}>
              <td><b>{g.label}</b></td><td>{fmtInt(t.turns)}</td>
              <td>{tk ? fmtTok(allTok(t)) : "—"}</td><td>{tk ? fmtTok(t.input_tokens) : "—"}</td><td>{tk ? fmtTok(t.output_tokens) : "—"}</td>
              <td>{tk ? fmtTok(t.cache_read_tokens) : "—"}</td><td>{tk ? fmtTok(t.cache_creation_tokens) : "—"}</td><td>{tk ? pct(hit(t)) : "—"}</td>
              <td>{co ? fmtCost(t.cost_usd) : t.premium_requests > 0 ? `${t.premium_requests} 高级请求` : "—"}</td>
              <td>{co ? fmtCost(t.cost_usd / t.turns_with_cost) : "—"}</td><td>{pct(okRate(t))}</td>
            </tr>
          );
        })}</tbody>
      </table>
    </div>
  );
}

// ---------- 页面 ----------
type Tab = "logs" | "model" | "employee" | "project" | "purpose";
const TABS: [Tab, string][] = [["logs", "请求明细"], ["model", "模型"], ["employee", "角色"], ["project", "项目"], ["purpose", "用途"]];
const TAB_ICON: Record<Tab, string> = { logs: "list", model: "cube", employee: "person", project: "folder", purpose: "tag" };
const PURPOSES: [string, string][] = [["design", "设计"], ["review", "复核"], ["check", "核对"], ["cases", "用例"], ["split", "拆任务"], ["revise", "按意见修改"], ["discuss", "项目准备"], ["arch", "架构会话"], ["compact", "压缩会话"], ["setup", "搭测试框架"], ["test", "写测试"], ["implement", "实现"], ["maps", "更新地图"], ["vibe", "对话"]];

export function UsageView({ onError }: { onError: (m: string) => void }) {
  const [preset, setPreset] = useRemembered<Preset>("usage.preset", "7d");
  const [from, setFrom] = useRemembered<string>("usage.from", "");
  const [to, setTo] = useRemembered<string>("usage.to", "");
  const [metric, setMetric] = useRemembered<Metric>("usage.metric", "cost");
  const [saved, setTab] = useRemembered<Tab>("usage.tab", "logs");
  const tab: Tab = TABS.some(([k]) => k === saved) ? saved : "logs";
  const [refreshMs, setRefreshMs] = useRemembered<number>("usage.refresh", 0);
  const [provider, setProvider] = useState<string | null>(null);
  const [employee, setEmployee] = useState<string | null>(null);
  const [project, setProject] = useState<string | null>(null);
  const [model, setModel] = useState<string | null>(null);
  const [purpose, setPurpose] = useState<string | null>(null);
  const [status, setStatus] = useState<"ok" | "error" | null>(null);
  const [ov, setOv] = useState<UsageOverview | null>(null);
  const [stats, setStats] = useState<CostGroup[]>([]);
  const [detail, setDetail] = useState<CallRec | null>(null);
  const [settings, setSettings] = useState(false);
  const [tick, setTick] = useState(0);
  const range = useMemo(() => resolveRange(preset, from, to), [preset, from, to, tick]); // eslint-disable-line react-hooks/exhaustive-deps
  const filter: UsageFilter = useMemo(() => ({ ...range, provider, employeeId: employee, projectId: project, model, purpose, status }), [range, provider, employee, project, model, purpose, status]);
  const fkey = JSON.stringify(filter);

  const load = useCallback(async () => {
    try { setOv(await api.usageOverview(filter)); } catch (e) { onError(String(e)); }
  }, [fkey]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => { void load(); }, [load, tick]);
  useEffect(() => {
    if (tab === "logs") return;
    void api.usageStats(filter, tab).then(setStats).catch((e) => onError(String(e)));
  }, [tab, fkey, tick]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => { if (refreshMs <= 0) return; const t = window.setInterval(() => setTick((x) => x + 1), refreshMs); return () => window.clearInterval(t); }, [refreshMs]);
  const lastLoaded = useRef(Date.now());
  useEffect(() => { if (ov) lastLoaded.current = Date.now(); }, [ov]);

  if (!ov) return <div className="hint" style={{ padding: 20 }}><StateIcon name="spinner" label="加载中" spin /></div>;
  const t = ov.summary;
  const counts: Record<Tab, number | null> = { logs: t.turns, model: ov.models.length, employee: ov.employees.length, project: ov.projects.length, purpose: null };
  const clearAll = () => { setProvider(null); setEmployee(null); setProject(null); setModel(null); setPurpose(null); setStatus(null); };
  const anyFilter = provider || employee || project || model || purpose || status;

  return (
    <div className="page wide usage-page">
      <div className="page-head">
        <div><h2>用量</h2>
          <div className="hint">每次调用结束时记录的真实数据。<b>费用是 CLI 报告的等值估算，不是订阅账单上的实际扣费</b>；没有的数据显示“—”，不按 0 计入。</div></div>
        <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
          <span className="hint" title="点“刷新”读取最新记录">更新于 {hm(lastLoaded.current).slice(6)}</span>
          <button className="btn" onClick={() => setTick((x) => x + 1)} title="刷新" aria-label="刷新"><StateIcon name="refresh" /></button>
          <button className="btn" onClick={() => setSettings((v) => !v)} aria-label="用量设置" title="用量设置"><StateIcon name="gear" /></button>
        </div>
      </div>

      {settings && (
        <section className="panel-box">
          <h4 className="group-title">用量设置</h4>
          <label className="hint" style={{ display: "flex", gap: 8, alignItems: "center" }}>自动刷新
            <select value={refreshMs} onChange={(e) => setRefreshMs(Number(e.target.value))}>
              <option value={0}>只在打开和点刷新时</option><option value={10000}>每 10 秒</option><option value={30000}>每 30 秒</option><option value={60000}>每 60 秒</option>
            </select>
          </label>
          <div className="hint" style={{ marginTop: 8 }}>价格：费用直接采用 Claude CLI 报告的估算，不自己按单价重算，所以这里没有价格表。Copilot 只按“高级请求”计数，Codex 和 Antigravity 只有 token 数。</div>
        </section>
      )}

      <div className="u-bar">
        <div className="u-seg" role="tablist" aria-label="时间范围">
          {PRESETS.map(([k, l]) => <button key={k} role="tab" aria-selected={preset === k} className={preset === k ? "on" : ""} onClick={() => setPreset(k)} title={l} aria-label={l}><StateIcon name={PRESET_VIEW[k].icon} />{PRESET_VIEW[k].n && <span className="u-n">{PRESET_VIEW[k].n}</span>}</button>)}
        </div>
        {preset === "custom" && (
          <span style={{ display: "flex", gap: 6, alignItems: "center" }}>
            <input type="date" value={from} onChange={(e) => setFrom(e.target.value)} aria-label="开始日期" />
            <span className="hint"><StateIcon name="next" label="至" /></span>
            <input type="date" value={to} onChange={(e) => setTo(e.target.value)} aria-label="结束日期" />
          </span>
        )}
      </div>

      <div className="u-bar">
        <div className="u-seg" role="group" aria-label="执行引擎">
          <button className={provider == null ? "on" : ""} onClick={() => setProvider(null)} title="全部引擎" aria-label="全部引擎"><StateIcon name="layers" /></button>
          {ov.providers.map((g) => <button key={g.key} className={provider === g.key ? "on" : ""} onClick={() => setProvider(g.key)} title={g.label} aria-label={g.label}><StateIcon name={g.key === "copilot" ? "bot" : "asterisk"} /> <span className="hint">{g.totals.turns}</span></button>)}
        </div>
        <FilterSelect label="角色" icon="person" value={employee} groups={ov.employees} onChange={setEmployee} />
        <FilterSelect label="模型" icon="cube" value={model} groups={ov.models} onChange={setModel} />
        <FilterSelect label="项目" icon="folder" value={project} groups={ov.projects} onChange={setProject} />
        <div className={`u-seg ${purpose ? "active" : ""}`} role="group" aria-label="用途">
          <button className={purpose == null ? "on" : ""} onClick={() => setPurpose(null)} title="用途：全部" aria-label="用途：全部"><StateIcon name="layers" /></button>
          {PURPOSES.map(([k, l]) => <button key={k} className={purpose === k ? "on" : ""} onClick={() => setPurpose(k)} title={l} aria-label={l}><StateIcon name={PURPOSE_ICON[k] ?? "dot"} /></button>)}
        </div>
        <div className={`u-seg ${status ? "active" : ""}`} role="group" aria-label="状态">
          <button className={status == null ? "on" : ""} onClick={() => setStatus(null)} title="状态：全部" aria-label="状态：全部"><StateIcon name="layers" /></button>
          <button className={status === "ok" ? "on" : ""} onClick={() => setStatus("ok")} title="成功" aria-label="成功"><StateIcon name="check-circle" /></button>
          <button className={status === "error" ? "on" : ""} onClick={() => setStatus("error")} title="出错" aria-label="出错"><StateIcon name="alert" /></button>
        </div>
        {anyFilter && <button className="link" onClick={clearAll} title="清除筛选" aria-label="清除筛选"><StateIcon name="x" /></button>}
      </div>

      <section className="panel-box u-overview">
        <div className="u-cells">
          <MetricCell label="总请求数" value={fmtInt(t.turns)} sub={t.errors > 0 ? `${t.errors} 次出错` : undefined} selected={metric === "requests"} onSelect={() => setMetric("requests")} />
          <MetricCell label="估算费用" value={t.turns_with_cost === 0 ? "—" : fmtCost(t.cost_usd)} sub={t.turns_with_cost > 0 && t.turns_with_cost < t.turns ? `${t.turns - t.turns_with_cost} 次无费用数据` : t.turns_with_cost > 0 ? `平均 ${fmtCost(t.cost_usd / t.turns_with_cost)}/次` : undefined} selected={metric === "cost"} onSelect={() => setMetric("cost")} />
          <MetricCell label="真实总 Token" value={t.turns_with_tokens === 0 ? "—" : fmtTok(allTok(t))} sub="新输入 + 输出 + 缓存读写" help="包含缓存读和缓存写，是真正处理的 token 总量" selected={metric === "tokens"} onSelect={() => setMetric("tokens")} />
          <MetricCell label="新输入" value={t.turns_with_tokens === 0 ? "—" : fmtTok(t.input_tokens)} sub="未命中缓存的输入" />
          <MetricCell label="输出" value={t.turns_with_tokens === 0 ? "—" : fmtTok(t.output_tokens)} />
          <MetricCell label="缓存读" value={t.turns_with_tokens === 0 ? "—" : fmtTok(t.cache_read_tokens)} sub={`缓存写 ${t.turns_with_tokens === 0 ? "—" : fmtTok(t.cache_creation_tokens)}`} />
          <MetricCell label="缓存命中率" value={pct(hit(t))} help="缓存读 ÷ （新输入 + 缓存读 + 缓存写）" />
          <MetricCell label="成功率" value={pct(okRate(t))} />
          <MetricCell label="耗时 中位 / P95" value={ov.latency.p50_ms == null ? "—" : `${durC(ov.latency.p50_ms)} / ${durC(ov.latency.p95_ms ?? 0)}`} sub={ov.latency.avg_ttft_ms != null ? `首字平均 ${dur(ov.latency.avg_ttft_ms)}` : undefined} />
          <MetricCell label="输出速度" value={ov.median_speed == null ? "—" : `${ov.median_speed.toFixed(1)} tok/s`} sub="中位数" help="输出 token ÷ 整轮耗时，包含工具执行时间" />
          {t.premium_requests > 0 && <MetricCell label="Copilot 高级请求" value={String(t.premium_requests)} sub="按请求数计量" />}
        </div>
        <div className="u-chart-head"><b>{preset === "all" ? `${METRIC_LABEL[metric]}（最近一年）` : `${METRIC_LABEL[metric]}趋势（按${ov.granularity === "hour" ? "小时" : "天"}）`}</b></div>
        {preset === "all" ? <Heatmap days={ov.heatmap} metric={metric} /> : <Trend series={ov.series} metric={metric} hourly={ov.granularity === "hour"} />}
      </section>

      <section className="panel-box" style={{ padding: 0 }}>
        <div className="u-tabs" role="tablist">
          {TABS.map(([k, l]) => (
            <button key={k} role="tab" aria-selected={tab === k} className={tab === k ? "on" : ""} onClick={() => setTab(k)} title={l} aria-label={l}>
              <StateIcon name={TAB_ICON[k]} />{counts[k] != null && <span className="u-count">{fmtInt(counts[k]!)}</span>}
            </button>
          ))}
        </div>
        {tab === "logs" && <LogTable filter={filter} refreshKey={tick} onOpen={setDetail} />}
        {tab === "model" && <StatsTable groups={stats} nameLabel="模型" />}
        {tab === "employee" && <StatsTable groups={stats} nameLabel="角色" />}
        {tab === "project" && <StatsTable groups={stats} nameLabel="项目" />}
        {tab === "purpose" && <StatsTable groups={stats} nameLabel="用途" />}
      </section>

      {detail && <Detail r={detail} onClose={() => setDetail(null)} />}
    </div>
  );
}
