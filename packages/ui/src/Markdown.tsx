import { lexer, type Token, type Tokens } from "marked";
import React, { createContext, useContext, useMemo } from "react";
import styles from "./Markdown.module.css";
import { CodeBlock } from "./primitives/CodeBlock";
import { languageFromPath, renderHighlightedCode } from "./syntaxHighlight";

const PATH_REF_RE =
  /(^|[^\w/.:@-])((?:[\w@.+-]+\/)*[\w@.+-]+\.[A-Za-z0-9]{1,8}):(\d+)(?:-(\d+))?/g;
const FULL_PATH_REF_RE =
  /^((?:[\w@.+-]+\/)*[\w@.+-]+\.[A-Za-z0-9]{1,8}):(\d+)(?:-(\d+))?$/;
const KNOWN_EXTS = new Set([
  "ts",
  "tsx",
  "mts",
  "cts",
  "js",
  "jsx",
  "mjs",
  "cjs",
  "rs",
  "go",
  "py",
  "java",
  "kt",
  "kts",
  "c",
  "h",
  "cpp",
  "cc",
  "cxx",
  "hpp",
  "hh",
  "cs",
  "rb",
  "php",
  "css",
  "scss",
  "less",
  "html",
  "htm",
  "xml",
  "json",
  "jsonc",
  "yaml",
  "yml",
  "toml",
  "ini",
  "md",
  "markdown",
  "sh",
  "bash",
  "zsh",
  "sql",
]);
const FULL_PATH_ONLY_RE = /^((?:[\w@.+-]+\/)*[\w@.+-]+\.[A-Za-z0-9]{1,8})$/;
const SYMBOL_RE = /^[A-Za-z_][\w]*(?:(?:::|\.)[A-Za-z_]\w*)*$/;

export interface ResolvedSymbol {
  file: string;
  line?: number;
  endLine?: number;
}

export interface MarkdownLinkHandlers {
  onOpenPath?: (file: string, line?: number, endLine?: number) => void;
  resolveSymbol?: (symbol: string) => ResolvedSymbol | null;
}

export type MarkdownCodeBlockMode = "card" | "plain";

const MarkdownLinksContext = createContext<MarkdownLinkHandlers>({});
const MarkdownCodeBlocksContext = createContext<MarkdownCodeBlockMode>("card");

function isKnownPathOnly(path: string): boolean {
  const dot = path.lastIndexOf(".");
  if (dot < 0) return false;
  return KNOWN_EXTS.has(path.slice(dot + 1).toLowerCase());
}

function PathLink({
  file,
  line,
  endLine,
  children,
}: {
  file: string;
  line?: number;
  endLine?: number;
  children?: React.ReactNode;
}) {
  const { onOpenPath } = useContext(MarkdownLinksContext);
  if (!onOpenPath) return <>{children}</>;
  const range =
    line !== undefined
      ? `${line}${endLine !== undefined && endLine > line ? `-${endLine}` : ""}`
      : "";
  return (
    <button
      type="button"
      className={styles.pathLink}
      onClick={(event) => {
        event.stopPropagation();
        onOpenPath(file, line, endLine);
      }}
      title={`Open ${file}${range ? `:${range}` : ""} in Code`}
    >
      {children ?? `${file}${range ? `:${range}` : ""}`}
    </button>
  );
}

function linkifyText(text: string, keyPrefix: string): React.ReactNode {
  if (!text.includes(":")) return text;
  const nodes: React.ReactNode[] = [];
  const regex = new RegExp(PATH_REF_RE.source, "g");
  let lastIndex = 0;
  let match = regex.exec(text);
  let idx = 0;
  while (match !== null) {
    const prefix = match[1] ?? "";
    const file = match[2];
    const line = Number.parseInt(match[3], 10);
    const endMatch = match[4];
    const endLine = endMatch ? Number.parseInt(endMatch, 10) : undefined;
    const matchStart = match.index + prefix.length;
    if (matchStart > lastIndex) {
      nodes.push(text.slice(lastIndex, matchStart));
    }
    nodes.push(
      <PathLink
        key={`${keyPrefix}-${idx}`}
        file={file}
        line={line}
        endLine={endLine}
      >
        {`${file}:${match[3]}${endMatch ? `-${endMatch}` : ""}`}
      </PathLink>,
    );
    idx += 1;
    lastIndex = match.index + match[0].length;
    match = regex.exec(text);
  }
  if (lastIndex < text.length) {
    nodes.push(text.slice(lastIndex));
  }
  return nodes;
}

function linkifyChildren(
  node: React.ReactNode,
  keyPrefix: string,
  onOpenPath: (file: string, line?: number, endLine?: number) => void,
): React.ReactNode {
  if (typeof node === "string") {
    return linkifyText(node, keyPrefix);
  }
  if (Array.isArray(node)) {
    return React.Children.map(node, (child, index) =>
      linkifyChildren(child, `${keyPrefix}-${index}`, onOpenPath),
    );
  }
  return node;
}

function LinkifiedTag({
  as: Tag,
  children,
  style,
}: {
  as: "p" | "li" | "blockquote" | "td" | "th" | "strong" | "em";
  children?: React.ReactNode;
  style?: React.CSSProperties;
}) {
  const { onOpenPath } = useContext(MarkdownLinksContext);
  if (!onOpenPath) return <Tag style={style}>{children}</Tag>;
  return <Tag style={style}>{linkifyChildren(children, "md", onOpenPath)}</Tag>;
}

function resolveLanguage(rawLanguage?: string): string | undefined {
  if (!rawLanguage) return undefined;
  const raw = rawLanguage.toLowerCase();
  return languageFromPath(`file.${raw}`) ?? raw;
}

function FencedCodeBlock({
  code,
  language,
  rawLanguage,
}: {
  code: string;
  language: string | undefined;
  rawLanguage: string | undefined;
}) {
  const codeBlocks = useContext(MarkdownCodeBlocksContext);
  const plain = codeBlocks === "plain";
  const lines = useMemo(() => {
    const trimmed = code.endsWith("\n") ? code.slice(0, -1) : code;
    let offset = 0;
    return trimmed.split("\n").map((text) => {
      const lineKey = `${offset}-${text.length}`;
      offset += text.length + 1;
      return { key: lineKey, text };
    });
  }, [code]);

  const content = (
    <code>
      {lines.map((line) => (
        <span key={line.key} className={styles.codeLine}>
          {renderHighlightedCode(line.text, language, undefined, undefined)}
        </span>
      ))}
    </code>
  );
  if (plain) {
    return (
      <pre className={`${styles.codePre} ${styles.plainCodePre}`}>
        {content}
      </pre>
    );
  }
  return (
    <CodeBlock
      framed
      header={rawLanguage || "text"}
      copyText={code}
      className={styles.codeBlock}
      preClassName={styles.codePre}
    >
      {content}
    </CodeBlock>
  );
}

function MarkdownInlineCode({ text }: { text: string }) {
  const { onOpenPath, resolveSymbol } = useContext(MarkdownLinksContext);
  const code = <code className={styles.inlineCode}>{text}</code>;
  if (onOpenPath) {
    const refMatch = FULL_PATH_REF_RE.exec(text);
    if (refMatch) {
      const line = Number.parseInt(refMatch[2], 10);
      const endLine = refMatch[3]
        ? Number.parseInt(refMatch[3], 10)
        : undefined;
      return (
        <PathLink file={refMatch[1]} line={line} endLine={endLine}>
          {code}
        </PathLink>
      );
    }
    const pathMatch = FULL_PATH_ONLY_RE.exec(text);
    if (pathMatch && isKnownPathOnly(pathMatch[1])) {
      return <PathLink file={pathMatch[1]}>{code}</PathLink>;
    }
  }
  if (resolveSymbol && SYMBOL_RE.test(text)) {
    const resolved = resolveSymbol(text);
    if (resolved) {
      return (
        <PathLink
          file={resolved.file}
          line={resolved.line}
          endLine={resolved.endLine}
        >
          {code}
        </PathLink>
      );
    }
  }
  return code;
}

function safeUrl(href: string, allowDataImage: boolean): string | undefined {
  const trimmed = href.trim();
  if (!trimmed) return undefined;
  if (
    allowDataImage &&
    /^data:image\/(?:png|jpe?g|gif|webp|avif);base64,/i.test(trimmed)
  ) {
    return trimmed;
  }
  let normalized = "";
  for (const char of trimmed) {
    const code = char.charCodeAt(0);
    if (code > 0x20 && code !== 0x7f) normalized += char;
  }
  const scheme = /^([a-z][a-z0-9+.-]*):/i.exec(normalized);
  if (!scheme) return trimmed;
  const protocol = scheme[1].toLowerCase();
  if (protocol === "http" || protocol === "https" || protocol === "mailto") {
    return trimmed;
  }
  return undefined;
}

function renderHtmlToken(text: string, key: string): React.ReactNode {
  const tag = text.trim().toLowerCase();
  if (/^<br\s*\/?>$/.test(tag)) return <br key={key} />;
  if (/^<hr\s*\/?>$/.test(tag)) return <hr key={key} />;
  return <React.Fragment key={key}>{text}</React.Fragment>;
}

function renderTableCell(
  cell: Tokens.TableCell,
  key: string,
  header: boolean,
): React.ReactNode {
  const style = cell.align ? { textAlign: cell.align } : undefined;
  return (
    <LinkifiedTag key={key} as={header ? "th" : "td"} style={style}>
      {renderTokens(cell.tokens, `${key}-c`)}
    </LinkifiedTag>
  );
}

function renderToken(token: Token, key: string): React.ReactNode {
  switch (token.type) {
    case "space":
    case "def":
      return null;
    case "paragraph":
      return (
        <LinkifiedTag key={key} as="p">
          {renderTokens(token.tokens, `${key}-p`)}
        </LinkifiedTag>
      );
    case "heading": {
      const depth = Math.min(6, Math.max(1, token.depth));
      return React.createElement(
        `h${depth}`,
        { key },
        renderTokens(token.tokens, `${key}-h`),
      );
    }
    case "hr":
      return <hr key={key} />;
    case "blockquote":
      return (
        <LinkifiedTag key={key} as="blockquote">
          {renderTokens(token.tokens, `${key}-b`)}
        </LinkifiedTag>
      );
    case "list": {
      const list = token as Tokens.List;
      const items = list.items.map((item, index) =>
        renderToken(item, `${key}-${index}`),
      );
      if (list.ordered) {
        const start = list.start === "" ? undefined : list.start;
        return (
          <ol key={key} start={start}>
            {items}
          </ol>
        );
      }
      return <ul key={key}>{items}</ul>;
    }
    case "list_item":
      return (
        <LinkifiedTag key={key} as="li">
          {renderTokens(token.tokens, `${key}-li`)}
        </LinkifiedTag>
      );
    case "checkbox":
      return (
        <input
          key={key}
          type="checkbox"
          checked={token.checked}
          disabled
          readOnly
        />
      );
    case "text": {
      const textToken = token as Tokens.Text;
      if (textToken.tokens?.length) {
        return (
          <React.Fragment key={key}>
            {renderTokens(textToken.tokens, `${key}-t`)}
          </React.Fragment>
        );
      }
      return textToken.text;
    }
    case "escape":
      return token.text;
    case "strong":
      return (
        <LinkifiedTag key={key} as="strong">
          {renderTokens(token.tokens, `${key}-s`)}
        </LinkifiedTag>
      );
    case "em":
      return (
        <LinkifiedTag key={key} as="em">
          {renderTokens(token.tokens, `${key}-e`)}
        </LinkifiedTag>
      );
    case "del":
      return <del key={key}>{renderTokens(token.tokens, `${key}-d`)}</del>;
    case "codespan":
      return <MarkdownInlineCode key={key} text={token.text} />;
    case "br":
      return <br key={key} />;
    case "code": {
      const rawLanguage = token.lang?.trim().split(/\s+/)[0]?.toLowerCase();
      return (
        <FencedCodeBlock
          key={key}
          code={token.text}
          language={resolveLanguage(rawLanguage)}
          rawLanguage={rawLanguage}
        />
      );
    }
    case "table": {
      const table = token as Tokens.Table;
      const headerSeen = new Map<string, number>();
      const header = table.header.map((cell) => {
        const base = `${key}-h-${cell.text}`;
        const seen = headerSeen.get(base) ?? 0;
        headerSeen.set(base, seen + 1);
        return renderTableCell(
          cell,
          seen === 0 ? base : `${base}-${seen}`,
          true,
        );
      });
      const rowSeen = new Map<string, number>();
      const rows = table.rows.map((row) => {
        const baseRow = `${key}-r-${row.map((cell) => cell.text).join("|")}`;
        const seenRow = rowSeen.get(baseRow) ?? 0;
        rowSeen.set(baseRow, seenRow + 1);
        const rowKey = seenRow === 0 ? baseRow : `${baseRow}-${seenRow}`;
        const cellSeen = new Map<string, number>();
        const cells = row.map((cell) => {
          const baseCell = `${rowKey}-c-${cell.text}`;
          const seenCell = cellSeen.get(baseCell) ?? 0;
          cellSeen.set(baseCell, seenCell + 1);
          return renderTableCell(
            cell,
            seenCell === 0 ? baseCell : `${baseCell}-${seenCell}`,
            false,
          );
        });
        return <tr key={rowKey}>{cells}</tr>;
      });
      return (
        <div key={key} className={styles.tableWrap}>
          <table>
            <thead>
              <tr>{header}</tr>
            </thead>
            {rows.length > 0 && <tbody>{rows}</tbody>}
          </table>
        </div>
      );
    }
    case "link": {
      const href = safeUrl(token.href, false);
      const children = token.tokens?.length
        ? renderTokens(token.tokens, `${key}-l`)
        : token.text;
      if (!href) {
        return <React.Fragment key={key}>{children}</React.Fragment>;
      }
      return (
        <a
          key={key}
          href={href}
          title={token.title ?? undefined}
          target="_blank"
          rel="noopener noreferrer"
        >
          {children}
        </a>
      );
    }
    case "image": {
      const src = safeUrl(token.href, true);
      if (!src) return token.text;
      return (
        <img
          key={key}
          src={src}
          alt={token.text}
          title={token.title ?? undefined}
          loading="lazy"
        />
      );
    }
    case "html":
      return renderHtmlToken(token.text, key);
    default: {
      const generic = token as Tokens.Generic;
      if (generic.tokens?.length) {
        return (
          <React.Fragment key={key}>
            {renderTokens(generic.tokens, `${key}-g`)}
          </React.Fragment>
        );
      }
      if (typeof generic.text === "string") return generic.text;
      return <React.Fragment key={key}>{generic.raw}</React.Fragment>;
    }
  }
}

function renderTokens(
  tokens: Token[] | undefined,
  keyPrefix: string,
): React.ReactNode[] {
  if (!tokens) return [];
  return tokens.map((token, index) =>
    renderToken(token, `${keyPrefix}-${index}`),
  );
}

/**
 * While text is streaming, close an unmatched trailing inline code span or
 * emphasis/strikethrough marker so partially received Markdown renders
 * progressively instead of flickering as literal punctuation. Fenced code
 * blocks are left alone because marked already treats an unclosed fence as a
 * code block through EOF.
 */
function repairStreamingMarkdown(source: string): string {
  if (!source) return source;
  let inFence = false;
  let fenceChar = "";
  let fenceLen = 0;
  const visibleLines: string[] = [];
  for (const line of source.split("\n")) {
    const fence = /^\s{0,3}(`{3,}|~{3,})/.exec(line);
    if (!inFence && fence) {
      inFence = true;
      fenceChar = fence[1][0];
      fenceLen = fence[1].length;
      continue;
    }
    if (inFence) {
      const close = /^\s{0,3}(`{3,}|~{3,})\s*$/.exec(line);
      if (close && close[1][0] === fenceChar && close[1].length >= fenceLen) {
        inFence = false;
      }
      continue;
    }
    visibleLines.push(line);
  }
  if (inFence) return source;

  const visible = visibleLines.join("\n");
  let index = 0;
  let unmatchedTicks = 0;
  const openDelimiters: string[] = [];
  while (index < visible.length) {
    if (visible[index] === "\\") {
      index += 2;
      continue;
    }
    if (visible[index] === "`") {
      let run = 1;
      while (visible[index + run] === "`") run += 1;
      const marker = "`".repeat(run);
      const closeIndex = visible.indexOf(marker, index + run);
      if (closeIndex === -1) {
        unmatchedTicks = run;
        break;
      }
      index = closeIndex + run;
      continue;
    }
    const pair = visible.slice(index, index + 2);
    if (pair === "**" || pair === "__" || pair === "~~") {
      if (openDelimiters.at(-1) === pair) {
        openDelimiters.pop();
      } else {
        openDelimiters.push(pair);
      }
      index += 2;
      continue;
    }
    index += 1;
  }

  const suffix =
    unmatchedTicks > 0
      ? "`".repeat(unmatchedTicks)
      : openDelimiters.reverse().join("");
  return suffix ? `${source}${suffix}` : source;
}

export interface MarkdownProps extends MarkdownLinkHandlers {
  children: string;
  streaming?: boolean;
  className?: string;
  compact?: boolean;
  codeBlocks?: MarkdownCodeBlockMode;
}

export const Markdown: React.FC<MarkdownProps> = React.memo(function Markdown({
  children,
  streaming = false,
  className,
  compact = false,
  codeBlocks = "card",
  onOpenPath,
  resolveSymbol,
}) {
  const rootClassName = [
    styles.markdown,
    compact ? styles.compact : null,
    className,
  ]
    .filter(Boolean)
    .join(" ");
  const handlers = useMemo(
    () => ({ onOpenPath, resolveSymbol }),
    [onOpenPath, resolveSymbol],
  );
  const tokens = useMemo(() => {
    const source = streaming ? repairStreamingMarkdown(children) : children;
    return lexer(source, { gfm: true });
  }, [children, streaming]);

  return (
    <MarkdownLinksContext.Provider value={handlers}>
      <MarkdownCodeBlocksContext.Provider value={codeBlocks}>
        <div className={rootClassName}>{renderTokens(tokens, "md")}</div>
      </MarkdownCodeBlocksContext.Provider>
    </MarkdownLinksContext.Provider>
  );
});
