import { EditorState } from "@codemirror/state";
import {
  EditorView,
  keymap,
  lineNumbers,
  highlightActiveLine,
  highlightActiveLineGutter,
} from "@codemirror/view";
import {
  defaultKeymap,
  history,
  historyKeymap,
  indentWithTab,
} from "@codemirror/commands";
import {
  bracketMatching,
  indentOnInput,
  syntaxHighlighting,
  HighlightStyle,
} from "@codemirror/language";
import { closeBrackets, closeBracketsKeymap } from "@codemirror/autocomplete";
import { tags as t } from "@lezer/highlight";
import { python } from "@codemirror/lang-python";
import { cpp } from "@codemirror/lang-cpp";
import { rust } from "@codemirror/lang-rust";
import { java } from "@codemirror/lang-java";

const syntax = { python, cpp, rust, java };
const colors = HighlightStyle.define([
  {
    tag: [t.keyword, t.operatorKeyword, t.modifier, t.controlKeyword],
    color: "var(--kw)",
  },
  { tag: [t.string, t.regexp, t.character], color: "var(--str)" },
  { tag: [t.number, t.bool, t.null, t.atom], color: "var(--num)" },
  {
    tag: [
      t.function(t.variableName),
      t.function(t.propertyName),
      t.standard(t.variableName),
      t.typeName,
      t.className,
    ],
    color: "var(--fn)",
  },
  { tag: t.comment, color: "var(--comment)", fontStyle: "italic" },
  { tag: t.operator, color: "var(--kw)" },
]);

export function createEditor(parent, sample, replay, run) {
  const state = (s) =>
    EditorState.create({
      doc: s.code,
      extensions: [
        syntax[s.language](),
        syntaxHighlighting(colors),
        lineNumbers(),
        history(),
        indentOnInput(),
        closeBrackets(),
        bracketMatching(),
        highlightActiveLine(),
        highlightActiveLineGutter(),
        EditorState.readOnly.of(replay),
        EditorView.editable.of(!replay),
        EditorView.contentAttributes.of({
          "aria-label": "Source code",
          spellcheck: "false",
          tabindex: "0",
        }),
        keymap.of([
          {
            key: "Mod-Enter",
            run: () => {
              run();
              return true;
            },
          },
          ...closeBracketsKeymap,
          ...defaultKeymap,
          ...historyKeymap,
          indentWithTab,
        ]),
      ],
    });
  const view = new EditorView({ parent, state: state(sample) });
  return {
    get: () => view.state.doc.toString(),
    set: (s) => view.setState(state(s)),
    focus: () => view.focus(),
    measure: () => view.requestMeasure(),
  };
}
