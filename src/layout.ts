import { Graph, layout } from '@dagrejs/dagre'
import type { ForeignKey, TableRef, TableSchema } from './api'

export type Point = { x: number; y: number }
export type Positions = Record<string, Point>

export const WIDTH = 240
export const HEAD = 30
export const ROW = 20
/** Una tabla enorme no debe empujar a todas las demás. */
export const MAX_ROWS = 30

export const tableId = (t: TableRef) => `${t.schema}.${t.name}`
export const targetId = (k: ForeignKey) => `${k.ref_schema}.${k.ref_table}`
export const heightOf = (t: TableSchema) => HEAD + ROW * (Math.min(t.columns.length, MAX_ROWS) + (t.columns.length > MAX_ROWS ? 1 : 0)) + 6

/** Cuántas filas puede haber de cada lado de una relación. */
export function cardinality(t: TableSchema, k: ForeignKey): { many: string; one: string } {
  const same = (columns: string[]) => columns.length === k.columns.length && columns.every((c) => k.columns.includes(c))
  const unique = same(t.primary_key?.columns ?? []) || t.indexes.some((i) => i.unique && !i.filter && same(i.columns.map((c) => c.name)))
  const optional = k.columns.some((name) => t.columns.find((c) => c.name === name)?.nullable)
  return { many: unique ? '0..1' : 'N', one: optional ? '0..1' : '1' }
}

/** Las relacionadas por capas; las sueltas, en una cuadrícula debajo. */
export function arrange(tables: TableSchema[]): Positions {
  const known = new Set(tables.map(tableId))
  const linked = new Set<string>()
  const graph = new Graph({ multigraph: true })
  graph.setGraph({ rankdir: 'LR', nodesep: 30, ranksep: 110 })
  graph.setDefaultEdgeLabel(() => ({}))
  for (const t of tables)
    for (const k of t.foreign_keys) {
      const [from, to] = [tableId(t), targetId(k)]
      if (from === to || !known.has(to)) continue
      linked.add(from).add(to)
      graph.setEdge(to, from)
    }
  for (const t of tables) if (linked.has(tableId(t))) graph.setNode(tableId(t), { width: WIDTH, height: heightOf(t) })
  if (linked.size) layout(graph)

  const out: Positions = {}
  let bottom = 0
  for (const t of tables) {
    const id = tableId(t)
    if (!linked.has(id)) continue
    const node = graph.node(id) as Point
    out[id] = { x: Math.round(node.x - WIDTH / 2), y: Math.round(node.y - heightOf(t) / 2) }
    bottom = Math.max(bottom, node.y + heightOf(t) / 2 + 60)
  }
  const loose = tables.filter((t) => !linked.has(tableId(t)))
  const columns = Math.max(4, Math.ceil(Math.sqrt(loose.length)))
  for (let i = 0; i < loose.length; i += columns) {
    const row = loose.slice(i, i + columns)
    row.forEach((t, j) => { out[tableId(t)] = { x: j * (WIDTH + 40), y: Math.round(bottom) } })
    bottom += Math.max(...row.map(heightOf)) + 40
  }
  return out
}
