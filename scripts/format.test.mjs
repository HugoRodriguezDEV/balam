// El formateador solo puede cambiar espacios; si no está seguro, falla y el editor no toca nada.
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { formatSql } from '../src/format.ts'

test('da formato', () => {
  assert.equal(formatSql('select a,b from t where x=1', 'postgres'), 'select\n  a,\n  b\nfrom\n  t\nwhere\n  x = 1')
})

const hard = [
  ['postgres', "select 'a  b', E'x\\'  y', \"Col  A\" from t -- nota  aquí\nwhere a->>'k  1' = $1", ["'a  b'", "E'x\\'  y'", '"Col  A"', '-- nota  aquí', "'k  1'"]],
  ['postgres', 'select $$hola   mundo$$', ['$$hola   mundo$$']],
  ['postgres', 'do $x$ begin   perform 1; end $x$', ['$x$ begin   perform 1; end $x$']],
  ['postgres', "select 'sin  cerrar", ["'sin  cerrar"]],
  ['mysql', "select `a  b`, 'it''s  x' from t # nota  x\n", ['`a  b`', "'it''s  x'", '# nota  x']],
  ['mysql', 'select /*! 1 +  1 */ 1', ['/*! 1 +  1 */']],
  ['sqlite', "select 'a  b' /* c  d */ from [mi  tabla]", ["'a  b'", '/* c  d */', '[mi  tabla]']],
]
test('no altera cadenas ni comentarios', () => {
  for (const [engine, sql, pieces] of hard) {
    let out
    try { out = formatSql(sql, engine) } catch { continue }
    for (const piece of pieces) assert.ok(out.includes(piece), `${engine}: ${piece} en ${out}`)
  }
})
