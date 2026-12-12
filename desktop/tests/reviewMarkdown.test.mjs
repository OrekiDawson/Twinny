import assert from "node:assert/strict";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";

test("renders supported review formatting and drops active content and machine metadata", async () => {
  const root = fileURLToPath(new URL("../", import.meta.url));
  const server = await createServer({ root, server: { middlewareMode: true }, optimizeDeps: { noDiscovery: true, include: [] }, appType: "custom" });
  try {
    const { ReviewMarkdown } = await server.ssrLoadModule("/src/ReviewMarkdown.tsx");
    const body = [
      "![Kody badge](https://img.shields.io/badge/demo)",
      "**重点** &amp; &#x4f60;",
      "<details><summary>适用范围</summary><p>已保留</p></details>",
      "<details><summary>Prompt for LLM</summary>机器内文</details>",
      "<!-- Kody bot tag -->",
      "<script>untrustedScript()</script>",
      '<div onclick="unsafe()">安全正文</div>',
      "```rust\nlet v = 1;\n```",
      "[GitHub](https://github.com/example/repo)",
      "[本地文件](file:///etc/example)",
    ].join("\n\n");
    const html = renderToStaticMarkup(createElement(ReviewMarkdown, { body, failed: "Link unavailable" }));
    for (const value of ["<strong>重点</strong>", "&amp; 你", "<details><summary>适用范围", "已保留",
      'class="hljs language-rust"', "markdown-code-block", "hljs-keyword", 'href="https://github.com/example/repo"', "安全正文"]) {
      assert.ok(html.includes(value), value);
    }
    assert.match(html.replace(/<[^>]+>/g, ""), /let v = 1;/);
    for (const value of ["<script", "untrustedScript", "onclick", "file://", "img.shields.io", "机器内文", "Kody bot tag"]) {
      assert.ok(!html.includes(value), value);
    }
    const { Markdown内容 } = await server.ssrLoadModule("/src/Markdown内容.tsx");
    const { default: 文案 } = await server.ssrLoadModule("/src/messages.json");
    const 正文 = [
      "# Review",
      "- [x] verified",
      "- parent\n  - child",
      "| Test | State |\n| --- | --- |\n| build | ~~failed~~ passed |",
      "Inline $x^2$ and a block.",
      "$$\n\\frac{1}{2}\n$$",
      "![external](https://example.net/tracker.png)",
      "<script>scriptPayload()</script>",
      "[unsafe](javascript:alert%281%29)",
      "~~~rust\n    let result = 2;",
    ].join("\n\n");
    const 会话 = renderToStaticMarkup(createElement(Markdown内容, { 正文, 文案: 文案["en-US"].markdown, 流式: true }));
    for (const value of ["<h1>Review</h1>", "type=\"checkbox\"", "<table>", "<del>failed</del>",
      "katex-display", "katex-mathml", "markdown-code-block", "hljs-keyword", "external"]) {
      assert.ok(会话.includes(value), value);
    }
    for (const value of ["<script", "scriptPayload()", "javascript:", 'src="https://example.net']) {
      assert.ok(!会话.includes(value), value);
    }
  } finally {
    await server.close();
  }
});
