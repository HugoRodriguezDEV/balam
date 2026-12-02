import { useRef, type KeyboardEvent } from 'react'

type Tab = { id: string; label: string }
type Props = { label: string; tabs: Tab[]; active: string; panelId: string; onSelect: (id: string) => void }

/** El panel lleva `id={panelId}` y `role="tabpanel"`. Las flechas, Inicio y Fin cambian de pestaña. */
export function Tabs({ label, tabs, active, panelId, onSelect }: Props) {
  const list = useRef<HTMLDivElement>(null)

  function onKeyDown(e: KeyboardEvent) {
    const i = tabs.findIndex((t) => t.id === active)
    const next = { ArrowLeft: i - 1, ArrowRight: i + 1, Home: 0, End: tabs.length - 1 }[e.key]
    if (next === undefined) return
    e.preventDefault()
    const index = (next + tabs.length) % tabs.length
    onSelect(tabs[index].id)
    ;(list.current!.children[index] as HTMLElement).focus()
  }

  return (
    <div className="tabs" role="tablist" aria-label={label} ref={list} onKeyDown={onKeyDown}>
      {tabs.map((t) => (
        <button
          key={t.id}
          role="tab"
          aria-selected={t.id === active}
          aria-controls={panelId}
          tabIndex={t.id === active ? 0 : -1}
          title={t.label}
          onClick={() => onSelect(t.id)}
        >
          <span>{t.label}</span>
        </button>
      ))}
    </div>
  )
}
