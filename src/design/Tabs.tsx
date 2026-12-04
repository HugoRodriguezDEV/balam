import { useEffect, useRef, type KeyboardEvent } from 'react'
import { Icon } from './Icon'

type Tab = { id: string; label: string }
type Props = {
  label: string
  tabs: Tab[]
  active: string
  panelId: string
  onSelect: (id: string) => void
  /** Si se indica, las pestañas que `closable` acepte se cierran con su ×, el clic central o Supr. */
  onClose?: (id: string) => void
  closable?: (id: string) => boolean
}

/** El panel lleva `id={panelId}` y `role="tabpanel"`. Las flechas, Inicio y Fin cambian de pestaña. */
export function Tabs({ label, tabs, active, panelId, onSelect, onClose, closable = () => true }: Props) {
  const list = useRef<HTMLDivElement>(null)
  const canClose = (id: string) => !!onClose && closable(id)
  // Al cerrar con Supr, el botón enfocado desaparece: el foco pasa a la pestaña que queda activa.
  const refocus = useRef(false)
  useEffect(() => {
    if (!refocus.current) return
    refocus.current = false
    list.current?.querySelector<HTMLElement>('[aria-selected="true"]')?.focus()
  })

  function onKeyDown(e: KeyboardEvent) {
    const i = tabs.findIndex((t) => t.id === active)
    if (e.key === 'Delete' && canClose(active)) {
      e.preventDefault()
      refocus.current = true
      return onClose!(active)
    }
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
          // Solo cuando aporta algo: cómo cerrar, o el nombre completo si se recorta.
          title={canClose(t.id) ? `${t.label} · Ctrl+W, Supr o clic central para cerrar` : t.label.length > 24 ? t.label : undefined}
          onClick={() => onSelect(t.id)}
          onAuxClick={(e) => { if (e.button === 1 && canClose(t.id)) { e.preventDefault(); onClose!(t.id) } }}
        >
          <span>{t.label}</span>
          {canClose(t.id) && (
            // Dentro de un botón no puede ir otro: la × es decorativa y Supr la sustituye con el teclado.
            <span className="tab-close" aria-hidden onClick={(e) => { e.stopPropagation(); onClose!(t.id) }}>
              <Icon name="close" />
            </span>
          )}
        </button>
      ))}
    </div>
  )
}
