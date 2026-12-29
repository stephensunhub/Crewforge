// 画面上看不出点了哪里（后台浏览器和模拟器都没有指针），另外盖一层：浏览器是鼠标箭头，手机是触点。
// 只画在界面上，不往页面里放东西，AI 看到的画面不受影响。
import { useEffect, useState } from "react";
import type { CSSProperties } from "react";
import type { Spot } from "./types";

/** `fresh`：开始看以后又按了一次，才放点击的动画，免得把旧的重放一遍 */
export function Pointer({ kind, width, height, read }: { kind: "mouse" | "touch"; width: number; height: number; read: () => Promise<Spot | null> }) {
  const [state, setState] = useState<{ spot: Spot; since: number } | null>(null);
  useEffect(() => {
    let gone = false;
    let since: number | null = null;
    void (async () => {
      while (!gone) {
        try {
          const spot = await read();
          since ??= spot?.n ?? 0;
          if (!gone) setState((old) => !spot ? null : old && old.spot.n === spot.n && old.spot.x === spot.x && old.spot.y === spot.y ? old : { spot, since: since! });
        } catch {
          // 浏览器或模拟器正在关，下一次再读
        }
        await new Promise((done) => setTimeout(done, 150));
      }
    })();
    return () => { gone = true; };
    // 换一台、换一个标签页主人时外面会换掉整个组件
  }, []);
  if (!state) return null;
  const { spot, since } = state, fresh = spot.n > since;
  const x = (v: number) => `${v / width * 100}%`, y = (v: number) => `${v / height * 100}%`;
  const at = { left: x(spot.x), top: y(spot.y) };
  if (kind === "touch") {
    const move = spot.to ? { "--to-x": x(spot.to[0]), "--to-y": y(spot.to[1]) } : {};
    return <div className="pointer-layer" aria-hidden="true">{fresh && <i key={spot.n} className={`pointer-touch ${spot.to ? "swipe" : ""}`} style={{ ...at, ...move } as CSSProperties} />}</div>;
  }
  return (
    <div className="pointer-layer" aria-hidden="true">
      {fresh && <i key={spot.n} className="pointer-ripple" style={at} />}
      <svg className="pointer-arrow" style={at} viewBox="0 0 16 22" width="18" height="25"><path d="M1 1v16l4.200-3.8 2.8 6.6 3-1.3-2.8-6.4h5.8z" /></svg>
    </div>
  );
}
