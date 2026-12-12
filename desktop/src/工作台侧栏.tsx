import { useEffect, useRef, useState, type RefObject } from "react";
import { isCompositionKey } from "./composition";

export function 使用侧栏偏好<T extends number | boolean>(名称: string, 默认值: T) {
  const 键 = "twinny.workbench." + 名称;
  const [值, 设置] = useState(() => {
    try {
      const 记录: unknown = JSON.parse(localStorage.getItem(键) ?? "null");
      if (typeof 默认值 === "boolean" && typeof 记录 === "boolean") return 记录 as T;
      if (typeof 默认值 === "number" && typeof 记录 === "number" && 记录 >= 196 && 记录 <= 480) return 记录 as T;
    } catch { /* 存储不可用时沿用当前窗口。 */ }
    return 默认值;
  });
  function 保存(新值: T) {
    设置(新值);
    try { localStorage.setItem(键, JSON.stringify(新值)); }
    catch { /* 当前窗口仍保留变更。 */ }
  }
  return [值, 保存] as const;
}

export function 侧栏分隔条({ 侧栏, 方向, 标签, 保存 }: {
  侧栏: RefObject<HTMLElement | null>; 方向: "left" | "right"; 标签: string; 保存: (宽度: number) => void;
}) {
  const 拖动 = useRef<{ 键: number; 起点: number; 宽度: number; 原设定: string } | null>(null);
  const [当前宽度, 设置当前宽度] = useState<number>();
  const 方向系数 = 方向 === "left" ? 1 : -1;
  useEffect(() => {
    const 面板 = 侧栏.current;
    if (!面板) return;
    const 观察 = new ResizeObserver(() => 设置当前宽度(Math.round(面板.getBoundingClientRect().width)));
    观察.observe(面板);
    return () => 观察.disconnect();
  }, [侧栏]);
  function 临时调整(面板: HTMLElement, 宽度: number) {
    面板.style.width = Math.max(0, Math.round(宽度)) + "px";
  }
  function 完成调整(面板: HTMLElement, 原设定: string) {
    const 实际宽度 = Math.round(面板.getBoundingClientRect().width);
    面板.style.width = 原设定;
    if (实际宽度 > 0) 保存(实际宽度);
  }
  return <div className="侧栏分隔条" data-side={方向} role="separator" aria-orientation="vertical"
    aria-label={标签} aria-controls={方向 === "left" ? "workspace-navigation" : "kody-panel"}
    aria-valuenow={当前宽度} aria-valuemin={方向 === "left" ? 196 : 248}
    aria-valuemax={方向 === "left" ? 360 : 480} tabIndex={0}
    onPointerDown={事件 => {
      const 面板 = 侧栏.current;
      if (!面板 || !事件.isPrimary || 事件.button !== 0) return;
      拖动.current = { 键: 事件.pointerId, 起点: 事件.clientX,
        宽度: 面板.getBoundingClientRect().width, 原设定: 面板.style.width };
      事件.currentTarget.focus({ preventScroll: true });
      事件.currentTarget.setPointerCapture(事件.pointerId);
      事件.preventDefault();
    }}
    onPointerMove={事件 => {
      const 面板 = 侧栏.current;
      const 调整 = 拖动.current;
      if (面板 && 调整?.键 === 事件.pointerId) 临时调整(面板, 调整.宽度 + (事件.clientX - 调整.起点) * 方向系数);
    }}
    onPointerUp={事件 => {
      const 面板 = 侧栏.current;
      const 调整 = 拖动.current;
      if (!面板 || 调整?.键 !== 事件.pointerId) return;
      拖动.current = null;
      if (面板.style.width !== 调整.原设定) 完成调整(面板, 调整.原设定);
    }}
    onLostPointerCapture={事件 => {
      const 调整 = 拖动.current;
      if (调整?.键 !== 事件.pointerId) return;
      拖动.current = null;
      if (侧栏.current) 侧栏.current.style.width = 调整.原设定;
    }}
    onKeyDown={事件 => {
      const 面板 = 侧栏.current;
      if (!面板 || isCompositionKey(事件.nativeEvent) || 事件.altKey || 事件.ctrlKey || 事件.metaKey) return;
      const 步长 = 事件.shiftKey ? 40 : 10;
      const 原宽度 = 面板.getBoundingClientRect().width;
      const 宽度 = 事件.key === "Home" ? 0 : 事件.key === "End" ? 480
        : 事件.key === "ArrowLeft" ? 原宽度 - 步长 * 方向系数
        : 事件.key === "ArrowRight" ? 原宽度 + 步长 * 方向系数 : null;
      if (宽度 === null) return;
      事件.preventDefault();
      const 原设定 = 面板.style.width;
      临时调整(面板, 宽度);
      完成调整(面板, 原设定);
    }} />;
}
