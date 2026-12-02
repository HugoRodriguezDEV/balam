import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react'
import { Icon } from './Icon'
import type { IconName } from './icons'

export type MenuItem = { label: string; icon?: IconName; danger?: boolean; disabled?: boolean; onSelect: () => void }
type Props = { label: string; x: number; y: number; items: MenuItem[]; onClose: () => void }

/** Menú contextual en coordenadas de la ventana. Se monta al abrir y se desmonta al cerrar. */
export function Menu({ label, x, y, items, onClose }: Props) {
  const ref = useRef<HTMLDivElement>(null)
  const [position, setPosition] = useState({ left: x, top: y })
  const enabled = () => [...ref.current!.querySelectorAll<HTMLElement>('button:not(:disabled)')]

  useLayoutEffect(() => {
    const { width, height } = ref.current!.getBoundingClientRect()
    setPosition({
      left: Math.max(8, Math.min(x, innerWidth - width - 8)),
      top: Math.max(8, Math.min(y, innerHeight - height - 8)),
    })
  }, [x, y])

  useEffect(() => {
    const origin = document.activeElement as HTMLElement | null
    const menu = ref.current!
    enabled()[0]?.focus()
    return () => {
      // Solo si el foco seguía en el menú; si el usuario hizo clic en otro lado, se respeta.
      if (menu.contains(document.activeElement) || document.activeElement === document.body) origin?.focus()
    }
  }, [])

  useEffect(() => {
    const outside = (e: PointerEvent) => {
      if (!ref.current?.contains(e.target as Node)) onClose()
    }
    addEventListener('pointerdown', outside)
    return () => removeEventListener('pointerdown', outside)
  }, [onClose])

  function onKeyDown(e: KeyboardEvent) {
    if (e.key === 'Escape' || e.key === 'Tab') {
      e.preventDefault()
      return onClose()
    }
    const all = enabled()
    const i = all.indexOf(document.activeElement as HTMLElement)
    const next = { ArrowUp: i - 1, ArrowDown: i + 1, Home: 0, End: all.length - 1 }[e.key]
    if (next === undefined || !all.length) return
    e.preventDefault()
    all[(next + all.length) % all.length].focus()
  }

  return (
    <div className="menu" role="menu" aria-label={label} ref={ref} style={position} onKeyDown={onKeyDown}>
      {items.map((item) => (
        <button
          key={item.label}
          role="menuitem"
          tabIndex={-1}
          disabled={item.disabled}
          className={item.danger ? 'destructive' : undefined}
          onClick={() => { onClose(); item.onSelect() }}
        >
          {item.icon && <Icon name={item.icon} />}{item.label}
        </button>
      ))}
    </div>
  )
}
