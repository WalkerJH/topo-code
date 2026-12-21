import hljs from "highlight.js/lib/core";
import bash from "highlight.js/lib/languages/bash";
import c from "highlight.js/lib/languages/c";
import cpp from "highlight.js/lib/languages/cpp";
import css from "highlight.js/lib/languages/css";
import go from "highlight.js/lib/languages/go";
import ini from "highlight.js/lib/languages/ini";
import java from "highlight.js/lib/languages/java";
import javascript from "highlight.js/lib/languages/javascript";
import json from "highlight.js/lib/languages/json";
import kotlin from "highlight.js/lib/languages/kotlin";
import markdown from "highlight.js/lib/languages/markdown";
import php from "highlight.js/lib/languages/php";
import python from "highlight.js/lib/languages/python";
import ruby from "highlight.js/lib/languages/ruby";
import rust from "highlight.js/lib/languages/rust";
import sql from "highlight.js/lib/languages/sql";
import typescript from "highlight.js/lib/languages/typescript";
import xml from "highlight.js/lib/languages/xml";
import yaml from "highlight.js/lib/languages/yaml";
import React from "react";

hljs.registerLanguage("bash", bash);
hljs.registerLanguage("c", c);
hljs.registerLanguage("cpp", cpp);
hljs.registerLanguage("css", css);
hljs.registerLanguage("go", go);
hljs.registerLanguage("ini", ini);
hljs.registerLanguage("java", java);
hljs.registerLanguage("javascript", javascript);
hljs.registerLanguage("json", json);
hljs.registerLanguage("kotlin", kotlin);
hljs.registerLanguage("markdown", markdown);
hljs.registerLanguage("php", php);
hljs.registerLanguage("python", python);
hljs.registerLanguage("ruby", ruby);
hljs.registerLanguage("rust", rust);
hljs.registerLanguage("sql", sql);
hljs.registerLanguage("typescript", typescript);
hljs.registerLanguage("xml", xml);
hljs.registerLanguage("yaml", yaml);

const EXT_TO_LANG: Record<string, string> = {
  ts: "typescript",
  tsx: "typescript",
  mts: "typescript",
  cts: "typescript",
  js: "javascript",
  jsx: "javascript",
  mjs: "javascript",
  cjs: "javascript",
  rs: "rust",
  py: "python",
  go: "go",
  java: "java",
  kt: "kotlin",
  kts: "kotlin",
  c: "c",
  h: "c",
  cpp: "cpp",
  cc: "cpp",
  cxx: "cpp",
  hpp: "cpp",
  hh: "cpp",
  php: "php",
  rb: "ruby",
  css: "css",
  scss: "css",
  less: "css",
  html: "xml",
  htm: "xml",
  xml: "xml",
  svg: "xml",
  json: "json",
  jsonc: "json",
  yaml: "yaml",
  yml: "yaml",
  toml: "ini",
  ini: "ini",
  md: "markdown",
  markdown: "markdown",
  sh: "bash",
  bash: "bash",
  zsh: "bash",
  sql: "sql",
};

export function languageFromPath(filePath?: string): string | undefined {
  if (!filePath) return undefined;
  const base = filePath.split("/").pop() ?? filePath;
  const dot = base.lastIndexOf(".");
  if (dot < 0) return undefined;
  const ext = base.slice(dot + 1).toLowerCase();
  return EXT_TO_LANG[ext];
}

export interface SyntaxToken {
  text: string;
  className?: string;
}

const TOKEN_CACHE_LIMIT = 6000;
const tokenCache = new Map<string, SyntaxToken[]>();

function decodeEntities(s: string): string {
  if (!s.includes("&")) return s;
  return s
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&#x27;/g, "'")
    .replace(/&#x60;/g, "`")
    .replace(/&amp;/g, "&");
}

function parseHljsHtml(html: string): SyntaxToken[] {
  const tokens: SyntaxToken[] = [];
  const stack: string[] = [];
  const tagRe = /<span class="([^"]+)">|<\/span>/g;
  let lastIndex = 0;
  let match = tagRe.exec(html);

  while (match !== null) {
    if (match.index > lastIndex) {
      const text = decodeEntities(html.slice(lastIndex, match.index));
      if (text) {
        const cls = stack.length > 0 ? stack[stack.length - 1] : undefined;
        tokens.push(cls ? { text, className: cls } : { text });
      }
    }
    if (match[1] !== undefined) {
      stack.push(match[1]);
    } else {
      stack.pop();
    }
    lastIndex = tagRe.lastIndex;
    match = tagRe.exec(html);
  }

  if (lastIndex < html.length) {
    const text = decodeEntities(html.slice(lastIndex));
    if (text) {
      const cls = stack.length > 0 ? stack[stack.length - 1] : undefined;
      tokens.push(cls ? { text, className: cls } : { text });
    }
  }

  return tokens;
}

export function tokenizeLine(
  text: string,
  language: string | undefined,
): SyntaxToken[] | null {
  if (!language || !text) return null;
  // Avoid expensive regex tokenization on huge minified lines.
  if (text.length > 1000) return null;

  const key = `${language}\0${text}`;
  const cached = tokenCache.get(key);
  if (cached) return cached;

  try {
    const html = hljs.highlight(text, { language, ignoreIllegals: true }).value;
    const tokens = parseHljsHtml(html);
    if (tokenCache.size >= TOKEN_CACHE_LIMIT) {
      const oldest = tokenCache.keys().next().value;
      if (oldest !== undefined) tokenCache.delete(oldest);
    }
    tokenCache.set(key, tokens);
    return tokens;
  } catch {
    return null;
  }
}

/**
 * Renders a code line with optional syntax highlighting and an optional
 * inline diff highlight range `[start, end)` that composes cleanly over tokens.
 */
export function renderHighlightedCode(
  text: string,
  language: string | undefined,
  inlineRange: [number, number] | undefined,
  inlineClassName: string | undefined,
): React.ReactNode {
  if (!text) return " ";

  const tokens = tokenizeLine(text, language);
  if (!tokens) {
    if (!inlineRange || !inlineClassName) return text;
    const [start, end] = inlineRange;
    return (
      <>
        {text.slice(0, start)}
        <span className={inlineClassName}>{text.slice(start, end)}</span>
        {text.slice(end)}
      </>
    );
  }

  if (!inlineRange || !inlineClassName) {
    let offset = 0;
    return tokens.map((tok) => {
      const tokKey = `${offset}-${tok.className ?? ""}`;
      offset += tok.text.length;
      return tok.className ? (
        <span key={tokKey} className={tok.className}>
          {tok.text}
        </span>
      ) : (
        <React.Fragment key={tokKey}>{tok.text}</React.Fragment>
      );
    });
  }

  const [hlStart, hlEnd] = inlineRange;
  const out: React.ReactNode[] = [];
  let offset = 0;
  let key = 0;

  for (const tok of tokens) {
    const tokStart = offset;
    const tokEnd = offset + tok.text.length;
    offset = tokEnd;

    if (tokEnd <= hlStart || tokStart >= hlEnd) {
      out.push(
        tok.className ? (
          <span key={key++} className={tok.className}>
            {tok.text}
          </span>
        ) : (
          <React.Fragment key={key++}>{tok.text}</React.Fragment>
        ),
      );
      continue;
    }

    const innerStart = Math.max(hlStart, tokStart) - tokStart;
    const innerEnd = Math.min(hlEnd, tokEnd) - tokStart;

    if (innerStart > 0) {
      const before = tok.text.slice(0, innerStart);
      out.push(
        tok.className ? (
          <span key={key++} className={tok.className}>
            {before}
          </span>
        ) : (
          <React.Fragment key={key++}>{before}</React.Fragment>
        ),
      );
    }

    const mid = tok.text.slice(innerStart, innerEnd);
    const midClass = tok.className
      ? `${inlineClassName} ${tok.className}`
      : inlineClassName;
    out.push(
      <span key={key++} className={midClass}>
        {mid}
      </span>,
    );

    if (innerEnd < tok.text.length) {
      const after = tok.text.slice(innerEnd);
      out.push(
        tok.className ? (
          <span key={key++} className={tok.className}>
            {after}
          </span>
        ) : (
          <React.Fragment key={key++}>{after}</React.Fragment>
        ),
      );
    }
  }

  return out;
}
