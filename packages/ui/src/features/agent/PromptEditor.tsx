import {
  defaultKeymap,
  history,
  historyKeymap,
  insertNewlineAndIndent,
} from "@codemirror/commands";
import { markdown } from "@codemirror/lang-markdown";
import { HighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { Compartment, EditorState, Prec } from "@codemirror/state";
import {
  placeholder as cmPlaceholder,
  drawSelection,
  dropCursor,
  EditorView,
  highlightSpecialChars,
  keymap,
} from "@codemirror/view";
import { tags as t } from "@lezer/highlight";
import type React from "react";
import { useEffect, useRef } from "react";

export interface PromptEditorProps {
  value: string;
  onChange: (value: string) => void;
  onSubmit: () => void;
  placeholder?: string;
  disabled?: boolean;
  compact?: boolean;
  ariaLabel?: string;
  className?: string;
}

const promptHighlightStyle = HighlightStyle.define([
  {
    tag: [t.monospace, t.processingInstruction],
    fontFamily: "var(--font-mono)",
    color: "var(--syntax-string)",
  },
  {
    tag: [t.strong],
    fontWeight: "600",
    color: "var(--text)",
  },
  {
    tag: [t.emphasis],
    fontStyle: "italic",
    color: "var(--text-soft)",
  },
  {
    tag: [t.heading],
    fontWeight: "600",
    color: "var(--text)",
  },
  {
    tag: [t.link, t.url],
    color: "var(--accent)",
  },
  {
    tag: [t.quote],
    color: "var(--muted)",
  },
  {
    tag: [t.meta, t.punctuation],
    color: "var(--muted)",
  },
]);

const promptTheme = EditorView.theme({
  "&": {
    backgroundColor: "transparent",
    color: "var(--text)",
    fontSize: "var(--text-lg)",
    width: "100%",
  },
  "&.cm-focused": {
    outline: "none",
  },
  ".cm-scroller": {
    fontFamily: "var(--font-sans)",
    lineHeight: "1.45",
    overflowX: "hidden",
    overflowY: "auto",
    maxHeight: "200px",
  },
  ".cm-content": {
    caretColor: "var(--text)",
    padding: "2px 0",
    minHeight: "24px",
  },
  ".cm-line": {
    padding: "0 2px",
  },
  ".cm-cursor, .cm-dropCursor": {
    borderLeftColor: "var(--text)",
    borderLeftWidth: "1.5px",
  },
  "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection":
    {
      backgroundColor: "var(--selection-bg) !important",
    },
  ".cm-placeholder": {
    color: "var(--muted)",
  },
});

const compactTheme = EditorView.theme({
  "&": {
    fontSize: "var(--text-med)",
  },
  ".cm-scroller": {
    maxHeight: "140px",
  },
});

const disabledTheme = EditorView.theme({
  "&": {
    color: "var(--text-disabled)",
    cursor: "not-allowed",
  },
  ".cm-placeholder": {
    color: "var(--text-disabled)",
  },
});

export const PromptEditor: React.FC<PromptEditorProps> = ({
  value,
  onChange,
  onSubmit,
  placeholder = "",
  disabled = false,
  compact = false,
  ariaLabel = "Task prompt",
  className,
}) => {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const viewRef = useRef<EditorView | null>(null);

  const onChangeRef = useRef(onChange);
  const onSubmitRef = useRef(onSubmit);
  const disabledRef = useRef(disabled);
  onChangeRef.current = onChange;
  onSubmitRef.current = onSubmit;
  disabledRef.current = disabled;

  const placeholderCompartmentRef = useRef(new Compartment());
  const editableCompartmentRef = useRef(new Compartment());
  const compactCompartmentRef = useRef(new Compartment());
  const initialPropsRef = useRef({
    value,
    placeholder,
    disabled,
    compact,
    ariaLabel,
  });

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;

    const initial = initialPropsRef.current;
    const placeholderCompartment = placeholderCompartmentRef.current;
    const editableCompartment = editableCompartmentRef.current;
    const compactCompartment = compactCompartmentRef.current;

    const submitKeymap = Prec.highest(
      keymap.of([
        {
          key: "Enter",
          run: () => {
            if (!disabledRef.current) {
              onSubmitRef.current();
            }
            return true;
          },
        },
        {
          key: "Shift-Enter",
          run: insertNewlineAndIndent,
        },
      ]),
    );

    const state = EditorState.create({
      doc: initial.value,
      extensions: [
        highlightSpecialChars(),
        history(),
        drawSelection(),
        dropCursor(),
        EditorView.lineWrapping,
        markdown(),
        syntaxHighlighting(promptHighlightStyle),
        promptTheme,
        compactCompartment.of(initial.compact ? compactTheme : []),
        placeholderCompartment.of(cmPlaceholder(initial.placeholder)),
        editableCompartment.of([
          EditorView.editable.of(!initial.disabled),
          EditorState.readOnly.of(initial.disabled),
          initial.disabled ? disabledTheme : [],
        ]),
        submitKeymap,
        keymap.of([...historyKeymap, ...defaultKeymap]),
        EditorView.contentAttributes.of({
          "aria-label": initial.ariaLabel,
          role: "textbox",
          "aria-multiline": "true",
        }),
        EditorView.updateListener.of((update) => {
          if (update.docChanged) {
            onChangeRef.current(update.state.doc.toString());
          }
        }),
      ],
    });

    const view = new EditorView({ state, parent: host });
    viewRef.current = view;

    return () => {
      view.destroy();
      viewRef.current = null;
    };
  }, []);

  useEffect(() => {
    const view = viewRef.current;
    if (!view) return;
    const current = view.state.doc.toString();
    if (current !== value) {
      view.dispatch({
        changes: { from: 0, to: current.length, insert: value },
      });
    }
  }, [value]);

  useEffect(() => {
    const view = viewRef.current;
    if (!view) return;
    view.dispatch({
      effects: placeholderCompartmentRef.current.reconfigure(
        cmPlaceholder(placeholder),
      ),
    });
  }, [placeholder]);

  useEffect(() => {
    const view = viewRef.current;
    if (!view) return;
    view.dispatch({
      effects: editableCompartmentRef.current.reconfigure([
        EditorView.editable.of(!disabled),
        EditorState.readOnly.of(disabled),
        disabled ? disabledTheme : [],
      ]),
    });
  }, [disabled]);

  useEffect(() => {
    const view = viewRef.current;
    if (!view) return;
    view.dispatch({
      effects: compactCompartmentRef.current.reconfigure(
        compact ? compactTheme : [],
      ),
    });
  }, [compact]);

  return (
    <div
      ref={hostRef}
      className={className}
      data-disabled={disabled ? "true" : undefined}
    />
  );
};
