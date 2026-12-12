import { useContext, useId, useState, type ComponentPropsWithRef, type ReactNode } from "react";
import { isCompositionKey } from "./composition";
import { 会话输入按键 } from "./keyboard";
import { 快捷键 } from "./快捷键";
import { PlatformUX } from "./DialogActions";
import { use上下文菜单, 文本编辑操作 } from "./上下文菜单";

type 输入属性 = Omit<ComponentPropsWithRef<"textarea">, "onKeyDown" | "value"> & {
  value: string;
  可以提交: boolean;
  提交名称?: string;
  换行名称: string;
};

function 输入快捷键({ 提交名称, 换行名称 }: Pick<输入属性, "提交名称" | "换行名称">) {
  return <>
    {提交名称 && <span><快捷键 按键={["Enter"]} />{" "}{提交名称}{" "}</span>}
    <span><快捷键 按键={["Shift", "Enter"]} />{" "}{换行名称}</span>
  </>;
}

export function 消息提交提示({ 提交名称, 换行名称, children }: {
  提交名称?: string; 换行名称: string; children: ReactNode;
}) {
  const [已关闭, 设置已关闭] = useState(false);
  if (!提交名称) return <>{children}</>;
  return <span className="消息提交提示" data-dismissed={已关闭 || undefined}
    onPointerEnter={() => 设置已关闭(false)} onFocus={() => 设置已关闭(false)}
    onKeyDown={事件 => {
      if (事件.key !== "Escape" || 已关闭 || isCompositionKey(事件.nativeEvent)) return;
      设置已关闭(true);
      事件.stopPropagation();
    }}>
    {children}
    <span className="消息快捷键提示" aria-hidden="true">
      <输入快捷键 提交名称={提交名称} 换行名称={换行名称} />
    </span>
  </span>;
}

export function 消息输入框({ value, 可以提交, 提交名称, 换行名称, "aria-describedby": 描述, ...属性 }: 输入属性) {
  const 提示标识 = useId();
  const 描述标识 = 描述 ? `${提示标识} ${描述}` : 提示标识;
  const 平台 = useContext(PlatformUX);
  const 菜单 = use上下文菜单<HTMLTextAreaElement>((输入, 文案) =>
    文本编辑操作(输入, 文案, 平台 === "macos" ? "Meta" : "Control"));

  return <>
    <div className="消息编辑区" data-measure={value + " "}>
    <textarea {...属性} value={value} aria-describedby={描述标识} onContextMenu={菜单.onContextMenu} onKeyDown={事件 => {
      菜单.onKeyDown(事件);
      if (事件.defaultPrevented) return;
      const 操作 = 会话输入按键(事件.nativeEvent, isCompositionKey(事件.nativeEvent), 可以提交 && !!value.trim());
      if (!操作) return;
      事件.preventDefault();
      if (操作 === "提交") 事件.currentTarget.form?.requestSubmit();
    }} />
    </div>
    <div id={提示标识} className="sr-only"><输入快捷键 提交名称={提交名称} 换行名称={换行名称} /></div>
  </>;
}
