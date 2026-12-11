import { useContext, useId, type ComponentPropsWithRef } from "react";
import { PlatformUX } from "./DialogActions";
import { isCompositionKey } from "./composition";
import { formatShortcut, 会话输入按键 } from "./keyboard";

type 输入属性 = Omit<ComponentPropsWithRef<"textarea">, "onKeyDown" | "value"> & {
  value: string;
  可以提交: boolean;
  提交名称?: string;
  换行名称: string;
};

export function MessageInput({ value, 可以提交, 提交名称, 换行名称, "aria-describedby": 描述, ...属性 }: 输入属性) {
  const 平台 = useContext(PlatformUX);
  const 提示标识 = useId();
  const 描述标识 = 描述 ? `${提示标识} ${描述}` : 提示标识;
  const 提交键 = formatShortcut(["Enter"], 平台);
  const 换行键 = formatShortcut(["Shift", "Enter"], 平台);

  return <>
    <textarea {...属性} value={value} aria-describedby={描述标识} onKeyDown={事件 => {
      if (事件.defaultPrevented) return;
      const 操作 = 会话输入按键(事件.nativeEvent, isCompositionKey(事件.nativeEvent), 可以提交 && !!value.trim());
      if (!操作) return;
      事件.preventDefault();
      if (操作 === "提交") 事件.currentTarget.form?.requestSubmit();
    }} />
    <div id={提示标识} className="composer-shortcuts">
      {提交名称 && <span><kbd aria-hidden="true">{提交键.visible}</kbd><span className="sr-only">{提交键.accessible} </span>
        {" "}{提交名称}</span>}
      <span><kbd aria-hidden="true">{换行键.visible}</kbd><span className="sr-only">{换行键.accessible} </span>
        {" "}{换行名称}</span>
    </div>
  </>;
}
