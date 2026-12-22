import {
  autocompletion,
  closeBrackets,
  closeBracketsKeymap,
  completionKeymap,
} from "@codemirror/autocomplete";
import {
  defaultKeymap,
  history,
  historyKeymap,
  indentWithTab,
} from "@codemirror/commands";
import { cpp } from "@codemirror/lang-cpp";
import { css } from "@codemirror/lang-css";
import { go } from "@codemirror/lang-go";
import { html } from "@codemirror/lang-html";
import { java } from "@codemirror/lang-java";
import { javascript } from "@codemirror/lang-javascript";
import { json } from "@codemirror/lang-json";
import { markdown } from "@codemirror/lang-markdown";
import { python } from "@codemirror/lang-python";
import { rust } from "@codemirror/lang-rust";
import {
  bracketMatching,
  HighlightStyle,
  indentOnInput,
  syntaxHighlighting,
} from "@codemirror/language";
import { highlightSelectionMatches, searchKeymap } from "@codemirror/search";
import {
  Compartment,
  EditorSelection,
  EditorState,
  type Extension,
  RangeSetBuilder,
  StateEffect,
  StateField,
} from "@codemirror/state";
import {
  crosshairCursor,
  Decoration,
  type DecorationSet,
  drawSelection,
  dropCursor,
  EditorView,
  GutterMarker,
  gutter,
  highlightActiveLine,
  highlightActiveLineGutter,
  highlightSpecialChars,
  hoverTooltip,
  keymap,
  lineNumbers,
  rectangularSelection,
} from "@codemirror/view";
import { tags as t } from "@lezer/highlight";
import type React from "react";
import { useEffect, useRef } from "react";
import styles from "./CodeWorkspace.module.css";

export interface ChangedLines {
  added: Set<number>;
  removed: Set<number>;
}

export interface RevealLineRequest {
  line: number;
  endLine?: number;
  column?: number;
  seq: number;
}

type CursorPosition = {
  line: number;
  column: number;
};

interface CodeMirrorEditorProps {
  file: string;
  initialContent: string;
  readOnly: boolean;
  changedLines: ChangedLines;
  initialState?: EditorState;
  initialScrollTop?: number;
  reveal?: RevealLineRequest | null;
  onPersistState: (file: string, state: EditorState, scrollTop: number) => void;
  onChange: (text: string) => void;
  onCursorChange?: (position: CursorPosition) => void;
  onSaveShortcut: () => void;
  onGoToDefinition: (line: number, column: number) => void;
  onFindReferences: (line: number, column: number) => void;
  fetchHover?: (line: number, column: number) => Promise<string | null>;
}

const setChangedLines = StateEffect.define<ChangedLines>();
const editableCompartment = new Compartment();

const changedLinesField = StateField.define<ChangedLines>({
  create: () => ({ added: new Set(), removed: new Set() }),
  update(value, tr) {
    let next = value;
    for (const effect of tr.effects) {
      if (effect.is(setChangedLines)) {
        next = effect.value;
      }
    }
    return next;
  },
});

function buildLineDecorations(state: EditorState): DecorationSet {
  const lines = state.field(changedLinesField);
  if (lines.added.size === 0 && lines.removed.size === 0) {
    return Decoration.none;
  }
  const builder = new RangeSetBuilder<Decoration>();
  const total = state.doc.lines;
  for (let n = 1; n <= total; n += 1) {
    if (lines.added.has(n) || lines.removed.has(n)) {
      const line = state.doc.line(n);
      const cls = lines.added.has(n)
        ? "cm-changed-added"
        : "cm-changed-removed";
      builder.add(line.from, line.from, Decoration.line({ class: cls }));
    }
  }
  return builder.finish();
}

const changedLineDecorationField = StateField.define<DecorationSet>({
  create: (state) => buildLineDecorations(state),
  update(value, tr) {
    const changed = tr.effects.some((effect) => effect.is(setChangedLines));
    if (!changed && !tr.docChanged) return value;
    return buildLineDecorations(tr.state);
  },
  provide: (field) => EditorView.decorations.from(field),
});

class ChangedGutterMarker extends GutterMarker {
  kind: "added" | "removed";
  elementClass: string;
  constructor(kind: "added" | "removed") {
    super();
    this.kind = kind;
    this.elementClass =
      kind === "added" ? "cm-gutter-added" : "cm-gutter-removed";
  }
}

const addedMarker = new ChangedGutterMarker("added");
const removedMarker = new ChangedGutterMarker("removed");

const changedGutter = gutter({
  class: "cm-changed-gutter",
  lineMarker(view, line) {
    const lines = view.state.field(changedLinesField);
    const lineNo = view.state.doc.lineAt(line.from).number;
    if (lines.added.has(lineNo)) return addedMarker;
    if (lines.removed.has(lineNo)) return removedMarker;
    return null;
  },
  lineMarkerChange: (update) =>
    update.docChanged ||
    update.state.field(changedLinesField) !==
      update.startState.field(changedLinesField),
});

const codeHighlightStyle = HighlightStyle.define([
  {
    tag: [
      t.keyword,
      t.controlKeyword,
      t.operatorKeyword,
      t.modifier,
      t.self,
      t.null,
      t.atom,
      t.bool,
    ],
    color: "var(--syntax-keyword)",
  },
  {
    tag: [t.string, t.special(t.string), t.regexp, t.character],
    color: "var(--syntax-string)",
  },
  {
    tag: [t.number, t.integer, t.float],
    color: "var(--syntax-number)",
  },
  {
    tag: [t.function(t.variableName), t.function(t.propertyName)],
    color: "var(--syntax-function)",
  },
  {
    tag: [t.typeName, t.className, t.namespace, t.definition(t.typeName)],
    color: "var(--syntax-type)",
  },
  {
    tag: [t.tagName, t.angleBracket],
    color: "var(--syntax-tag)",
  },
  {
    tag: [t.meta, t.annotation, t.processingInstruction],
    color: "var(--syntax-meta)",
  },
  {
    tag: [t.comment, t.lineComment, t.blockComment],
    color: "var(--muted)",
    fontStyle: "italic",
  },
  {
    tag: [t.variableName, t.propertyName, t.attributeName],
    color: "var(--text-soft)",
  },
  {
    tag: t.operator,
    color: "var(--muted)",
  },
]);

const editorTheme = EditorView.theme({
  "&": {
    height: "100%",
    backgroundColor: "var(--bg-code)",
    color: "var(--text)",
    fontSize: "var(--text-sm)",
  },
  ".cm-scroller": {
    fontFamily: "var(--font-mono)",
    lineHeight: "1.55",
    overflow: "auto",
  },
  ".cm-content": {
    caretColor: "var(--text-strong)",
    padding: "8px 0",
  },
  ".cm-cursor, .cm-dropCursor": {
    borderLeftColor: "var(--text-strong)",
  },
  "&.cm-focused": {
    outline: "none",
  },
  "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection":
    {
      backgroundColor: "var(--selection-bg) !important",
    },
  ".cm-gutters": {
    backgroundColor: "var(--surface-panel)",
    color: "var(--muted)",
    borderRight: "1px solid var(--border-subtle)",
  },
  ".cm-lineNumbers .cm-gutterElement": {
    padding: "0 10px 0 8px",
    minWidth: "32px",
    textAlign: "right",
  },
  ".cm-changed-gutter": {
    width: "5px",
    padding: "0",
  },
  ".cm-changed-gutter .cm-gutterElement": {
    width: "5px",
    padding: "0",
  },
  ".cm-gutter-added": {
    backgroundColor: "var(--diff-line-add-gutter)",
  },
  ".cm-gutter-removed": {
    backgroundColor: "var(--diff-line-del-gutter)",
  },
  ".cm-activeLine": {
    backgroundColor: "var(--bg-hover)",
  },
  ".cm-activeLineGutter": {
    backgroundColor: "var(--surface-housing)",
    color: "var(--text)",
  },
  ".cm-line.cm-changed-added": {
    backgroundColor: "var(--diff-line-add-bg)",
  },
  ".cm-line.cm-changed-removed": {
    backgroundColor: "var(--diff-line-del-bg)",
  },
  ".cm-matchingBracket": {
    backgroundColor: "var(--accent-bg)",
    outline: "1px solid var(--accent-border)",
  },
  ".cm-searchMatch": {
    backgroundColor: "var(--amber-bg)",
    outline: "1px solid var(--amber-border)",
  },
  ".cm-tooltip": {
    backgroundColor: "var(--task-surface)",
    border: "1px solid var(--task-border)",
    borderRadius: "var(--radius-md)",
    boxShadow: "var(--shadow-popover)",
    color: "var(--text)",
    maxWidth: "520px",
  },
  ".cm-tooltip-section": {
    padding: "0",
  },
});

function languageExtension(file: string): Extension {
  const dot = file.lastIndexOf(".");
  const ext = dot >= 0 ? file.slice(dot + 1).toLowerCase() : "";
  switch (ext) {
    case "ts":
    case "mts":
    case "cts":
      return javascript({ typescript: true });
    case "tsx":
      return javascript({ typescript: true, jsx: true });
    case "js":
    case "mjs":
    case "cjs":
      return javascript();
    case "jsx":
      return javascript({ jsx: true });
    case "rs":
      return rust();
    case "go":
      return go();
    case "json":
    case "jsonc":
      return json();
    case "css":
    case "scss":
    case "less":
      return css();
    case "html":
    case "htm":
    case "xml":
    case "svg":
      return html();
    case "md":
    case "markdown":
      return markdown();
    case "py":
      return python();
    case "java":
      return java();
    case "c":
    case "h":
    case "cpp":
    case "cc":
    case "cxx":
    case "hpp":
    case "hh":
      return cpp();
    default:
      return [];
  }
}

interface EditorCallbacks {
  onSaveShortcut: () => void;
  onGoToDefinition: (line: number, column: number) => void;
  onFindReferences: (line: number, column: number) => void;
  fetchHover: (line: number, column: number) => Promise<string | null>;
  onChange: (text: string) => void;
  onCursorChange: (position: CursorPosition) => void;
}

// EditorState extensions keep references to these callbacks across tab switches, so route
// through a single live bridge that the mounted CodeMirrorEditor refreshes each render.
const editorBridge: EditorCallbacks = {
  onSaveShortcut: () => {},
  onGoToDefinition: () => {},
  onFindReferences: () => {},
  fetchHover: () => Promise.resolve(null),
  onChange: () => {},
  onCursorChange: () => {},
};

function buildEditorState(
  file: string,
  initialContent: string,
  readOnly: boolean,
  changedLines: ChangedLines,
): EditorState {
  const cursorAt = (view: EditorView): CursorPosition => {
    const head = view.state.selection.main.head;
    const line = view.state.doc.lineAt(head);
    return { line: line.number, column: head - line.from };
  };
  const hoverExtension = hoverTooltip(
    async (view, pos) => {
      const line = view.state.doc.lineAt(pos);
      const column = pos - line.from;
      try {
        const text = await editorBridge.fetchHover(line.number, column);
        if (!text) return null;
        return {
          pos: line.from,
          end: line.to,
          above: true,
          create() {
            const dom = document.createElement("div");
            dom.className = styles.hoverTooltip;
            dom.textContent = text;
            return { dom };
          },
        };
      } catch {
        return null;
      }
    },
    { hoverTime: 350 },
  );
  return EditorState.create({
    doc: initialContent,
    extensions: [
      lineNumbers(),
      highlightActiveLineGutter(),
      highlightSpecialChars(),
      history(),
      drawSelection(),
      dropCursor(),
      EditorState.allowMultipleSelections.of(true),
      indentOnInput(),
      bracketMatching(),
      closeBrackets(),
      autocompletion(),
      rectangularSelection(),
      crosshairCursor(),
      highlightActiveLine(),
      highlightSelectionMatches(),
      changedLinesField.init(() => changedLines),
      changedLineDecorationField,
      changedGutter,
      syntaxHighlighting(codeHighlightStyle),
      languageExtension(file),
      editorTheme,
      editableCompartment.of([
        EditorView.editable.of(!readOnly),
        EditorState.readOnly.of(readOnly),
      ]),
      hoverExtension,
      keymap.of([
        {
          key: "Mod-s",
          preventDefault: true,
          run: () => {
            editorBridge.onSaveShortcut();
            return true;
          },
        },
        {
          key: "F12",
          preventDefault: true,
          run: (view) => {
            const cursor = cursorAt(view);
            editorBridge.onGoToDefinition(cursor.line, cursor.column);
            return true;
          },
        },
        {
          key: "Shift-F12",
          preventDefault: true,
          run: (view) => {
            const cursor = cursorAt(view);
            editorBridge.onFindReferences(cursor.line, cursor.column);
            return true;
          },
        },
        ...closeBracketsKeymap,
        ...defaultKeymap,
        ...searchKeymap,
        ...historyKeymap,
        ...completionKeymap,
        indentWithTab,
      ]),
      EditorView.domEventHandlers({
        mousedown(event, view) {
          if (!(event.ctrlKey || event.metaKey) || event.button !== 0) {
            return false;
          }
          const pos = view.posAtCoords({ x: event.clientX, y: event.clientY });
          if (pos === null) return false;
          const line = view.state.doc.lineAt(pos);
          event.preventDefault();
          editorBridge.onGoToDefinition(line.number, pos - line.from);
          return true;
        },
      }),
      EditorView.updateListener.of((update) => {
        if (update.docChanged) {
          editorBridge.onChange(update.state.doc.toString());
        }
        if (update.selectionSet || update.docChanged) {
          const head = update.state.selection.main.head;
          const line = update.state.doc.lineAt(head);
          editorBridge.onCursorChange({
            line: line.number,
            column: head - line.from,
          });
        }
      }),
    ],
  });
}

export const CodeMirrorEditor: React.FC<CodeMirrorEditorProps> = (props) => {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const viewRef = useRef<EditorView | null>(null);
  const propsRef = useRef(props);
  propsRef.current = props;
  editorBridge.onSaveShortcut = () => propsRef.current.onSaveShortcut();
  editorBridge.onGoToDefinition = (line, column) =>
    propsRef.current.onGoToDefinition(line, column);
  editorBridge.onFindReferences = (line, column) =>
    propsRef.current.onFindReferences(line, column);
  editorBridge.fetchHover = (line, column) =>
    propsRef.current.fetchHover?.(line, column) ?? Promise.resolve(null);
  editorBridge.onChange = (text) => propsRef.current.onChange(text);
  editorBridge.onCursorChange = (position) =>
    propsRef.current.onCursorChange?.(position);
  const lastRevealSeqRef = useRef<number | null>(null);

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;
    const current = propsRef.current;
    const state =
      current.initialState ??
      buildEditorState(
        current.file,
        current.initialContent,
        current.readOnly,
        current.changedLines,
      );
    const view = new EditorView({ state, parent: host });
    viewRef.current = view;
    if (current.initialScrollTop) {
      view.scrollDOM.scrollTop = current.initialScrollTop;
    }
    if (current.initialState !== undefined) {
      view.dispatch({
        effects: [
          setChangedLines.of(current.changedLines),
          editableCompartment.reconfigure([
            EditorView.editable.of(!current.readOnly),
            EditorState.readOnly.of(current.readOnly),
          ]),
        ],
      });
    }
    return () => {
      const latest = propsRef.current;
      latest.onPersistState(latest.file, view.state, view.scrollDOM.scrollTop);
      view.destroy();
      viewRef.current = null;
    };
  }, []);

  useEffect(() => {
    const view = viewRef.current;
    if (!view) return;
    view.dispatch({ effects: setChangedLines.of(props.changedLines) });
  }, [props.changedLines]);

  useEffect(() => {
    const view = viewRef.current;
    if (!view) return;
    view.dispatch({
      effects: editableCompartment.reconfigure([
        EditorView.editable.of(!props.readOnly),
        EditorState.readOnly.of(props.readOnly),
      ]),
    });
  }, [props.readOnly]);

  useEffect(() => {
    const view = viewRef.current;
    const reveal = props.reveal;
    if (!view || !reveal) return;
    if (lastRevealSeqRef.current === reveal.seq) return;
    lastRevealSeqRef.current = reveal.seq;
    const totalLines = view.state.doc.lines;
    const lineNo = Math.max(1, Math.min(totalLines, reveal.line));
    const line = view.state.doc.line(lineNo);
    const column = Math.max(0, Math.min(line.length, reveal.column ?? 0));
    const anchor = line.from + column;
    const endLineNo =
      reveal.endLine !== undefined
        ? Math.max(lineNo, Math.min(totalLines, reveal.endLine))
        : lineNo;
    const end = view.state.doc.line(endLineNo).to;
    const selection = EditorSelection.range(anchor, end);
    view.dispatch({
      selection,
      effects: EditorView.scrollIntoView(anchor, {
        y: "center",
        x: "nearest",
      }),
    });
    view.focus();
  }, [props.reveal]);

  return <div ref={hostRef} className={styles.editorHost} />;
};
