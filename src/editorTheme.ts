import { HighlightStyle, syntaxHighlighting } from '@codemirror/language'
import { EditorView } from '@codemirror/view'
import { tags as t } from '@lezer/highlight'

// Los colores salen de styles.css, para que haya una sola paleta.
export const editorTheme = [
  EditorView.theme(
    {
      '&': { color: 'var(--text)', backgroundColor: 'var(--bg)', fontSize: '13px' },
      '&.cm-focused': { outline: 'none' },
      '.cm-scroller': { fontFamily: 'var(--mono)', lineHeight: '1.6' },
      '.cm-content': { caretColor: 'var(--accent)', padding: '10px 0' },
      '.cm-cursor': { borderLeftColor: 'var(--accent)', borderLeftWidth: '2px' },
      '.cm-gutters': { color: 'var(--muted)', backgroundColor: 'var(--bg)', border: 'none' },
      '.cm-activeLine, .cm-activeLineGutter': { backgroundColor: 'var(--line-active)' },
      '&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground':
        { backgroundColor: 'var(--selection)' },
      '.cm-tooltip': { color: 'var(--text)', backgroundColor: 'var(--raised)', border: '1px solid var(--border)' },
      '.cm-tooltip-autocomplete ul li[aria-selected]': { color: 'var(--on-accent)', backgroundColor: 'var(--accent)' },
    },
    { dark: true },
  ),
  syntaxHighlighting(
    HighlightStyle.define([
      { tag: t.keyword, color: 'var(--syntax-keyword)' },
      { tag: [t.string, t.special(t.string)], color: 'var(--syntax-string)' },
      { tag: [t.number, t.bool, t.null], color: 'var(--syntax-number)' },
      { tag: t.typeName, color: 'var(--syntax-type)' },
      { tag: t.comment, color: 'var(--muted)', fontStyle: 'italic' },
    ]),
  ),
]
