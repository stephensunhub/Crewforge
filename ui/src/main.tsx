import React from "react";
import ReactDOM from "react-dom/client";
// 项目和开发流程用新版；模型、用量、设置沿用原页面。旧版外壳 App.tsx 和旧流程页面不再使用
import Studio from "./studio/Studio";
import "./styles.css";

/** 界面渲染出错时不整页空白：显示出错信息和“重新加载”（发布版看不到控制台，空白窗口没法查）。 */
class Crashed extends React.Component<{ children: React.ReactNode }, { error: Error | null }> {
  state = { error: null as Error | null };
  static getDerivedStateFromError(error: Error) {
    return { error };
  }
  render() {
    const { error } = this.state;
    if (!error) return this.props.children;
    return (
      <div className="crashed">
        <b>界面出错了</b>
        <div className="hint">数据没有丢，点“重新加载”通常就好；还不行就把下面的信息发给维护的人。</div>
        <pre>{`${error.message}\n\n${error.stack ?? ""}`}</pre>
        <button className="btn primary" onClick={() => location.reload()}>重新加载</button>
      </div>
    );
  }
}

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <Crashed>
      <Studio />
    </Crashed>
  </React.StrictMode>,
);
