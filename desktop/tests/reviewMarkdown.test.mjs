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
      '<pre><code class="language-rust">', "let v = 1;", 'href="https://github.com/example/repo"', "安全正文"]) {
      assert.ok(html.includes(value), value);
    }
    for (const value of ["<script", "untrustedScript", "onclick", "file://", "img.shields.io", "机器内文", "Kody bot tag"]) {
      assert.ok(!html.includes(value), value);
    }
  } finally {
    await server.close();
  }
});
