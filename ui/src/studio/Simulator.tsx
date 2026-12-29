// 工具栏里的模拟器页：随时能开。我有自己的一台，AI 测试和各需求、对话也各有一台，点过去看到的就是它正在操作的，点一下就能接手。
// 画面一张一张取；每个动作要半秒到一秒，所以滑动在松手后送，连着打的字合并成一次（docs/design-simulator-debug.md 第 5 节）。
import { useCallback, useEffect, useRef, useState } from "react";
import type { CSSProperties, Dispatch, KeyboardEvent, MouseEvent, ReactNode, RefObject, SetStateAction } from "react";
import { StateIcon } from "../common";
import { api } from "./api";
import { Pointer } from "./Pointer";
import { Log, MINE, nameOf } from "./Browser";
import type { PhoneTouch, PhoneView } from "./types";
import { whileBusy } from "../pending";

const wait = (ms: number) => new Promise((done) => setTimeout(done, ms));

/** "actual" 是一个坐标点一个像素；数字是“适应窗口”大小的倍数 */
type Zoom = number | "actual";
const STEP = 1.25;

/** 上面选手机：我的，现在看的需求或对话的，AI 正在用的。各装各的版本。 */
export function SimulatorPage({ projectId, workspace, focus, onDraft }: {
  projectId: string;
  /** 现在看的需求号或对话号：没开着也列出来，好运行它的版本；空是没有 */
  workspace: string;
  /** 换到这一台看：集成测试刚开始用手机时 */
  focus: { who: string; turn: number };
  /** 让开发在对话里写编译命令 */
  onDraft: () => void;
}) {
  const [who, setWho] = useState(focus.who);
  const [others, setOthers] = useState<PhoneView["others"] | null>(null);
  // 名单要重新读：旧的里面还没有刚开始用的那台，会被当成关了
  useEffect(() => { setWho(focus.who); setOthers(null); }, [focus.turn]);
  const phones = [
    { workspace: MINE, title: "", working: false },
    ...(workspace && !others?.some((o) => o.workspace === workspace) ? [{ workspace, title: "", working: false }] : []),
    ...(others ?? []),
  ];
  // 那台关了（测完闲置、需求合并），回到自己的
  const gone = others !== null && !phones.some((p) => p.workspace === who);
  useEffect(() => { if (gone) setWho(MINE); }, [gone]);
  const [zoom, setZoom] = useState<Zoom>(1);
  const scale = (by: number) => setZoom((old) => Math.min(Math.max((old === "actual" ? 1 : old) * by, 0.4), 3));
  const tool = (icon: string, title: string, to: () => void, on = false) => <button className={`icon-btn ${on ? "on" : ""}`} onClick={to} title={title} aria-label={title}><StateIcon name={icon} /></button>;
  return (
    <section className="browser" aria-label="模拟器">
      <div className="terminal-head browser-head phone-head">
        <select aria-label="选手机" value={who} onChange={(e) => setWho(e.target.value)} title="我的装项目主目录里的代码，别的各装它自己的">
          {phones.map((p) => <option key={p.workspace} value={p.workspace}>{p.workspace === MINE ? "我的" : nameOf(p.workspace)}{p.title && ` ${p.title}`}{p.working && "（AI 正在用）"}</option>)}
        </select>
        <span className="spacer" />
        {tool("zoom-out", "缩小", () => scale(1 / STEP))}
        {tool("fit", "适应窗口", () => setZoom(1), zoom === 1)}
        {tool("actual", "实际大小", () => setZoom("actual"), zoom === "actual")}
        {tool("zoom-in", "放大", () => scale(STEP))}
      </div>
      <PhonePage key={who} projectId={projectId} workspace={who} zoom={zoom} onDraft={onDraft} onOthers={setOthers} />
    </section>
  );
}

function PhonePage({ projectId, workspace, zoom, onDraft, onOthers }: { projectId: string; workspace: string; zoom: Zoom; onDraft: () => void; onOthers: (others: PhoneView["others"]) => void }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  /** 手机的坐标范围；画面到了才知道 */
  const [size, setSize] = useState<{ width: number; height: number } | null>(null);
  const [view, setView] = useState<PhoneView | null>(null);
  const [reason, setReason] = useState("");
  const [error, setError] = useState("");
  /** 展开的日志；null 是没展开 */
  const [log, setLog] = useState<string | null>(null);
  const state = view?.state;
  const refresh = useCallback(async () => {
    try { const now = await api.phone(projectId, workspace); setView(now); onOthers(now.others); setReason(""); }
    catch (e) { setView(null); setReason(String(e)); }
  }, [projectId, workspace, onOthers]);
  useEffect(() => {
    let gone = false;
    void (async () => { while (!gone) { await refresh(); await wait(1000); } })();
    return () => { gone = true; };
  }, [refresh]);

  // 编译几十秒到几分钟，不挡别的按钮；失败的原因在状态里
  const act = (work: () => Promise<unknown>) => whileBusy(async () => { setError(""); try { await work(); } catch (e) { setError(String(e)); } finally { await refresh(); } });
  const run = () => act(async () => { const done = api.phoneRun(projectId, workspace); await wait(100); await refresh(); await done; });
  const showLog = () => { if (log !== null) { setLog(null); return; } setLog("正在读日志…"); void api.phoneLog(projectId, workspace).then(setLog).catch((e) => setLog(String(e))); };
  const running = state?.kind === "running";
  // 复制要在点击当时发起，图片可以后给
  const copy = () => {
    const sheet = canvas.current;
    if (!sheet) return;
    const picture = new Promise<Blob>((done, fail) => sheet.toBlob((blob) => (blob ? done(blob) : fail(new Error("没有画面"))), "image/png"));
    void navigator.clipboard.write([new ClipboardItem({ "image/png": picture })]).catch((e) => setError(`截图没有复制上：${e}`));
  };
  const button = (icon: string, title: string, onClick: () => void, on = false) => <button className={`icon-btn ${on ? "on" : ""}`} onClick={onClick} title={title} aria-label={title}><StateIcon name={icon} /></button>;
  const ratio = size ? size.width / size.height : 402 / 874;
  const frame = { "--ratio": ratio, ...(zoom === "actual" ? { width: size?.width ?? 402 } : { "--zoom": zoom }) } as CSSProperties & Record<string, unknown>;
  /** 没在运行时屏幕里写什么；主按钮固定在屏幕下方 */
  const idle = (title: string, body: ReactNode, action?: ReactNode) => (
    <div className="phone-idle">
      <div className="phone-mark"><StateIcon name="phone" /></div>
      <h2>{title}</h2>
      {body}
      <div className="phone-action">{action}</div>
    </div>
  );
  return (
    <>
      {error && !(state?.kind === "failed" && state.why === error) && <div className="note bad browser-note">{error}</div>}
      <div className="browser-body">
        <div className="phone-frame" style={frame}>
          <div className="phone-face">
            {running ? <PhoneScreen key={`${projectId}/${workspace}`} projectId={projectId} workspace={workspace} canvas={canvas} size={size} setSize={setSize} onError={setError} />
              : reason ? idle("模拟器用不了", <div className="hint">{reason}</div>)
              : !state ? idle("正在查看", <StateIcon name="spinner" label="加载中" spin />)
              : state.kind === "not_set" ? idle("还不知道怎么编译手机应用",
                <div className="hint">要在项目里写一份编译命令（dev-mobile.json）。可以让开发在对话里写，你看过再确认。没有手机应用的项目不用管。</div>,
                <button className="btn primary" onClick={onDraft}><StateIcon name="code" /> 让开发写</button>)
              : state.kind === "unconfirmed" ? idle("确认编译命令", <>
                <pre className="tool-pre browser-command">{state.command}</pre>
                <div className="hint">确认后，这个项目都用它编译：你的这台、每个需求和对话、集成测试，各装进自己的虚拟 iPhone，AI 也可以自己编译和打开。命令直接在你的电脑上运行，没有沙箱；以后命令变了会再问你。</div>
              </>, <button className="btn primary" onClick={() => act(async () => { await api.phoneConfirm(projectId, workspace, state.command); await run(); })}><StateIcon name="check" /> 确认并运行</button>)
              : state.kind === "working" ? idle(`正在${state.step}`, <>
                <StateIcon name="spinner" label={state.step} spin />
                <div className="hint">第一次要准备虚拟 iPhone 和编译全部代码，可能要几分钟</div>
                <Log text={view?.log ?? ""} />
              </>, <button className="btn" onClick={() => act(() => api.phoneStop(projectId, workspace))} title="停止编译，关掉模拟器"><StateIcon name="stop" /> 停止</button>)
              : idle(state.kind === "failed" ? "没有运行起来" : "应用没有在运行",
                state.kind === "failed" ? <pre className="tool-pre bad browser-command">{state.why}</pre> : <div className="hint">编译项目里的手机应用，装进虚拟 iPhone 打开。AI 和你各用各的。</div>,
                <button className="btn primary" onClick={run}><StateIcon name="play" /> 编译并运行</button>)}
          </div>
        </div>
      </div>
      {running && <div className="phone-bar">
        <div>
          {button("home", "回到手机桌面", () => void act(() => api.phoneTouch(projectId, workspace, { kind: "home" })))}
          {button("camera", "截图（复制到剪贴板）", copy)}
          {button("list", "编译输出和应用最近的日志", showLog, log !== null)}
          {button("refresh", "改完代码后重新编译、安装、打开", () => void run())}
          {button("power", "关掉模拟器，应用数据留着", () => void act(() => api.phoneStop(projectId, workspace)))}
        </div>
        {workspace !== MINE && view?.person && <span className="hint"><StateIcon name="person" /> 你在操作，AI 先等着</span>}
      </div>}
      {log !== null && running && <Log text={log} />}
    </>
  );
}

type Size = { width: number; height: number };

function PhoneScreen({ projectId, workspace, canvas, size, setSize, onError }: {
  projectId: string;
  workspace: string;
  canvas: RefObject<HTMLCanvasElement | null>;
  size: Size | null;
  setSize: Dispatch<SetStateAction<Size | null>>;
  onError: (message: string) => void;
}) {
  /** 看不见的输入框：接住键盘和输入法，放在点的位置，候选词窗口才会出现在旁边 */
  const typing = useRef<HTMLTextAreaElement>(null);
  const [sending, setSending] = useState(false);

  useEffect(() => {
    let gone = false;
    void (async () => {
      let seen = "";
      while (!gone) {
        try {
          const next = await api.phonePicture(projectId, workspace, seen);
          if (gone) return;
          // 没有变化就慢一点看
          if (!next) { await wait(200); continue; }
          seen = next.mark;
          const picture = new Image();
          picture.src = `data:image/jpeg;base64,${next.data}`;
          await picture.decode();
          const at = canvas.current;
          if (!at) return;
          if (at.width !== picture.width || at.height !== picture.height) { at.width = picture.width; at.height = picture.height; }
          at.getContext("2d")?.drawImage(picture, 0, 0);
          setSize((old) => old?.width === next.width && old.height === next.height ? old : { width: next.width, height: next.height });
        } catch {
          // 正在重新编译或关机；外面一秒看一次状态，真关了会换掉这个画面
          seen = "";
          await wait(1000);
        }
      }
    })();
    return () => { gone = true; };
  }, [projectId, workspace, canvas, setSize]);

  // 一个一个按顺序送；还没送出去的连续输入合并成一次
  const queue = useRef<PhoneTouch[]>([]);
  const busy = useRef(false);
  const send = useCallback(async (touch: PhoneTouch) => {
    const waiting = queue.current, last = waiting[waiting.length - 1];
    if (touch.kind === "type" && last?.kind === "type") {
      const kept = [...last.text], over = Math.max(0, touch.clear - kept.length);
      waiting[waiting.length - 1] = { kind: "type", clear: last.clear + over, text: kept.slice(0, kept.length - Math.min(touch.clear, kept.length)).join("") + touch.text };
    } else waiting.push(touch);
    if (busy.current) return;
    busy.current = true;
    setSending(true);
    try {
      while (queue.current.length > 0) {
        // 刚开始打字时等一下，把后面几个字一起带上
        if (queue.current[0].kind === "type" && queue.current.length === 1) await wait(250);
        await api.phoneTouch(projectId, workspace, queue.current.shift()!);
      }
    } catch (e) { queue.current = []; onError(String(e)); }
    finally { busy.current = false; setSending(false); }
  }, [projectId, workspace, onError]);

  const at = (e: { clientX: number; clientY: number }) => {
    const box = canvas.current!.getBoundingClientRect(), { width, height } = size!;
    const inside = (v: number, most: number) => Math.min(Math.max(v, 1), most - 1);
    return { x: inside((e.clientX - box.left) / box.width * width, width), y: inside((e.clientY - box.top) / box.height * height, height) };
  };
  const pressed = useRef<{ x: number; y: number; since: number } | null>(null);
  const down = (e: MouseEvent) => {
    if (e.button !== 0 || !size) return;
    e.preventDefault();
    const box = canvas.current!.getBoundingClientRect();
    if (typing.current) {
      typing.current.style.left = `${e.clientX - box.left}px`;
      typing.current.style.top = `${e.clientY - box.top}px`;
      typing.current.focus({ preventScroll: true });
    }
    pressed.current = { ...at(e), since: Date.now() };
  };
  // 按住拖到外面也要收到，所以听整个窗口的；滚轮攒一下，停了再当成一次滑动
  useEffect(() => {
    if (!size) return;
    const up = (e: globalThis.MouseEvent) => {
      const from = pressed.current;
      if (!from) return;
      pressed.current = null;
      const to = at(e);
      if (Math.hypot(to.x - from.x, to.y - from.y) < 8) void send({ kind: "tap", x: from.x, y: from.y, hold: (Date.now() - from.since) / 1000 });
      else void send({ kind: "swipe", x: from.x, y: from.y, x2: to.x, y2: to.y });
    };
    let sum = { x: 0, y: 0 }, timer = 0;
    const wheel = (e: WheelEvent) => {
      e.preventDefault();
      const start = at(e), line = e.deltaMode === 1 ? 16 : 1;
      sum = { x: sum.x + e.deltaX * line, y: sum.y + e.deltaY * line };
      clearTimeout(timer);
      timer = window.setTimeout(() => {
        const sideways = Math.abs(sum.x) > Math.abs(sum.y), most = sideways ? size.width : size.height;
        const move = Math.min(Math.max(-(sideways ? sum.x : sum.y), -most * 0.6), most * 0.6);
        sum = { x: 0, y: 0 };
        if (Math.abs(move) < 8) return;
        // 以鼠标的位置为中心往两边各走一半：键盘开着时才不会划到键盘上；离边缘留一段，免得触发系统手势
        const middle = sideways ? start.x : start.y, edge = (v: number) => Math.min(Math.max(v, 60), most - 60);
        const from = edge(middle - move / 2), to = edge(middle + move / 2);
        void send(sideways ? { kind: "swipe", x: from, y: start.y, x2: to, y2: start.y } : { kind: "swipe", x: start.x, y: from, x2: start.x, y2: to });
      }, 120);
    };
    const target = canvas.current;
    window.addEventListener("mouseup", up);
    target?.addEventListener("wheel", wheel, { passive: false });
    return () => { clearTimeout(timer); window.removeEventListener("mouseup", up); target?.removeEventListener("wheel", wheel); };
  }, [send, size]);

  const type = (text: string, clear = 0) => void send({ kind: "type", clear, text });
  const key = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    // 输入法正在用这个键；Cmd 和 Ctrl 组合是 Crewforge 自己的，粘贴等 paste 事件
    if (e.nativeEvent.isComposing || e.keyCode === 229 || e.metaKey || e.ctrlKey) return;
    if (e.key === "Backspace") { e.preventDefault(); type("", 1); }
    else if (e.key === "Enter") { e.preventDefault(); type("\n"); }
    else if (e.key.length === 1) { e.preventDefault(); type(e.key); }
  };
  return (
    <div className="phone-screen">
      <canvas ref={canvas} onMouseDown={down} onContextMenu={(e) => e.preventDefault()} />
      <textarea ref={typing} className="browser-typing" aria-label="在手机里输入" autoCapitalize="off" autoCorrect="off" spellCheck={false} onKeyDown={key}
        onCompositionEnd={(e) => { if (e.data) type(e.data); e.currentTarget.value = ""; }}
        onInput={(e) => {
          // 表情面板、听写这类不经过按键的
          if ((e.nativeEvent as InputEvent).isComposing) return;
          const text = e.currentTarget.value;
          e.currentTarget.value = "";
          if (text) type(text);
        }}
        onPaste={(e) => { e.preventDefault(); const text = e.clipboardData.getData("text/plain"); if (text) type(text); }} />
      {size && <Pointer kind="touch" width={size.width} height={size.height} read={() => api.phonePointer(projectId, workspace)} />}
      {!size && <div className="browser-loading"><StateIcon name="spinner" label="等画面" spin /></div>}
      {sending && <div className="phone-sending"><StateIcon name="spinner" label="正在送到手机" spin /></div>}
    </div>
  );
}
