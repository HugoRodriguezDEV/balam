// Acomodo del diagrama: rapidez con 200 tablas y que ninguna quede encima de otra.
import assert from 'node:assert/strict'
import test from 'node:test'
import { arrange, cardinality, heightOf, tableId, WIDTH } from '../src/layout.ts'

const table = (name, columns, refs) => ({
  schema: 'public',
  name,
  columns: Array.from({ length: columns }, (_, i) => ({ name: `c${i}`, kind: 'int', nullable: i > 0, default: null })),
  primary_key: { name: '', columns: ['c0'] },
  foreign_keys: refs.map((r, i) => ({ name: `f${i}`, columns: [`c${i + 1}`], ref_schema: 'public', ref_table: r, ref_columns: ['c0'], on_delete: 'no-action', on_update: 'no-action' })),
  indexes: [],
})

test('200 tablas en menos de 3 segundos y sin encimarse', () => {
  const tables = Array.from({ length: 200 }, (_, i) =>
    // Una de cada diez queda suelta, y hay ciclos y referencias a sí misma.
    table(`t${i}`, 5 + (i % 30), i % 10 === 9 ? [] : [`t${(i * 7) % 180}`, `t${Math.floor(i / 5)}`].filter((r) => Number(r.slice(1)) % 10 !== 9)),
  )
  const start = performance.now()
  const positions = arrange(tables)
  const ms = performance.now() - start
  console.log(`${Math.round(ms)} ms`)
  assert.ok(ms < 3000, `${ms} ms`)
  const boxes = tables.map((t) => ({ ...positions[tableId(t)], h: heightOf(t) }))
  for (const [i, a] of boxes.entries())
    for (const b of boxes.slice(i + 1))
      assert.ok(a.x + WIDTH <= b.x || b.x + WIDTH <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y)
})

test('cardinalidad', () => {
  const t = table('a', 3, ['b'])
  assert.deepEqual(cardinality(t, t.foreign_keys[0]), { many: 'N', one: '0..1' })
  const own = { ...t.foreign_keys[0], columns: ['c0'] }
  assert.deepEqual(cardinality(t, own), { many: '0..1', one: '1' })
})
