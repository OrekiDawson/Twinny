import { invoke } from "@tauri-apps/api/core";
import { toString } from "hast-util-to-string";
import { memo, useDeferredValue, useMemo, useState, type ReactNode } from "react";
import Markdown, { type Options } from "react-markdown";
import rehypeHighlight from "rehype-highlight";
import rehypeKatex from "rehype-katex";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import { 可打开网页, 外部网页链接 } from "./外部网页链接";
import { use上下文菜单, 复制上下文文本 } from "./上下文菜单";
import type messages from "./messages.json";
import "katex/dist/katex.min.css";

export type Markdown文案 = typeof messages["en-US"]["markdown"];

const 扩展: Options["rehypePlugins"] = [
  [rehypeKatex, { trust: false, maxExpand: 250, maxSize: 32 }],
  [rehypeHighlight, { detect: false }],
];
const Markdown扩展 = [remarkGfm, remarkMath];
const 小型栅格图片 = /^data:image\/(?:png|jpeg|gif|webp);base64,[a-z0-9+/]+={0,2}$/i;

function 代码块({ 内容, 语言, 文案, children }: {
  内容: string; 语言?: string; 文案: Markdown文案; children: ReactNode;
}) {
  const [反馈, 设置反馈] = useState<"copied" | "copyFailed" | null>(null);
  const 行数 = 内容.replace(/\n$/, "").split("\n").length;
  const 代码 = <pre tabIndex={0}>{children}</pre>;
  return <figure className="markdown-code-block">
    <figcaption>
      <bdi>{语言 || 文案.code}</bdi>
      <button type="button" className="quiet-button" onClick={() => {
        void invoke("copy_message_code", { text: 内容 }).then(() => 设置反馈("copied"), () => 设置反馈("copyFailed"));
      }}>{反馈 === "copied" ? 文案.copied : 文案.copy}</button>
    </figcaption>
    {行数 > 32 ? <details><summary>{文案.expand.replace("{count}", String(行数))}</summary>{代码}</details> : 代码}
    {反馈 === "copyFailed" && <small role="status">{文案.copyFailed}</small>}
  </figure>;
}

export const Markdown内容 = memo(function Markdown内容({ 正文, 文案, 流式 = false, 来源, 审查扩展, 链接失败, 引用 }: {
  正文: string; 文案: Markdown文案; 流式?: boolean; 来源?: string | null;
  审查扩展?: Options["rehypePlugins"]; 链接失败?: string; 引用?: (文字: string) => void;
}) {
  const 延迟正文 = useDeferredValue(正文);
  const 失败文案 = 链接失败 ?? 文案.linkFailed;
  const 组件 = useMemo<Options["components"]>(() => ({
    a: ({ href, children }) => href ? <外部网页链接 href={href} failed={失败文案}>{children}</外部网页链接> : <>{children}</>,
    img: ({ src, alt }) => src && src.startsWith("data:image/")
      ? <img src={src} alt={alt ?? ""} loading="lazy" />
      : src ? <外部网页链接 href={src} failed={失败文案}>{alt || 文案.image}</外部网页链接> : <>{alt}</>,
    input: ({ checked }) => <input type="checkbox" checked={checked} disabled />,
    table: ({ children }) => <div className="markdown-table" tabIndex={0}><table>{children}</table></div>,
    pre: ({ node, children }) => {
      const 项 = node?.children[0];
      if (项?.type !== "element" || 项.tagName !== "code") return <pre>{children}</pre>;
      const 样式 = 项.properties.className;
      const 语言 = (Array.isArray(样式) ? 样式.map(String) : String(样式 ?? "").split(/\s+/))
        .find(名称 => /^language-[a-z0-9_+#.-]{1,32}$/i.test(名称))?.slice("language-".length);
      return <代码块 内容={toString(项)} 语言={语言} 文案={文案}>{children}</代码块>;
    },
  }), [文案, 失败文案]);
  const 菜单 = use上下文菜单<HTMLDivElement>((区域, 文案) => {
    if (!正文.trim()) return [];
    const 选区 = document.getSelection();
    const 可复制文本 = 选区 && 区域.contains(选区.anchorNode) && 区域.contains(选区.focusNode) && !选区.isCollapsed
      ? 选区.toString() : 区域.innerText;
    return [
      { label: 文案.copy, run: () => 复制上下文文本(可复制文本) },
      { label: 文案.copyMarkdown, run: () => 复制上下文文本(正文) },
      ...(引用 ? [{ label: 文案.quote, run: () => 引用(可复制文本) }] : []),
    ];
  });
  return <div className="markdown-content" dir="auto" onContextMenu={菜单.onContextMenu} onKeyDown={菜单.onKeyDown} tabIndex={-1}>
    <Markdown skipHtml={!审查扩展} remarkPlugins={Markdown扩展}
      rehypePlugins={审查扩展 ? [...审查扩展, ...扩展] : 扩展}
      urlTransform={(值, 属性) => 属性 === "src" && !审查扩展 && 值.length <= 1_400_000 && 小型栅格图片.test(值)
        ? 值 : 可打开网页(值, 来源)}
      components={组件}>
      {流式 ? 延迟正文 : 正文}
    </Markdown>
  </div>;
});
