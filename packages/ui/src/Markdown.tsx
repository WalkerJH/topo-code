import React, { createContext, useContext, useMemo } from "react";
import { type Components, Streamdown } from "streamdown";
import styles from "./Markdown.module.css";
import { CodeBlock } from "./primitives/CodeBlock";
import { languageFromPath, renderHighlightedCode } from "./syntaxHighlight";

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
};

const markdownComponents: Components = {
  pre({ children }) {
    return (
      <InPreContext.Provider value={true}>{children}</InPreContext.Provider>
    );
  },
  code: MarkdownCode,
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
