import { invoke } from "@tauri-apps/api/core";
import type { Parent } from "hast";
import { useState, type ReactNode } from "react";
import Markdown from "react-markdown";
import rehypeRaw from "rehype-raw";
import rehypeSanitize from "rehype-sanitize";

const allowedReviewHtml = {
  tagNames: [
    "a", "blockquote", "br", "code", "del", "details", "div", "em", "h1", "h2",
    "h3", "h4", "h5", "h6", "hr", "kbd", "li", "ol", "p", "pre", "s", "span",
    "strong", "summary", "table", "tbody", "td", "th", "thead", "tr", "ul",
  ],
  attributes: { a: ["href", "title"], code: [["className", /^language-[a-z0-9_+-]+$/i]], ol: ["start"] },
  protocols: { href: ["https", "http"] },
  strip: ["script", "style", "iframe", "object", "embed", "svg", "math", "form"],
  allowComments: false,
};

function textOf(node: Parent["children"][number]): string {
  if (node.type === "text") return node.value;
  return "children" in node ? node.children.map(textOf).join("") : "";
}

function removeReviewMetadata() {
  function filter(parent: Parent) {
    parent.children = parent.children.filter(node => {
      if (node.type === "comment") return false;
      if (node.type !== "element") return true;
      if (node.tagName === "details") {
        const summary = node.children.find(child => child.type === "element" && child.tagName === "summary");
        if (summary && textOf(summary).trim().toLowerCase() === "prompt for llm") return false;
      }
      filter(node);
      return node.tagName !== "p" || node.children.some(child => child.type !== "text" || child.value.trim());
    });
  }
  return filter;
}

function browserAddress(value: string, source?: string | null) {
  try {
    const base = source ? new URL(source) : undefined;
    const url = new URL(value, base?.origin === "https://github.com" ? base : undefined);
    return (url.protocol === "https:" || url.protocol === "http:") && !url.username && !url.password ? url.href : "";
  } catch { return ""; }
}

export function ReviewLink({ href, children, failed }: { href: string; children: ReactNode; failed: string }) {
  const [error, setError] = useState(false);
  const address = browserAddress(href);
  if (!address) return <>{children}</>;
  return <><a href={address} title={address} onClick={event => {
    event.preventDefault();
    setError(false);
    void invoke("open_external_link", { address }).catch(() => setError(true));
  }} onAuxClick={event => event.preventDefault()}>{children}</a>
    {error && <span role="alert"> {failed}</span>}
  </>;
}

export function ReviewMarkdown({ body, source, failed }: { body: string; source?: string | null; failed: string }) {
  return <div className="review-markdown" dir="auto">
    <Markdown rehypePlugins={[rehypeRaw, removeReviewMetadata, [rehypeSanitize, allowedReviewHtml]]}
      urlTransform={value => browserAddress(value, source)}
      components={{ a: ({ href, children }) => href ? <ReviewLink href={href} failed={failed}>{children}</ReviewLink> : <>{children}</> }}>
      {body}
    </Markdown>
  </div>;
}
