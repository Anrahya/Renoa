import { describe, expect, it } from "vitest";
import source from "./host-markdown.tsx?raw";
import { renderToStaticMarkup } from "react-dom/server";
import { HostMarkdown, safeHref } from "./host-markdown";

describe("safe Markdown rendering", () => {
  it("renders headings, lists, emphasis, code, fenced blocks and safe links as React elements", () => {
    const html = renderToStaticMarkup(<HostMarkdown text={[
      "## Result",
      "",
      "A **bold** and *italic* line with `inline()` code.",
      "",
      "- first",
      "- second",
      "",
      "1. one",
      "2. two",
      "",
      "```ts",
      "const x = 1;",
      "```",
      "",
      "See [docs](https://example.com/path?x=1) and [share](/s/abc123).",
    ].join("\n")} />);
    expect(html).toContain("<h2>Result</h2>");
    expect(html).toContain("<strong>bold</strong>");
    expect(html).toContain("<em>italic</em>");
    expect(html).toContain("<code>inline()</code>");
    expect(html).toContain("<ul><li>first</li><li>second</li></ul>");
    expect(html).toContain("<ol><li>one</li><li>two</li></ol>");
    expect(html).toContain('data-language="ts"');
    expect(html).toContain("const x = 1;");
    expect(html).toContain('href="https://example.com/path?x=1"');
    expect(html).toContain('rel="noreferrer noopener"');
    expect(html).toContain('href="/s/abc123"');
  });

  it("rejects unsafe link schemes and never injects raw HTML", () => {
    expect(safeHref("javascript:alert(1)")).toBeNull();
    expect(safeHref("data:text/html,hi")).toBeNull();
    expect(safeHref("//evil.example/x")).toBeNull();
    expect(safeHref("/s/ok")).toBe("/s/ok");
    expect(safeHref("https://example.com")).toBe("https://example.com");
    const html = renderToStaticMarkup(<HostMarkdown text={"<script>alert(1)</script> [run](javascript:alert(1)) [bad](data:text/html,x)"} />);
    expect(html).not.toContain("<script>");
    expect(html).toContain("&lt;script&gt;alert(1)&lt;/script&gt;");
    expect(html).not.toContain("javascript:alert(1)\"");
    expect(html).not.toContain("href=\"javascript");
    expect(html).not.toContain("href=\"data");
  });

  it("does not rely on dangerouslySetInnerHTML", () => {
    expect(source).not.toContain("dangerouslySetInnerHTML");
  });
});
