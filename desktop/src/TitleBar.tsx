import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useId, useRef, useState, type RefObject } from "react";
import { Icon } from "./Icon";
import { 输入法处理按键 } from "./keyboard";
import type messages from "./messages.json";

type Labels = typeof messages["en-US"];
type Menu = "file" | "help";
type WindowAction = "minimize" | "toggleMaximize" | "close";

export function useTitleBarLayout(enabled: boolean) {
  const drag = useRef<HTMLSpanElement>(null);
  const maximize = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!enabled || !drag.current || !maximize.current) return;
    const title = drag.current;
    const button = maximize.current;
    function physicalRect(element: HTMLElement) {
      const { left, top, right, bottom } = element.getBoundingClientRect();
      const scale = window.devicePixelRatio;
      return { left: Math.round(left * scale), top: Math.round(top * scale),
        right: Math.round(right * scale), bottom: Math.round(bottom * scale) };
    }
    const recalculate = () => {
      void invoke("update_title_bar", { layout: {
        drag: physicalRect(title), maximize: physicalRect(button),
      }}).catch(() => undefined);
    };
    const observer = new ResizeObserver(recalculate);
    observer.observe(title);
    observer.observe(button);
    observer.observe(document.documentElement);
    window.addEventListener("resize", recalculate);
    recalculate();
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", recalculate);
    };
  }, [enabled]);
  return { drag, maximize };
}

export function TitleBarMenu({ labels, openProject, openSettings, about, 正在组字 }: {
  labels: Labels["nativeMenu"]; openProject: () => void; openSettings: () => void; about: () => void;
  正在组字: RefObject<boolean>;
}) {
  const [open, setOpen] = useState<Menu | null>(null);
  const host = useRef<HTMLDivElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const file = useRef<HTMLButtonElement>(null);
  const help = useRef<HTMLButtonElement>(null);
  const panelId = useId();
  const actions = useRef({ openProject, openSettings });
  actions.current = { openProject, openSettings };

  useEffect(() => {
    function dismiss(event: PointerEvent) {
      if (event.target instanceof Node && !host.current?.contains(event.target)) setOpen(null);
    }
    function shortcut(event: KeyboardEvent) {
      if (event.defaultPrevented || event.repeat || 正在组字.current || 输入法处理按键(event)) return;
      const key = event.key.toLowerCase();
      if (event.altKey && !event.ctrlKey && !event.metaKey && (key === "f" || key === "h")) {
        event.preventDefault();
        setOpen(key === "f" ? "file" : "help");
      } else if (event.ctrlKey && !event.altKey && !event.shiftKey && !event.metaKey && (key === "o" || key === ",")) {
        event.preventDefault();
        setOpen(null);
        if (key === "o") actions.current.openProject();
        else actions.current.openSettings();
      }
    }
    document.addEventListener("pointerdown", dismiss);
    window.addEventListener("keydown", shortcut);
    return () => {
      document.removeEventListener("pointerdown", dismiss);
      window.removeEventListener("keydown", shortcut);
    };
  }, [正在组字]);

  useEffect(() => {
    if (open) panel.current?.querySelector("button")?.focus();
  }, [open]);
  const menuItems = { file: [{ label: labels.openProject, run: openProject },
    { label: labels.settings, run: openSettings }], help: [{ label: labels.about, run: about }] };
  const triggers = { file, help };
  function close() {
    if (open) triggers[open].current?.focus();
    setOpen(null);
  }
  return <div className="title-bar-menu" ref={host}
    onBlur={event => { if (!event.currentTarget.contains(event.relatedTarget)) setOpen(null); }}
    onKeyDown={event => {
      if (!open || 正在组字.current || 输入法处理按键(event.nativeEvent)) return;
      if (event.key === "Escape") {
        event.stopPropagation();
        close();
      } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        const items = Array.from(panel.current?.querySelectorAll("button") ?? []);
        if (!items.length) return;
        const index = items.findIndex(item => item === document.activeElement);
        const step = event.key === "ArrowDown" ? 1 : -1;
        event.preventDefault();
        items[(index + step + items.length) % items.length]?.focus();
      }
    }}>
    {(["file", "help"] as const).map(menu => <div key={menu} className="title-bar-menu-group">
      <button type="button" ref={triggers[menu]} className="quiet-button"
        aria-expanded={open === menu} aria-controls={open === menu ? panelId : undefined}
        onClick={() => setOpen(open === menu ? null : menu)}
        onKeyDown={event => { if (!open && !正在组字.current && !输入法处理按键(event.nativeEvent) && event.key === "ArrowDown") { event.preventDefault(); setOpen(menu); } }}>
        {labels[menu]}
      </button>
      {open === menu && <div id={panelId} className="title-bar-menu-panel" ref={panel}>
        {menuItems[menu].map(item => <button type="button" className="quiet-button"
          key={item.label} onClick={() => { close(); item.run(); }}>{item.label}</button>)}
      </div>}
    </div>)}
  </div>;
}

export function TitleBarButtons({ labels, maximize, onError }: {
  labels: Labels["titleBar"]; maximize: RefObject<HTMLButtonElement | null>; onError: () => void;
}) {
  const [maximized, setMaximized] = useState(false);
  useEffect(() => {
    let active = true;
    let version = 0;
    async function refresh() {
      const request = ++version;
      try {
        const result = await invoke<boolean>("title_bar_action", { action: "isMaximized" });
        if (active && request === version) setMaximized(result);
      } catch { /* Native window state can disappear during shutdown. */ }
    }
    const unlisten = listen("tauri://resize", () => void refresh());
    void unlisten.then(refresh, refresh);
    return () => { active = false; void unlisten.then(stop => stop(), () => undefined); };
  }, []);
  function run(action: WindowAction) {
    void invoke("title_bar_action", { action }).catch(onError);
  }
  const toggle = maximized ? labels.restore : labels.maximize;
  return <div className="title-bar-buttons">
    <button type="button" className="quiet-button" aria-label={labels.minimize}
      title={labels.minimize} onClick={() => run("minimize")}><Icon name="minimize" /></button>
    <button type="button" className="quiet-button" ref={maximize} aria-label={toggle}
      title={toggle} onClick={() => run("toggleMaximize")}><Icon name={maximized ? "restoreWindow" : "maximize"} /></button>
    <button type="button" className="quiet-button title-bar-close" aria-label={labels.close}
      title={labels.close} onClick={() => run("close")}><Icon name="close" /></button>
  </div>;
}
