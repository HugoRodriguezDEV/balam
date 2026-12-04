import { useRef, useState } from 'react'
import { confirmed, type SectionProps } from './Admin'
import * as api from './api'
import { EnvBadge } from './design/EnvBadge'
import { Icon } from './design/Icon'
import { OtherConnection } from './OtherConnection'

const tableId = (t: api.TableRef) => `${t.schema}.${t.name}`
const WAIVER = 'SIN RESPALDO'
const ACTIONS: Record<api.CopyAction, string> = { copy: 'Copiar tal cual', mask: 'Enmascarar', exclude: 'No copiar' }

export function Copy(props: SectionProps) {
  const { profile, other, busy, readOnly, attempt, ask, onChanged, onToast } = props
  const [chosen, setChosen] = useState<string[]>([])
  const [plan, setPlan] = useState<api.TablePlan[] | null>(null)
  const [replace, setReplace] = useState(false)
  const [waiver, setWaiver] = useState('')
  const [copied, setCopied] = useState<[string, number][] | null>(null)
  const production = profile.environment === 'production'
  const real = other?.tables.filter((t) => !t.view) ?? []

  // Tus decisiones por columna sobreviven a cambiar las tablas elegidas y volver a revisar.
  const decided = useRef<Record<string, api.CopyAction>>({})
  const key = (t: api.TablePlan, column: string) => `${t.to.schema}.${t.to.name}.${column}`
  const set = (table: number, column: number, action: api.CopyAction) => {
    decided.current[key(plan![table], plan![table].columns[column].name)] = action
    setPlan(plan!.map((t, i) => (i === table ? { ...t, columns: t.columns.map((c, j) => (j === column ? { ...c, action } : c)) } : t)))
  }
  const review = async () => {
    const fresh = await api.planCopy(real.filter((t) => chosen.includes(tableId(t))).map(({ schema, name }) => ({ schema, name })))
    setPlan(fresh.map((t) => ({ ...t, columns: t.columns.map((c) => ({ ...c, action: decided.current[key(t, c.name)] ?? c.action })) })))
  }
  const stuck = plan?.flatMap((t) => t.columns.filter((c) => c.action === 'exclude' && c.required).map((c) => `${t.to.name}.${c.name}`)) ?? []
  const raw = plan?.flatMap((t) => t.columns.filter((c) => c.personal && c.action === 'copy').map((c) => `${t.to.name}.${c.name}`)) ?? []

  const run = () =>
    attempt(async () => {
      setCopied(null)
      // Un espacio pegado al final no cambia lo que se aceptó.
      const request = { tables: plan!, replace, waiver: waiver.trim() }
      const result = await confirmed(ask, `Copiar de ${other!.profile.name} a ${profile.name}`, (c) => api.copyData(request, c))
      if (!result) return
      await onChanged()
      const rows = result.done.rows.reduce((n, r) => n + r[1], 0)
      setCopied(result.done.rows)
      onToast(`Se copiaron ${api.describeSize(rows, 'fila', 'filas')}.${result.done.open ? ' Falta confirmar la transacción.' : ''}`)
    })

  return (
    <div className="admin-stack">
      <div className="route">
        <section>
          <h3>Origen</h3>
          <OtherConnection {...props} label="Traer datos de" setOther={(o) => { setPlan(null); setChosen([]); decided.current = {}; props.setOther(o) }} />
        </section>
        <section>
          <h3>Destino</h3>
          <p className="confirm-target"><EnvBadge env={profile.environment} /> <strong>{profile.name}</strong> <code>{api.describeTarget(profile.target)}</code></p>
          {readOnly && <p className="hint">Esta conexión está en solo lectura. Permite escrituras para copiar.</p>}
        </section>
      </div>
      {other && (
        <section>
          <h3>Tablas</h3>
          <div className="check-grid">
            {real.map((t) => (
              <label key={tableId(t)} className="check">
                <input
                  type="checkbox"
                  checked={chosen.includes(tableId(t))}
                  onChange={(e) => {
                    setPlan(null)
                    setChosen(e.target.checked ? [...chosen, tableId(t)] : chosen.filter((c) => c !== tableId(t)))
                  }}
                />
                {tableId(t)}
              </label>
            ))}
          </div>
          <p className="buttons">
            <button disabled={busy || !chosen.length} onClick={() => attempt(review)}>
              <Icon name="search" />Revisar columnas
            </button>
          </p>
        </section>
      )}
      {plan && (
        <section>
          <h3>Qué pasará con cada columna</h3>
          <p className="notice warning">
            <Icon name="warning" />
            <span>Balam reconoce los datos personales por el nombre de la columna y se puede equivocar. Revisa la lista completa.</span>
          </p>
          <div className="scroll tall">
            <table className="admin-table">
              <thead><tr><th scope="col">Columna</th><th scope="col">Tipo</th><th scope="col">Parece personal</th><th scope="col">Qué hacer</th></tr></thead>
              {plan.map((t, i) => (
                <tbody key={tableId(t.from)}>
                  <tr><th scope="rowgroup" colSpan={4}>{tableId(t.from)}</th></tr>
                  {t.columns.map((c, j) => (
                    <tr key={c.name}>
                      <td>{c.name}</td>
                      <td>{c.kind}</td>
                      <td>{c.personal ? 'Sí' : 'No'}</td>
                      <td>
                        {c.blocked ?? (
                          <select aria-label={`Qué hacer con ${t.to.name}.${c.name}`} value={c.action} onChange={(e) => set(i, j, e.target.value as api.CopyAction)}>
                            {(Object.keys(ACTIONS) as api.CopyAction[]).filter((a) => a !== 'mask' || c.can_mask).map((a) => <option key={a} value={a}>{ACTIONS[a]}</option>)}
                          </select>
                        )}
                      </td>
                    </tr>
                  ))}
                </tbody>
              ))}
            </table>
          </div>
          {raw.length > 0 && <p className="notice warning"><Icon name="warning" /><span>Parecen personales y se copiarán tal cual: {raw.join(', ')}.</span></p>}
          {stuck.length > 0 && <p className="error" role="alert">El destino exige un valor en: {stuck.join(', ')}. Cópialas o enmascáralas.</p>}
          <label className="check">
            <input type="checkbox" checked={replace} onChange={(e) => setReplace(e.target.checked)} />
            Vaciar antes las tablas elegidas en el destino. Sin marcar, las filas se agregan.
          </label>
          <p className="hint">Es todo o nada. Los triggers del destino se ejecutan con cada fila.</p>
          {production && (
            <>
              <p className="notice warning"><Icon name="warning" /><span>El destino es producción. Respalda primero toda la base en «Respaldos y archivos», sin desconectarte.</span></p>
              <label><span>O escribe <code>{WAIVER}</code> para continuar sin respaldo</span>
                <input value={waiver} onChange={(e) => setWaiver(e.target.value)} spellCheck={false} autoComplete="off" />
              </label>
            </>
          )}
          <p className="buttons"><button className="primary" disabled={busy || readOnly || stuck.length > 0} onClick={run}><Icon name="copy" />Copiar datos</button></p>
          {/* El resultado se queda a la vista, por tabla: el aviso de abajo desaparece solo. */}
          {copied && (
            <div className="notice success" role="status">
              <Icon name="success" />
              <span>Copiado: {copied.map(([table, n]) => `${table} (${api.describeSize(n, 'fila', 'filas')})`).join(', ') || 'nada'}.</span>
            </div>
          )}
        </section>
      )}
    </div>
  )
}
