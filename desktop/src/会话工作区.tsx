import { useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from "react";

export function 新建会话工作区({ 欢迎语, 输入, children }: { 欢迎语: string; 输入: ReactNode; children?: ReactNode }) {
  return <div className="会话工作区 新建会话工作区">
    <div className="新建会话内容">
      <h1 dir="auto">{欢迎语}</h1>
      {输入}
      {children}
    </div>
  </div>;
}

export function 会话工作区({ 标题, 标题操作, 输入, 会话, 更新, 最新消息, 消息流, children }: {
  标题: string; 标题操作?: ReactNode; 输入?: ReactNode; 会话?: string;
  更新?: unknown; 最新消息: string; 消息流?: RefObject<HTMLDivElement | null>; children: ReactNode;
}) {
  const 内置消息流 = useRef<HTMLDivElement>(null);
  const 容器 = 消息流 ?? 内置消息流;
  const 跟随底部 = useRef(true);
  const 上次会话 = useRef<string | undefined>(undefined);
  const [有新消息, 设置有新消息] = useState(false);

  function 滚至底部() {
    if (容器.current) 容器.current.scrollTop = 容器.current.scrollHeight;
    跟随底部.current = true;
    设置有新消息(false);
  }

  useLayoutEffect(() => {
    if (上次会话.current !== 会话) {
      上次会话.current = 会话;
      滚至底部();
    } else if (会话 && 更新 != null) {
      if (跟随底部.current) 滚至底部();
      else 设置有新消息(true);
    }
  }, [会话, 更新]);

  useLayoutEffect(() => {
    const 消息 = 容器.current;
    if (!消息) return;
    const 观察 = new ResizeObserver(() => {
      if (跟随底部.current && 消息.clientHeight) 消息.scrollTop = 消息.scrollHeight;
    });
    观察.observe(消息);
    return () => 观察.disconnect();
  }, [容器]);

  return <div className="会话工作区">
    <header className="会话标题栏">
      <h1 className="conversation-title" title={标题} dir="auto">{标题}</h1>
      {标题操作}
    </header>
    <div className="conversation-stream" ref={容器} tabIndex={0} onScroll={事件 => {
      const { scrollTop, scrollHeight, clientHeight } = 事件.currentTarget;
      if (!clientHeight) return;
      跟随底部.current = scrollHeight - scrollTop - clientHeight <= 32;
      if (跟随底部.current) 设置有新消息(false);
    }}>
      <div className="会话消息内容">{children}</div>
    </div>
    <footer className="会话输入区">
      {有新消息 && <div className="回到最新消息">
        <button type="button" className="quiet-button" onClick={滚至底部}>{最新消息}</button>
      </div>}
      {输入}
    </footer>
  </div>;
}
