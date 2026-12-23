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
  RangeSet,
  RangeSetBuilder,
  StateEffect,
  StateField,
} from "@codemirror/state";
import {
  crosshairCursor,
  drawSelection,
  dropCursor,
  EditorView,
  GutterMarker,
  highlightActiveLine,
  highlightActiveLineGutter,
  highlightSpecialChars,
  hoverTooltip,
  keymap,
  lineNumberMarkers,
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

class ChangedLineNumberMarker extends GutterMarker {
  elementClass: string;
  constructor(elementClass: string) {
    super();
    this.elementClass = elementClass;
  }
}

const lineNumberMarkerCache = new Map<string, ChangedLineNumberMarker>();

function getLineNumberMarker(
  added: boolean,
  removedBefore: boolean,
  removedAfter: boolean,
): ChangedLineNumberMarker {
  const classes: string[] = [];
  if (added) classes.push("cm-line-number-added");
  if (removedBefore) classes.push("cm-line-number-removed-before");
  if (removedAfter) classes.push("cm-line-number-removed-after");
  const key = classes.join(" ");
  let marker = lineNumberMarkerCache.get(key);
  if (!marker) {
    marker = new ChangedLineNumberMarker(key);
    lineNumberMarkerCache.set(key, marker);
  }
  return marker;
}

function buildLineNumberMarkers(state: EditorState): RangeSet<GutterMarker> {
  const lines = state.field(changedLinesField);
  if (lines.added.size === 0 && lines.removed.size === 0) {
    return RangeSet.empty;
  }
  const builder = new RangeSetBuilder<GutterMarker>();
  const total = state.doc.lines;
  let hasRemovedAfterEnd = false;
  for (const n of lines.removed) {
    if (n > total) {
      hasRemovedAfterEnd = true;
      break;
    }
  }
  for (let n = 1; n <= total; n += 1) {
    const added = lines.added.has(n);
    const removedBefore = lines.removed.has(n);
    const removedAfter = n === total && hasRemovedAfterEnd;
    if (added || removedBefore || removedAfter) {
      const line = state.doc.line(n);
      builder.add(
        line.from,
        line.from,
        getLineNumberMarker(added, removedBefore, removedAfter),
      );
    }
  }
  return builder.finish();
}

const changedLineNumberMarkersField = StateField.define<RangeSet<GutterMarker>>(
  {
    create: (state) => buildLineNumberMarkers(state),
    update(value, tr) {
      const changed = tr.effects.some((effect) => effect.is(setChangedLines));
      if (!changed && !tr.docChanged) return value;
      return buildLineNumberMarkers(tr.state);
    },
    provide: (field) => lineNumberMarkers.from(field),
  },
);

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
    fontSize: "var(--text-med)",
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
    position: "relative",
    padding: "0 10px 0 8px",
    minWidth: "32px",
    textAlign: "right",
  },
  ".cm-lineNumbers .cm-gutterElement.cm-line-number-added": {
    backgroundColor: "var(--diff-line-add-bg)",
    boxShadow: "inset 2px 0 0 var(--diff-line-add-gutter)",
    color: "var(--diff-line-add-sign)",
  },
  ".cm-lineNumbers .cm-gutterElement.cm-line-number-removed-before::before": {
    content: '""',
    position: "absolute",
    top: "-1px",
    left: "0",
    right: "0",
    height: "2px",
    backgroundColor: "var(--diff-line-del-gutter)",
    pointerEvents: "none",
    zIndex: "1",
  },
  ".cm-lineNumbers .cm-gutterElement.cm-line-number-removed-after::after": {
    content: '""',
    position: "absolute",
    bottom: "-1px",
    left: "0",
    right: "0",
    height: "2px",
    backgroundColor: "var(--diff-line-del-gutter)",
    pointerEvents: "none",
    zIndex: "1",
  },
  ".cm-activeLine": {
    backgroundColor: "var(--bg-hover)",
  },
  ".cm-activeLineGutter": {
    backgroundColor: "var(--surface-housing)",
    color: "var(--text)",
  },
  ".cm-matchingBracket": {
    backgroundColor: "var(--accent-bg)",
    outline: "1px solid var(--accent-border)",
  },
  ".cm-selectionMatch": {
    backgroundColor: "var(--accent-bg)",
    borderRadius: "2px",
  },
  ".cm-selectionMatch-main": {
    backgroundColor: "var(--accent-bg-faint)",
  },
  ".cm-searchMatch": {
    backgroundColor: "var(--accent-bg)",
    outline: "1px solid var(--accent-border)",
  },
  ".cm-searchMatch.cm-searchMatch-selected": {
    backgroundColor: "var(--accent-bg)",
    outline: "1px solid var(--accent)",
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

function tagVisibleCodeLines(view: EditorView, file: string): void {
  const elements = view.contentDOM.querySelectorAll<HTMLElement>(".cm-line");
  for (const element of elements) {
    try {
      const pos = view.posAtDOM(element, 0);
      const line = view.state.doc.lineAt(pos);
      const lineLabel = String(line.number);
      if (element.dataset.taskLine !== lineLabel) {
        element.dataset.taskLine = lineLabel;
      }
      if (element.dataset.taskFile !== file) {
        element.dataset.taskFile = file;
      }
    } catch {
      // Ignore transient DOM nodes that are being recycled by CodeMirror.
    }
  }
}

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
      changedLineNumberMarkersField,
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
        if (
          update.docChanged ||
          update.viewportChanged ||
          update.geometryChanged ||
          update.selectionSet
        ) {
          tagVisibleCodeLines(update.view, file);
        }
      }),
    ],
  });
}

function applyReveal(view: EditorView, reveal: RevealLineRequest): void {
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
    view.dom.dataset.taskFile = current.file;
    view.contentDOM.dataset.taskFile = current.file;
    tagVisibleCodeLines(view, current.file);
    let tagRaf = 0;
    const onScroll = () => {
      if (tagRaf) return;
      tagRaf = requestAnimationFrame(() => {
        tagRaf = 0;
        tagVisibleCodeLines(view, current.file);
      });
    };
    view.scrollDOM.addEventListener("scroll", onScroll, { passive: true });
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
    if (current.reveal) {
      lastRevealSeqRef.current = current.reveal.seq;
      applyReveal(view, current.reveal);
    }
    return () => {
      if (tagRaf) cancelAnimationFrame(tagRaf);
      view.scrollDOM.removeEventListener("scroll", onScroll);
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
    applyReveal(view, reveal);
  }, [props.reveal]);

  return <div ref={hostRef} className={styles.editorHost} />;
};
