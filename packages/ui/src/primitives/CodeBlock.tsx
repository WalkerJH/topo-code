import type React from "react";
import { useCallback, useState } from "react";
import styles from "./CodeBlock.module.css";

export interface CodeBlockProps
  extends Omit<React.ComponentPropsWithoutRef<"pre">, "children"> {
  children?: React.ReactNode;
  code?: string;
  header?: React.ReactNode;
  copyText?: string;
  framed?: boolean;
  preClassName?: string;
}

export const CodeBlock: React.FC<CodeBlockProps> = ({
  children,
  code,
  header,
  copyText,
  framed = false,
  className,
  preClassName,
  ...rest
}) => {
  const [copied, setCopied] = useState(false);

  const handleCopy = useCallback(() => {
    if (!navigator.clipboard || copyText === undefined) return;
    navigator.clipboard
      .writeText(copyText)
      .then(() => {
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1600);
      })
      .catch(() => {});
  }, [copyText]);

  const blockClasses = [
    styles.block,
    framed ? styles.framed : undefined,
    className,
  ]
    .filter(Boolean)
    .join(" ");
  const preClasses = [styles.pre, preClassName].filter(Boolean).join(" ");
  const showHeader = header !== undefined || copyText !== undefined;

  return (
    <div className={blockClasses}>
      {showHeader && (
        <div className={styles.header}>
          <span className={styles.headerLabel}>{header}</span>
          {copyText !== undefined && (
            <button
              type="button"
              className={styles.copyBtn}
              onClick={handleCopy}
              title="Copy code"
            >
              {copied ? "Copied" : "Copy"}
            </button>
          )}
        </div>
      )}
      <pre className={preClasses} {...rest}>
        {children ?? code}
      </pre>
    </div>
  );
};
