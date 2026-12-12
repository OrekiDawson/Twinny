import { createContext, useContext, useEffect, useLayoutEffect, useRef, useState,
  type KeyboardEvent, type MouseEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { isCompositionKey } from "./composition";
import { 快捷键 } from "./快捷键";
import type messages from "./messages.json";

type 文案 = typeof messages["en-US"]["contextMenu"];
type 操作 = { label: string; run: () => void | Promise<void>; keys?: readonly string[]; disabled?: boolean };
type 菜单状态 = { items: 操作[]; origin: HTMLElement; x: number; y: number };
const 菜单环境 = createContext<{ open: (menu: 菜单状态) => void; labels: 文案; origin: HTMLElement | null } | null>(null);

export function 上下文菜单区域({ labels, children }: { labels: 文案; children: ReactNode }) {
  const [state, setState] = useState<菜单状态 | null>(null);
  const [failed, setFailed] = useState(false);
  const popup = useRef<HTMLDivElement>(null);
  const pointerSelection = useRef<菜单状态 | null>(null);

  useEffect(() => {
    if (import.meta.env.DEV || !isTauri()) return;
    const prevent = (event: Event) => event.preventDefault();
    document.addEventListener("contextmenu", prevent);
    return () => document.removeEventListener("contextmenu", prevent);
  }, []);

  useLayoutEffect(() => {
    if (!state || !popup.current) return;
    const menu = popup.current;
    const viewport = window.visualViewport;
    const position = () => {
      const left = viewport?.offsetLeft ?? 0;
      const top = viewport?.offsetTop ?? 0;
      const visibleWidth = viewport?.width ?? window.innerWidth;
      const visibleHeight = viewport?.height ?? window.innerHeight;
      menu.style.setProperty("--menu-width-limit", Math.max(0, visibleWidth - 16) + "px");
      menu.style.setProperty("--menu-height-limit", Math.max(0, visibleHeight - 16) + "px");
      const { width, height } = menu.getBoundingClientRect();
      menu.style.left = Math.max(left + 8, Math.min(state.x, left + visibleWidth - width - 8)) + "px";
      menu.style.top = Math.max(top + 8, Math.min(state.y, top + visibleHeight - height - 8)) + "px";
    };
    position();
    menu.querySelector<HTMLElement>('[role="menuitem"]:not(:disabled)')?.focus({ preventScroll: true });
    const outside = (event: PointerEvent) => {
      if (!menu.contains(event.target as Node)) setState(null);
    };
    const blur = () => setState(null);
    document.addEventListener("pointerdown", outside, true);
    window.addEventListener("resize", position);
    window.addEventListener("blur", blur);
    viewport?.addEventListener("resize", position);
    viewport?.addEventListener("scroll", position);
    return () => {
      document.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("resize", position);
      window.removeEventListener("blur", blur);
      viewport?.removeEventListener("resize", position);
      viewport?.removeEventListener("scroll", position);
    };
  }, [state]);

  function close() {
    setState(null);
    state?.origin.focus({ preventScroll: true });
  }
  return <菜单环境.Provider value={{ open: menu => { setFailed(false); setState(menu); }, labels, origin: state?.origin ?? null }}>
    {children}
    {state && createPortal(<div ref={popup} role="menu" aria-label={labels.title} className="context-menu"
      onContextMenu={event => { event.preventDefault(); event.stopPropagation(); }}
      onPointerDown={event => { if (event.button === 0) pointerSelection.current = state; }}
      onKeyDown={event => {
        if (event.key === "Escape" || event.key === "Tab") {
          if (event.key === "Escape") event.preventDefault();
          event.stopPropagation();
          close();
          return;
        }
        const buttons = [...event.currentTarget.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not(:disabled)')];
        const index = buttons.indexOf(document.activeElement as HTMLButtonElement);
        const next = event.key === "Home" ? 0 : event.key === "End" ? buttons.length - 1
          : event.key === "ArrowDown" ? (index + 1) % buttons.length
          : event.key === "ArrowUp" ? (index + buttons.length - 1) % buttons.length : -1;
        if (next >= 0) {
          event.preventDefault();
          event.stopPropagation();
          buttons[next]?.focus();
        }
      }}>
      {state.items.map(item => <button key={item.label} role="menuitem" type="button" tabIndex={-1} disabled={item.disabled}
        onClick={event => {
          // A long press can synthesize a click on the menu that just opened under the finger.
          if (event.detail > 0 && pointerSelection.current !== state) return;
          close();
          try {
            // 浏览器剪贴板需要在用户操作触发的事件里开始写入。
            void Promise.resolve(item.run()).catch(() => setFailed(true));
          } catch {
            setFailed(true);
          }
        }}>
        {item.label}
        {item.keys && <快捷键 按键={item.keys} />}
      </button>)}
    </div>, document.body)}
    {failed && <div role="status" className="context-menu-feedback" onClick={() => setFailed(false)}>{labels.failed}</div>}
  </菜单环境.Provider>;
}

export function use上下文菜单<T extends HTMLElement>(选项: (origin: T, labels: 文案) => 操作[]) {
  const 环境 = useContext(菜单环境);
  function openAt(origin: T, point?: { x: number; y: number }) {
    if (!环境) return false;
    const items = 选项(origin, 环境.labels);
    if (!items.some(item => !item.disabled)) return false;
    const anchor = origin.getBoundingClientRect();
    环境.open({ items, origin, x: point?.x ?? anchor.left, y: point?.y ?? anchor.bottom });
    return true;
  }
  function show(event: MouseEvent<T> | KeyboardEvent<T>, x: number, y: number) {
    if (event.defaultPrevented || !openAt(event.currentTarget, { x, y })) return;
    event.preventDefault();
    event.stopPropagation();
  }
  return {
    openAt,
    origin: 环境?.origin,
    onContextMenu(event: MouseEvent<T>) {
      const anchor = event.currentTarget.getBoundingClientRect();
      const hasPointer = event.clientX !== 0 || event.clientY !== 0;
      show(event, hasPointer ? event.clientX : anchor.left, hasPointer ? event.clientY : anchor.bottom);
    },
    onKeyDown(event: KeyboardEvent<T>) {
      if (isCompositionKey(event.nativeEvent) || event.repeat ||
        (event.key !== "ContextMenu" && (event.key !== "F10" || !event.shiftKey))) return;
      const anchor = event.currentTarget.getBoundingClientRect();
      show(event, anchor.left, anchor.bottom);
    },
  };
}

export async function 复制上下文文本(text: string) {
  if (isTauri()) return invoke<void>("copy_message_code", { text });
  if (!("clipboard" in navigator)) throw new Error("clipboard_unavailable");
  return navigator.clipboard.writeText(text);
}

export function 文本编辑操作(输入: HTMLTextAreaElement, 文案: 文案, modifier: "Meta" | "Control"): 操作[] {
  if (输入.disabled) return [];
  const 有选区 = 输入.selectionStart !== 输入.selectionEnd;
  function edit(命令: string, 内容?: string) {
    if (!输入.isConnected) return;
    输入.focus({ preventScroll: true });
    if (!document.execCommand(命令, false, 内容)) throw new Error("edit_unavailable");
  }
  return [
    { label: 文案.cut, keys: [modifier, "X"], disabled: !有选区 || 输入.readOnly, run: async () => {
      const { value, selectionStart, selectionEnd } = 输入;
      await 复制上下文文本(value.slice(selectionStart, selectionEnd));
      if (document.activeElement === 输入 && 输入.value === value &&
        输入.selectionStart === selectionStart && 输入.selectionEnd === selectionEnd) edit("delete");
    } },
    { label: 文案.copy, keys: [modifier, "C"], disabled: !有选区, run: () =>
      复制上下文文本(输入.value.slice(输入.selectionStart, 输入.selectionEnd)) },
    { label: 文案.paste, keys: [modifier, "V"], disabled: 输入.readOnly, run: async () => {
      const 内容 = await invoke<string>("paste_composer_text");
      if (内容 && document.activeElement === 输入) edit("insertText", 内容);
    } },
    { label: 文案.undo, keys: [modifier, "Z"], disabled: 输入.readOnly || !document.queryCommandEnabled("undo"), run: () => edit("undo") },
    { label: 文案.redo, keys: modifier === "Meta" ? ["Shift", modifier, "Z"] : [modifier, "Y"],
      disabled: 输入.readOnly || !document.queryCommandEnabled("redo"), run: () => edit("redo") },
    { label: 文案.selectAll, keys: [modifier, "A"], disabled: !输入.value,
      run: () => { 输入.focus({ preventScroll: true }); 输入.select(); } },
  ];
}
