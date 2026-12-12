import { invoke } from "@tauri-apps/api/core";
import { useEffect, useId, useRef, useState } from "react";
import { DialogActions, showConfirmation } from "./DialogActions";
import type messages from "./messages.json";

type 文案 = typeof messages["en-US"]["sessionSandboxSetup"];
type 沙箱状态 = "checking" | "ready" | "setupRequired" | "unknown";
type 设置结果 = "failed" | "policy" | "unconfirmed";

export function Windows会话沙箱({ labels, onReady }: { labels: 文案; onReady: () => void }) {
  const [状态, 设置状态] = useState<沙箱状态>("checking");
  const [查询代次, 更新查询] = useState(0);
  const [设置中, 标记设置中] = useState(false);
  const [错误, 设置错误] = useState<设置结果 | null>(null);
  const 对话框 = useRef<HTMLDialogElement>(null);
  const 标题 = useId();

  useEffect(() => {
    let 当前 = true;
    void invoke<"ready" | "setupRequired">("windows_session_sandbox_state").then(
      结果 => { if (当前) 设置状态(结果); },
      () => { if (当前) 设置状态("unknown"); },
    );
    return () => { 当前 = false; };
  }, [查询代次]);

  useEffect(() => {
    if (状态 === "ready") onReady();
  }, [状态, onReady]);

  function 重新检查() {
    设置状态("checking");
    更新查询(代次 => 代次 + 1);
  }

  async function 设置沙箱() {
    标记设置中(true);
    设置错误(null);
    try {
      await invoke("configure_windows_session_sandbox");
      设置状态("ready");
      对话框.current?.close();
    } catch (原因) {
      设置错误(原因 === "sandbox_setup_policy" ? "policy"
        : 原因 === "sandbox_setup_unconfirmed" || 原因 === "sandbox_setup_running" ? "unconfirmed"
          : "failed");
    } finally {
      标记设置中(false);
    }
  }

  return <div className="setting-row">
    <div>
      <strong>{labels.title}</strong>
      <p className="settings-path">{labels.scope}</p>
    </div>
    <div className="setting-controls">
      <span role="status">{labels.states[状态]}</span>
      {状态 === "setupRequired" && <button type="button" className="quiet-button" disabled={设置中}
        onClick={() => {
          设置错误(null);
          showConfirmation(对话框.current);
        }}>{labels.configure}</button>}
      {状态 === "unknown" && <button type="button" className="quiet-button"
        onClick={重新检查}>{labels.retry}</button>}
    </div>
    <dialog className="project-picker-dialog" ref={对话框} aria-labelledby={标题}
      onCancel={事件 => { if (设置中) 事件.preventDefault(); }}>
      <h2 id={标题}>{labels.configure}</h2>
      <p>{labels.confirmation}</p>
      {设置中 && <p role="status">{labels.waiting}</p>}
      {错误 && <p role="alert">{labels[错误]}</p>}
      <DialogActions dangerous focusDismiss
        confirm={错误 === "policy" ? undefined : 错误 === "unconfirmed"
          ? { label: labels.checkStatus, run: () => { 对话框.current?.close(); 重新检查(); } }
          : { label: labels.authorize, disabled: 设置中, run: () => void 设置沙箱() }}
        dismiss={{ label: labels.cancel, disabled: 设置中, run: () => 对话框.current?.close() }} />
    </dialog>
  </div>;
}
