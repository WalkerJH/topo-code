import React, { createContext, useCallback, useContext, useMemo, useState } from "react";
import { Streamdown, type Components } from "streamdown";
import { languageFromPath, renderHighlightedCode } from "./syntaxHighlight";
import styles from "./Markdown.module.css";

const InPreContext = createContext(false);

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
  const [copied, setCopied] = useState(false);

  const handleCopy = useCallback(() => {
    if (!navigator.clipboard) return;
    navigator.clipboard.writeText(code).then(() => {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    }).catch(() => {});
  }, [code]);

  const lines = useMemo(() => {
    const trimmed = code.endsWith("\n") ? code.slice(0, -1) : code;
    return trimmed.split("\n");
  }, [code]);

  return (
    <div className={styles.codeBlock}>
      <div className={styles.codeHeader}>
        <span className={styles.codeLang}>{rawLanguage || "text"}</span>
        <button
          type="button"
          className={styles.copyBtn}
          onClick={handleCopy}
          title="Copy code"
        >
          {copied ? "Copied" : "Copy"}
        </button>
      </div>
      <pre className={styles.codePre}>
        <code>
          {lines.map((line, idx) => (
            <span key={idx} className={styles.codeLine}>
              {renderHighlightedCode(line, language, undefined, undefined)}
            </span>
          ))}
        </code>
      </pre>
    </div>
  );
}

const markdownComponents: Components = {
  pre({ children }) {
    return <InPreContext.Provider value={true}>{children}</InPreContext.Provider>;
  },
  code({ className, children }) {
    const inPre = useContext(InPreContext);
    if (!inPre) {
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

export interface MarkdownProps {
  children: string;
  streaming?: boolean;
  className?: string;
}

export const Markdown: React.FC<MarkdownProps> = React.memo(function Markdown({
  children,
  streaming = false,
  className,
}) {
  const rootClassName = className
    ? `${styles.markdown} ${className}`
    : styles.markdown;

  return (
    <Streamdown
      className={rootClassName}
      mode={streaming ? "streaming" : "static"}
      isAnimating={streaming}
      controls={false}
      components={markdownComponents}
    >
      {children}
    </Streamdown>
  );
});
