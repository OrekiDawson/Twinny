import { createContext, useContext, useEffect, useRef } from "react";
import { isCompositionKey } from "./composition";
import { orderConfirmation, type DesktopPlatform } from "./platformUx";

export const PlatformUX = createContext<DesktopPlatform>("other");

type Action = { label: string; disabled?: boolean; run?: () => void };

export function DialogActions({ confirm, dismiss, dangerous = false, focusDismiss = false }: {
  confirm?: Action; dismiss?: Action; dangerous?: boolean; focusDismiss?: boolean;
}) {
  const platform = useContext(PlatformUX);
  const dismissButton = useRef<HTMLButtonElement>(null);
  const canFocusDismiss = focusDismiss && !!dismiss && !dismiss.disabled;
  useEffect(() => { if (canFocusDismiss) dismissButton.current?.focus(); }, [canFocusDismiss]);
  const positive = confirm && <button key="confirm" type={confirm.run ? "button" : "submit"}
    className="primary-button" disabled={confirm.disabled} onClick={confirm.run}>{confirm.label}</button>;
  const negative = dismiss && <button key="dismiss" type="button" ref={dismissButton} className="quiet-button"
    data-safe-focus={dangerous || undefined} disabled={dismiss.disabled} onClick={dismiss.run}>{dismiss.label}</button>;

  return <div className="settings-actions" onKeyDown={focusDismiss ? event => {
    if (event.key !== "Escape" || !canFocusDismiss || isCompositionKey(event.nativeEvent)) return;
    event.preventDefault();
    event.stopPropagation();
    dismiss?.run?.();
  } : undefined}>{orderConfirmation(platform, positive, negative)}</div>;
}

export function showConfirmation(dialog: HTMLDialogElement | null) {
  if (!dialog || dialog.open) return;
  const safeAction = dialog.querySelector<HTMLElement>("[data-safe-focus]:not([disabled])");
  safeAction?.setAttribute("autofocus", "");
  dialog.showModal();
  safeAction?.removeAttribute("autofocus");
}
