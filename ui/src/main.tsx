import React from "react";
import ReactDOM from "react-dom/client";
// 项目和开发流程用新版；模型、用量、设置沿用原页面。旧版外壳 App.tsx 和旧流程页面不再使用
import Studio from "./studio/Studio";
import "./styles.css";

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <Studio />
  </React.StrictMode>,
);
