import type { Parent } from "hast";
import type { Options } from "react-markdown";
import { Markdown内容, type Markdown文案 } from "./Markdown内容";
import messages from "./messages.json";
import rehypeRaw from "rehype-raw";
import rehypeSanitize from "rehype-sanitize";
import { 外部网页链接 } from "./外部网页链接";
export { 外部网页链接 as ReviewLink };

const allowedReviewHtml = {
  tagNames: [
    "a", "blockquote", "br", "code", "del", "details", "div", "em", "h1", "h2",
    "h3", "h4", "h5", "h6", "hr", "input", "kbd", "li", "ol", "p", "pre", "s", "span",
    "strong", "summary", "table", "tbody", "td", "th", "thead", "tr", "ul",
  ],
  attributes: {
    a: ["href", "title"],
    code: [["className", /^language-[a-z0-9_+#.-]+$/i, "math-inline", "math-display"]],
    ol: ["start"], input: [["type", "checkbox"], "checked", ["disabled", true]],
  },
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

const 审查扩展: Options["rehypePlugins"] = [rehypeRaw, removeReviewMetadata, [rehypeSanitize, allowedReviewHtml]];

export function ReviewMarkdown({ body, source, failed, 文案 = messages["en-US"].markdown }: {
  body: string; source?: string | null; failed: string; 文案?: Markdown文案;
}) {
  return <div className="review-markdown">
    <Markdown内容 正文={body} 文案={文案} 来源={source} 链接失败={failed} 审查扩展={审查扩展} />
  </div>;
}
