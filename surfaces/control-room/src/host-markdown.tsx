import { Fragment, type ReactNode } from "react";

const CONTROL_CHARACTERS = /[\u0000-\u001f\u007f]/;

/** Only absolute http(s) URLs and relative /s/ share paths may become links. */
export function safeHref(raw: string): string | null {
  const value = raw.trim();
  if (value === "" || CONTROL_CHARACTERS.test(value) || /\s/.test(value)) return null;
  if (value.startsWith("/s/")) return value;
  if (!/^https?:\/\//i.test(value)) return null;
  try {
    const parsed = new URL(value);
    return parsed.protocol === "http:" || parsed.protocol === "https:" ? value : null;
  } catch {
    return null;
  }
}

export function HostMarkdown({ text, className = "" }: { readonly text: string; readonly className?: string }) {
  return <div className={`host-markdown ${className}`.trim()}>{blocks(text)}</div>;
}

function blocks(text: string): ReactNode[] {
  const lines = text.replace(/\r\n?/g, "\n").split("\n");
  const nodes: ReactNode[] = [];
  let index = 0;
  let key = 0;
  const nextKey = () => `md-${key++}`;

  while (index < lines.length) {
    const line = lines[index] ?? "";
    if (line.trim() === "") { index += 1; continue; }

    const fence = /^```([\w-]*)\s*$/.exec(line.trim());
    if (fence !== null) {
      const code: string[] = [];
      index += 1;
      while (index < lines.length && !/^```\s*$/.test((lines[index] ?? "").trim())) {
        code.push(lines[index] ?? "");
        index += 1;
      }
      if (index < lines.length) index += 1;
      nodes.push(<pre key={nextKey()}><code data-language={fence[1] || undefined}>{code.join("\n")}</code></pre>);
      continue;
    }

    const heading = /^(#{1,6})\s+(.*)$/.exec(line);
    if (heading !== null) {
      const level = Math.min(6, heading[1]?.length ?? 1);
      const content = inline(heading[2] ?? "", nextKey());
      const Tag = `h${level}` as "h1" | "h2" | "h3" | "h4" | "h5" | "h6";
      nodes.push(<Tag key={nextKey()}>{content}</Tag>);
      index += 1;
      continue;
    }

    const unordered = /^\s*[-*+]\s+(.*)$/.exec(line);
    const ordered = /^\s*\d+[.)]\s+(.*)$/.exec(line);
    if (unordered !== null || ordered !== null) {
      const tag = ordered !== null ? "ol" : "ul";
      const pattern = ordered !== null ? /^\s*\d+[.)]\s+(.*)$/ : /^\s*[-*+]\s+(.*)$/;
      const items: string[] = [];
      while (index < lines.length) {
        const match = pattern.exec(lines[index] ?? "");
        if (match === null) break;
        items.push(match[1] ?? "");
        index += 1;
      }
      const children = items.map((item) => <li key={nextKey()}>{inline(item, nextKey())}</li>);
      nodes.push(tag === "ol" ? <ol key={nextKey()}>{children}</ol> : <ul key={nextKey()}>{children}</ul>);
      continue;
    }

    if (/^\s*>\s?/.test(line)) {
      const quoted: string[] = [];
      while (index < lines.length && /^\s*>\s?/.test(lines[index] ?? "")) {
        quoted.push((lines[index] ?? "").replace(/^\s*>\s?/, ""));
        index += 1;
      }
      nodes.push(<blockquote key={nextKey()}>{blocks(quoted.join("\n"))}</blockquote>);
      continue;
    }

    const paragraph: string[] = [];
    while (index < lines.length) {
      const current = lines[index] ?? "";
      if (current.trim() === "" || /^#{1,6}\s+/.test(current) || /^```/.test(current.trim()) ||
        /^\s*([-*+]|\d+[.)])\s+/.test(current) || /^\s*>\s?/.test(current)) break;
      paragraph.push(current.trim());
      index += 1;
    }
    nodes.push(<p key={nextKey()}>{inline(paragraph.join(" "), nextKey())}</p>);
  }
  return nodes;
}

function inline(text: string, keyPrefix: string): ReactNode[] {
  const nodes: ReactNode[] = [];
  let index = 0;
  let part = 0;
  const pushText = (value: string) => { if (value !== "") nodes.push(<Fragment key={`${keyPrefix}-t${part++}`}>{value}</Fragment>); };
  while (index < text.length) {
    const char = text[index];
    if (char === "`") {
      const end = text.indexOf("`", index + 1);
      if (end > index) {
        pushText(""); // keep key allocation predictable
        nodes.push(<code key={`${keyPrefix}-c${part++}`}>{text.slice(index + 1, end)}</code>);
        index = end + 1;
        continue;
      }
    }
    if (text.startsWith("**", index) || text.startsWith("__", index)) {
      const marker = text.slice(index, index + 2);
      const end = text.indexOf(marker, index + 2);
      if (end > index + 2) {
        nodes.push(<strong key={`${keyPrefix}-b${part++}`}>{inline(text.slice(index + 2, end), `${keyPrefix}-b${part}`)}</strong>);
        index = end + 2;
        continue;
      }
    }
    if (char === "*" || char === "_") {
      const end = text.indexOf(char, index + 1);
      if (end > index + 1) {
        nodes.push(<em key={`${keyPrefix}-i${part++}`}>{inline(text.slice(index + 1, end), `${keyPrefix}-i${part}`)}</em>);
        index = end + 1;
        continue;
      }
    }
    if (char === "[") {
      const closeLabel = text.indexOf("](", index + 1);
      const closeUrl = closeLabel === -1 ? -1 : text.indexOf(")", closeLabel + 2);
      if (closeLabel !== -1 && closeUrl !== -1) {
        const label = text.slice(index + 1, closeLabel);
        const href = safeHref(text.slice(closeLabel + 2, closeUrl));
        if (href !== null) {
          const external = /^https?:\/\//i.test(href);
          nodes.push(<a key={`${keyPrefix}-a${part++}`} href={href} {...(external ? { target: "_blank", rel: "noreferrer noopener" } : {})}>{inline(label, `${keyPrefix}-a${part}`)}</a>);
          index = closeUrl + 1;
          continue;
        }
      }
    }
    let next = index + 1;
    while (next < text.length && !/[\`*_[]/.test(text[next] ?? "")) next += 1;
    pushText(text.slice(index, next));
    index = next;
  }
  return nodes;
}
