import { useEffect, useImperativeHandle, useRef, useState, type CSSProperties, type PointerEvent, type Ref } from 'react'
import type { ForeignKey, TableSchema } from './api'
import { Icon } from './design/Icon'
import { cardinality, HEAD, heightOf, MAX_ROWS, ROW, tableId, targetId, WIDTH, type Point, type Positions } from './layout'

export type ColumnRef = { table: string; column: string }
export type DiagramHandle = { toSvg: () => string }
type Props = {
  tables: TableSchema[]
  positions: Positions
  selected: string | null
  editable: boolean
  ref?: Ref<DiagramHandle>
  onMove: (id: string, to: Point) => void
  onSelect: (id: string) => void
  onLink: (from: ColumnRef, to: ColumnRef) => void
}
type Drag =
  | { kind: 'pan'; start: Point; origin: Point }
  | { kind: 'table'; id: string; start: Point; origin: Point; at: Point }
  | { kind: 'link'; from: ColumnRef; at: Point }

// En `style` y no en la hoja de estilos: así el SVG exportado es el mismo dibujo.
const fill = (token: string, more?: CSSProperties): CSSProperties => ({ fill: `var(--${token})`, ...more })
const MONO = { fontFamily: "'JetBrains Mono', monospace", fontSize: 12 }
const SMALL = { fontFamily: "'JetBrains Mono', monospace", fontSize: 11 }
const cut = (text: string, max: number) => (text.length > max ? `${text.slice(0, max - 1)}…` : text)

export function Diagram({ tables, positions, selected, editable, ref, onMove, onSelect, onLink }: Props) {
  const svg = useRef<SVGSVGElement>(null)
  const [view, setView] = useState({ x: 40, y: 40, zoom: 1 })
  const [drag, setDrag] = useState<Drag | null>(null)
  const at = (id: string) => (drag?.kind === 'table' && drag.id === id ? drag.at : positions[id])
  const shown = tables.filter((t) => positions[tableId(t)])
  const byId = new Map(shown.map((t) => [tableId(t), t]))

  function bounds() {
    const boxes = shown.map((t) => ({ ...at(tableId(t)), h: heightOf(t) }))
    const x = Math.min(...boxes.map((b) => b.x)) - 40
    const y = Math.min(...boxes.map((b) => b.y)) - 40
    return { x, y, w: Math.max(...boxes.map((b) => b.x + WIDTH)) + 40 - x, h: Math.max(...boxes.map((b) => b.y + b.h)) + 40 - y }
  }

  function fit() {
    const box = svg.current?.getBoundingClientRect()
    if (!box?.width || !shown.length) return
    const b = bounds()
    const zoom = Math.max(0.05, Math.min(1, box.width / b.w, box.height / b.h))
    setView({ zoom, x: (box.width - b.w * zoom) / 2 - b.x * zoom, y: (box.height - b.h * zoom) / 2 - b.y * zoom })
  }

  // Al cambiar lo que se muestra, no al mover una tabla.
  const key = shown.map(tableId).join()
  useEffect(fit, [key])

  useImperativeHandle(ref, () => ({
    toSvg() {
      const b = bounds()
      const copy = svg.current!.cloneNode(true) as SVGSVGElement
      copy.setAttribute('xmlns', 'http://www.w3.org/2000/svg')
      copy.setAttribute('viewBox', `${b.x} ${b.y} ${b.w} ${b.h}`)
      copy.setAttribute('width', String(Math.ceil(b.w)))
      copy.setAttribute('height', String(Math.ceil(b.h)))
      copy.removeAttribute('class')
      copy.querySelector('g')!.removeAttribute('transform')
      const background = document.createElementNS('http://www.w3.org/2000/svg', 'rect')
      for (const [k, v] of Object.entries({ x: b.x, y: b.y, width: b.w, height: b.h, style: 'fill: var(--bg)' })) background.setAttribute(k, String(v))
      copy.prepend(background)
      const tokens = getComputedStyle(document.documentElement)
      // Fuera de Balam no existen los tokens. Solo dentro de `style`: el texto viene de la base.
      for (const e of copy.querySelectorAll('[style]'))
        e.setAttribute('style', e.getAttribute('style')!.replace(/var\((--[\w-]+)\)/g, (_, name) => tokens.getPropertyValue(name).trim()))
      return new XMLSerializer().serializeToString(copy)
    },
  }))

  // React registra `wheel` como pasivo, y aquí hay que impedir el desplazamiento.
  useEffect(() => {
    const element = svg.current!
    // Como en otros lienzos: la rueda desplaza y con Ctrl acerca. El pellizco del panel táctil llega con Ctrl.
    const onWheel = (e: WheelEvent) => {
      e.preventDefault()
      if (!e.ctrlKey && !e.metaKey) return setView((v) => ({ ...v, x: v.x - (e.shiftKey ? e.deltaY : e.deltaX), y: v.y - (e.shiftKey ? 0 : e.deltaY) }))
      const box = element.getBoundingClientRect()
      zoomBy(Math.exp(-e.deltaY / 500), { x: e.clientX - box.left, y: e.clientY - box.top })
    }
    element.addEventListener('wheel', onWheel, { passive: false })
    return () => element.removeEventListener('wheel', onWheel)
  }, [])

  function zoomBy(factor: number, center?: Point) {
    const box = svg.current!.getBoundingClientRect()
    const c = center ?? { x: box.width / 2, y: box.height / 2 }
    setView((v) => {
      const zoom = Math.max(0.05, Math.min(3, v.zoom * factor))
      return { zoom, x: c.x - ((c.x - v.x) / v.zoom) * zoom, y: c.y - ((c.y - v.y) / v.zoom) * zoom }
    })
  }

  const inside = (e: PointerEvent): Point => {
    const box = svg.current!.getBoundingClientRect()
    return { x: (e.clientX - box.left - view.x) / view.zoom, y: (e.clientY - box.top - view.y) / view.zoom }
  }

  function columnAt(p: Point): ColumnRef | null {
    for (const t of shown) {
      const o = at(tableId(t))
      const row = Math.floor((p.y - o.y - HEAD) / ROW)
      if (p.x >= o.x && p.x <= o.x + WIDTH && row >= 0 && row < Math.min(t.columns.length, MAX_ROWS))
        return { table: tableId(t), column: t.columns[row].name }
    }
    return null
  }

  function onPointerDown(e: PointerEvent) {
    if (e.button !== 0) return
    svg.current!.setPointerCapture(e.pointerId)
    const p = inside(e)
    const id = (e.target as Element).closest('[data-table]')?.getAttribute('data-table')
    const from = id ? columnAt(p) : null
    if (id) onSelect(id)
    if (from && editable) setDrag({ kind: 'link', from, at: p })
    else if (id) setDrag({ kind: 'table', id, start: p, origin: at(id), at: at(id) })
    else setDrag({ kind: 'pan', start: { x: e.clientX, y: e.clientY }, origin: view })
  }

  function onPointerMove(e: PointerEvent) {
    if (!drag) return
    if (drag.kind === 'pan') return setView({ ...view, x: drag.origin.x + e.clientX - drag.start.x, y: drag.origin.y + e.clientY - drag.start.y })
    const p = inside(e)
    if (drag.kind === 'link') setDrag({ ...drag, at: p })
    else setDrag({ ...drag, at: { x: Math.round(drag.origin.x + p.x - drag.start.x), y: Math.round(drag.origin.y + p.y - drag.start.y) } })
  }

  function onPointerUp() {
    setDrag(null)
    if (drag?.kind === 'table' && (drag.at.x !== drag.origin.x || drag.at.y !== drag.origin.y)) onMove(drag.id, drag.at)
    if (drag?.kind === 'link') {
      const to = columnAt(drag.at)
      if (to && (to.table !== drag.from.table || to.column !== drag.from.column)) onLink(drag.from, to)
    }
  }

  const rowY = (t: TableSchema, column: string) => {
    const i = t.columns.findIndex((c) => c.name === column)
    return at(tableId(t)).y + HEAD + ROW * (Math.min(Math.max(i, 0), MAX_ROWS) + 0.5)
  }

  function edge(t: TableSchema, k: ForeignKey, i: number) {
    const target = byId.get(targetId(k))
    if (!target) return null
    const [a, b] = [at(tableId(t)), at(tableId(target))]
    const [ya, yb] = [rowY(t, k.columns[0]), rowY(target, k.ref_columns[0])]
    // Sale por el lado más cercano a la otra tabla.
    const right = b.x > a.x + WIDTH / 2 || t === target
    const left = b.x + WIDTH / 2 < a.x && t !== target
    const xa = right ? a.x + WIDTH : a.x
    const xb = left || !(b.x > a.x + WIDTH) ? b.x + WIDTH : b.x
    const [da, db] = [right ? 1 : -1, xb === b.x ? -1 : 1]
    const bend = Math.max(40, Math.abs(xa - xb) / 2)
    const { many, one } = cardinality(t, k)
    const strong = selected === tableId(t) || selected === tableId(target)
    return (
      <g key={`${tableId(t)}.${i}`}>
        <path
          d={`M ${xa} ${ya} C ${xa + da * bend} ${ya}, ${xb + db * bend} ${yb}, ${xb} ${yb}`}
          style={{ fill: 'none', stroke: `var(--${strong ? 'info' : 'control'})`, strokeWidth: strong ? 2 : 1.2 }}
        />
        <text x={xa + da * 6} y={ya - 5} textAnchor={da > 0 ? 'start' : 'end'} style={fill('muted', SMALL)}>{many}</text>
        <text x={xb + db * 6} y={yb - 5} textAnchor={db > 0 ? 'start' : 'end'} style={fill('muted', SMALL)}>{one}</text>
      </g>
    )
  }

  return (
    <div className="diagram">
      <svg
        ref={svg}
        role="img"
        aria-label={`Diagrama de ${shown.length} tablas. La vista de lista tiene lo mismo para teclado.`}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={() => setDrag(null)}
      >
        <g transform={`translate(${view.x} ${view.y}) scale(${view.zoom})`}>
          {shown.map((t) => t.foreign_keys.map((k, i) => edge(t, k, i)))}
          {shown.map((t) => {
            const id = tableId(t)
            const { x, y } = at(id)
            const h = heightOf(t)
            return (
              <g key={id} data-table={id}>
                <title>{id}</title>
                <rect x={x} y={y} width={WIDTH} height={h} rx={4} style={fill('panel', { stroke: `var(--${selected === id ? 'accent' : 'border'})`, strokeWidth: selected === id ? 2 : 1 })} />
                <path d={`M ${x + 1} ${y + HEAD - 3} h ${WIDTH - 2}`} style={{ stroke: 'var(--border)' }} />
                <text x={x + 10} y={y + 19} style={fill('text', { ...MONO, fontWeight: 600 })}>{cut(t.name, 30)}</text>
                {t.columns.slice(0, MAX_ROWS).map((c, i) => {
                  const pk = t.primary_key?.columns.includes(c.name)
                  const fk = t.foreign_keys.some((k) => k.columns.includes(c.name))
                  const base = y + HEAD + i * ROW + 14
                  return (
                    <g key={c.name}>
                      <title>{`${c.name} ${c.kind}${c.nullable ? '' : ' · no nulo'}`}</title>
                      <rect x={x + 2} y={y + HEAD + i * ROW} width={WIDTH - 4} height={ROW} style={{ fill: 'transparent', cursor: editable ? 'crosshair' : 'default' }} />
                      <text x={x + 10} y={base} style={fill('warning', { ...SMALL, fontSize: 9 })}>{pk ? 'PK' : fk ? 'FK' : ''}</text>
                      <text x={x + 28} y={base} style={fill('text', SMALL)}>{cut(c.name, 17)}</text>
                      <text x={x + WIDTH - 10} y={base} textAnchor="end" style={fill('muted', SMALL)}>{cut(c.kind, 12)}{c.nullable ? '?' : ''}</text>
                    </g>
                  )
                })}
                {t.columns.length > MAX_ROWS && <text x={x + 28} y={y + HEAD + MAX_ROWS * ROW + 14} style={fill('muted', SMALL)}>y {t.columns.length - MAX_ROWS} más</text>}
              </g>
            )
          })}
          {drag?.kind === 'link' && (
            <path
              d={`M ${at(drag.from.table).x + WIDTH / 2} ${rowY(byId.get(drag.from.table)!, drag.from.column)} L ${drag.at.x} ${drag.at.y}`}
              style={{ fill: 'none', stroke: 'var(--info)', strokeWidth: 2, strokeDasharray: '4 3', pointerEvents: 'none' }}
            />
          )}
        </g>
      </svg>
      <div className="zoom">
        <button className="square" onClick={() => zoomBy(1 / 1.25)} aria-label="Alejar" title="Alejar">−</button>
        <button className="square" onClick={() => zoomBy(1.25)} aria-label="Acercar" title="Acercar"><Icon name="add" /></button>
        <button onClick={fit}>Ver todo</button>
      </div>
    </div>
  )
}
