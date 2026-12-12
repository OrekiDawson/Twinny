import { useId, type ComponentPropsWithRef } from "react";
import { isCompositionKey } from "./composition";
import { 会话输入按键 } from "./keyboard";
import { Shortcut } from "./Shortcut";

type 输入属性 = Omit<ComponentPropsWithRef<"textarea">, "onKeyDown" | "value"> & {
  value: string;
  可以提交: boolean;
  提交名称?: string;
  换行名称: string;
};

export function 消息输入框({ value, 可以提交, 提交名称, 换行名称, "aria-describedby": 描述, ...属性 }: 输入属性) {
  const 提示标识 = useId();
  const 描述标识 = 描述 ? `${提示标识} ${描述}` : 提示标识;

  return <>
    <textarea {...属性} value={value} aria-describedby={描述标识} onKeyDown={事件 => {
      if (事件.defaultPrevented) return;
      const 操作 = 会话输入按键(事件.nativeEvent, isCompositionKey(事件.nativeEvent), 可以提交 && !!value.trim());
      if (!操作) return;
      事件.preventDefault();
      if (操作 === "提交") 事件.currentTarget.form?.requestSubmit();
    }} />
    <div id={提示标识} className="composer-shortcuts">
      {提交名称 && <span><Shortcut keys={["Enter"]} />{" "}{提交名称}</span>}
      <span><Shortcut keys={["Shift", "Enter"]} />{" "}{换行名称}</span>
    </div>
  </>;
}
