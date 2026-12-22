import React, { createContext, useContext, useMemo } from "react";
import { type Components, Streamdown } from "streamdown";
import styles from "./Markdown.module.css";
import { CodeBlock } from "./primitives/CodeBlock";
import { languageFromPath, renderHighlightedCode } from "./syntaxHighlight";

const InPreContext = createContext(false);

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

const MarkdownLinksContext = createContext<MarkdownLinkHandlers>({});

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
}: {
  as: "p" | "li" | "blockquote" | "td" | "th" | "strong" | "em";
  children?: React.ReactNode;
}) {
  const { onOpenPath } = useContext(MarkdownLinksContext);
  if (!onOpenPath) return <Tag>{children}</Tag>;
  return <Tag>{linkifyChildren(children, "md", onOpenPath)}</Tag>;
}

function extractText(node: React.ReactNode): string {
  if (typeof node === "string") return node;
  if (typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(extractText).join("");
  if (React.isValidElement<{ children?: React.ReactNode }>(node)) {
    return extractText(node.props.children);
  }
  return "";
}

function resolveLanguage(className?: string): string | undefined {
  if (!className) return undefined;
  const match = /language-([^\s]+)/.exec(className);
  if (!match) return undefined;
  const raw = match[1].toLowerCase();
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
  const lines = useMemo(() => {
    const trimmed = code.endsWith("\n") ? code.slice(0, -1) : code;
    let offset = 0;
    return trimmed.split("\n").map((text) => {
      const lineKey = `${offset}-${text.length}`;
      offset += text.length + 1;
      return { key: lineKey, text };
    });
  }, [code]);

  return (
    <CodeBlock
      framed
      header={rawLanguage || "text"}
      copyText={code}
      className={styles.codeBlock}
      preClassName={styles.codePre}
    >
      <code>
        {lines.map((line) => (
          <span key={line.key} className={styles.codeLine}>
            {renderHighlightedCode(line.text, language, undefined, undefined)}
          </span>
        ))}
      </code>
    </CodeBlock>
  );
}

const MarkdownCode: NonNullable<Components["code"]> = ({
  className,
  children,
}) => {
  const inPre = useContext(InPreContext);
  const { onOpenPath, resolveSymbol } = useContext(MarkdownLinksContext);
  if (!inPre) {
    const text = extractText(children);
    if (onOpenPath) {
      const refMatch = FULL_PATH_REF_RE.exec(text);
      if (refMatch) {
        const line = Number.parseInt(refMatch[2], 10);
        const endLine = refMatch[3]
          ? Number.parseInt(refMatch[3], 10)
          : undefined;
        return (
          <PathLink file={refMatch[1]} line={line} endLine={endLine}>
            <code className={styles.inlineCode}>{children}</code>
          </PathLink>
        );
      }
      const pathMatch = FULL_PATH_ONLY_RE.exec(text);
      if (pathMatch && isKnownPathOnly(pathMatch[1])) {
        return (
          <PathLink file={pathMatch[1]}>
            <code className={styles.inlineCode}>{children}</code>
          </PathLink>
        );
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
            <code className={styles.inlineCode}>{children}</code>
          </PathLink>
        );
      }
    }
    return <code className={styles.inlineCode}>{children}</code>;
  }
  const match = /language-([^\s]+)/.exec(className ?? "");
  const rawLanguage = match?.[1]?.toLowerCase();
  const language = resolveLanguage(className);
  const code = extractText(children);
  return (
    <FencedCodeBlock
      code={code}
      language={language}
      rawLanguage={rawLanguage}
    />
  );
};

const markdownComponents: Components = {
  pre({ children }) {
    return (
      <InPreContext.Provider value={true}>{children}</InPreContext.Provider>
    );
  },
  code: MarkdownCode,
  p({ children }) {
    return <LinkifiedTag as="p">{children}</LinkifiedTag>;
  },
  li({ children }) {
    return <LinkifiedTag as="li">{children}</LinkifiedTag>;
  },
  blockquote({ children }) {
    return <LinkifiedTag as="blockquote">{children}</LinkifiedTag>;
  },
  td({ children }) {
    return <LinkifiedTag as="td">{children}</LinkifiedTag>;
  },
  th({ children }) {
    return <LinkifiedTag as="th">{children}</LinkifiedTag>;
  },
  strong({ children }) {
    return <LinkifiedTag as="strong">{children}</LinkifiedTag>;
  },
  em({ children }) {
    return <LinkifiedTag as="em">{children}</LinkifiedTag>;
  },
  a({ href, children, ...rest }) {
    return (
      <a href={href} target="_blank" rel="noopener noreferrer" {...rest}>
        {children}
      </a>
    );
  },
  table({ children }) {
    return (
      <div className={styles.tableWrap}>
        <table>{children}</table>
      </div>
    );
  },
};

export interface MarkdownProps extends MarkdownLinkHandlers {
  children: string;
  streaming?: boolean;
  className?: string;
}

export const Markdown: React.FC<MarkdownProps> = React.memo(function Markdown({
  children,
  streaming = false,
  className,
  onOpenPath,
  resolveSymbol,
}) {
  const rootClassName = className
    ? `${styles.markdown} ${className}`
    : styles.markdown;
  const handlers = useMemo(
    () => ({ onOpenPath, resolveSymbol }),
    [onOpenPath, resolveSymbol],
  );

  return (
    <MarkdownLinksContext.Provider value={handlers}>
      <Streamdown
        className={rootClassName}
        mode={streaming ? "streaming" : "static"}
        isAnimating={streaming}
        controls={false}
        components={markdownComponents}
      >
        {children}
      </Streamdown>
    </MarkdownLinksContext.Provider>
  );
});
