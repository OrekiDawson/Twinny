import { invoke } from "@tauri-apps/api/core";
import { useState, type ReactNode } from "react";

export function 可打开网页(value: string, source?: string | null) {
  try {
    const base = source ? new URL(source) : undefined;
    const url = new URL(value, base?.origin === "https://github.com" ? base : undefined);
    return (url.protocol === "https:" || url.protocol === "http:") && !url.username && !url.password ? url.href : "";
  } catch { return ""; }
}

export function 外部网页链接({ href, children, failed }: { href: string; children: ReactNode; failed: string }) {
  const [错误, 设置错误] = useState(false);
  const address = 可打开网页(href);
  if (!address) return <>{children}</>;
  return <><a href={address} title={address} onClick={事件 => {
    事件.preventDefault();
    设置错误(false);
    void invoke("open_external_link", { address }).catch(() => 设置错误(true));
  }} onAuxClick={事件 => 事件.preventDefault()}>{children}</a>
    {错误 && <span role="alert"> {failed}</span>}
  </>;
}
