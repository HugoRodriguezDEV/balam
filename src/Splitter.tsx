import type { KeyboardEvent, PointerEvent } from 'react'

type Props = {
  label: string
  /** Orientación de la línea: `vertical` separa izquierda y derecha. */
  orientation: 'vertical' | 'horizontal'
  value: number
  min: number
  max: number
  step: number
  onChange: (value: number) => void
  /** Convierte la posición del puntero al valor del panel. */
  fromPointer: (e: PointerEvent<HTMLDivElement>) => number
}

export function Splitter({ label, orientation, value, min, max, step, onChange, fromPointer }: Props) {
  const set = (next: number) => onChange(Math.min(max, Math.max(min, next)))

  function onKeyDown(e: KeyboardEvent) {
    const [less, more] = orientation === 'vertical' ? ['ArrowLeft', 'ArrowRight'] : ['ArrowUp', 'ArrowDown']
    if (e.key === less) set(value - step)
    else if (e.key === more) set(value + step)
    else if (e.key === 'Home') set(min)
    else if (e.key === 'End') set(max)
    else return
    e.preventDefault()
  }

  return (
    <div
      className={`splitter ${orientation}`}
      role="separator"
      tabIndex={0}
      aria-label={label}
      aria-orientation={orientation}
      aria-valuenow={Math.round(value)}
      aria-valuemin={min}
      aria-valuemax={max}
      onKeyDown={onKeyDown}
      onPointerDown={(e) => e.currentTarget.setPointerCapture(e.pointerId)}
      onPointerMove={(e) => {
        if (e.currentTarget.hasPointerCapture(e.pointerId)) set(fromPointer(e))
      }}
    />
  )
}
