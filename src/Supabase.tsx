import { useEffect, useState } from 'react'
import { confirmed, type SectionProps } from './Admin'
import * as api from './api'
import { Icon } from './design/Icon'
import { SureButton } from './design/SureButton'

/** Acepta la referencia sola, la dirección del panel o la del proyecto, y deja solo la referencia. */
export function projectRef(text: string) {
  const found = /supabase\.com\/dashboard\/project\/([a-z0-9]{20})/.exec(text) ?? /\b([a-z0-9]{20})\.supabase\.(?:co|in)\b/.exec(text)
  return found ? found[1] : text
}

const STATUS: Record<string, string> = { ACTIVE: 'activa', REMOVED: 'eliminada', THROTTLED: 'limitada' }

export function Supabase({ busy, readOnly, attempt, ask, onToast }: SectionProps) {
  /** `undefined`: todavía no se sabe. */
  const [project, setProject] = useState<string | null | undefined>(undefined)
  const [overview, setOverview] = useState<api.SupabaseOverview | null>(null)
  const [seen, setSeen] = useState<{ slug: string; source: api.SupabaseSource } | null>(null)
  const [reference, setReference] = useState('')
  const [token, setToken] = useState('')
  const [local, setLocal] = useState<{ folder: string; slugs: string[] } | null>(null)
  const [slug, setSlug] = useState('')
  const [jwt, setJwt] = useState(true)
  const [warning, setWarning] = useState<string | null>(null)

  // Saber si hay proyecto no contacta a nadie. La lista se pide con un botón.
  useEffect(() => void attempt(async () => setProject(await api.supabaseProject())), [])

  const load = async () => {
    setSeen(null)
    setOverview(await api.supabaseOverview())
  }
  const choose = (next: string) => {
    setSlug(next)
    // Publicar no debe cambiar este permiso sin querer.
    setJwt(overview?.functions.find((f) => f.slug === next)?.verify_jwt ?? true)
  }
  const finish = async (title: string, done: string, action: (c: api.Confirmation | null) => ReturnType<typeof api.supabaseDelete>) => {
    setWarning(null)
    const result = await confirmed(ask, title, action)
    if (!result) return
    if (result.done.status === 'done') setWarning(result.done.warning)
    onToast(done)
    await load()
  }

  if (project === undefined) {
    return <p className="empty">{busy ? 'Cargando…' : <>No se pudo saber si hay un proyecto de Supabase. <button onClick={() => attempt(async () => setProject(await api.supabaseProject()))}><Icon name="refresh" />Reintentar</button></>}</p>
  }
  if (project === null) {
    return (
      <div className="admin-stack">
        <form onSubmit={(e) => { e.preventDefault(); void attempt(async () => { await api.setSupabase([reference.trim(), token.trim()]); setToken(''); setProject(reference.trim()) }) }}>
          <h3>Conectar un proyecto de Supabase</h3>
          <p className="hint">Es opcional. Sin esto, Balam nunca contacta a Supabase.</p>
          <label>Referencia del proyecto<input required value={reference} onChange={(e) => setReference(projectRef(e.target.value))} placeholder="Pega la referencia o la dirección del panel" spellCheck={false} /></label>
          <label>Token de acceso<input required type="password" value={token} onChange={(e) => setToken(e.target.value)} autoComplete="off" /></label>
          <p className="notice warning"><Icon name="warning" /><span>Un token personal da acceso a toda tu cuenta de Supabase, no solo a este proyecto. Si tu plan permite limitar sus permisos, dale solo los de Edge Functions, secretos y lectura del proyecto. Se guarda en el llavero del sistema y solo se envía a api.supabase.com. Para revocarlo: supabase.com/dashboard/account/tokens.</span></p>
          <p className="buttons"><button className="primary" disabled={busy}><Icon name="connect" />Conectar</button></p>
        </form>
      </div>
    )
  }

  return (
    <div className="admin-stack wide">
      <section>
        <h3>{overview ? `${overview.project} (${project})` : project}</h3>
        <p className="buttons">
          <button className={overview ? undefined : 'primary'} disabled={busy} onClick={() => attempt(load)}><Icon name="refresh" />{overview ? 'Actualizar' : 'Ver funciones'}</button>
          <span className="push" />
          <SureButton
            disabled={busy}
            title="Olvidar el token de Supabase"
            text="Balam lo borra del llavero y deja de contactar a este proyecto. Para volver a usarlo tendrás que pegar el token otra vez."
            action="Olvidar el token"
            onConfirm={() => attempt(async () => { await api.setSupabase(null); setProject(null); setOverview(null); setSeen(null); onToast('Token olvidado. Para anularlo del todo, revócalo en Supabase.') })}
          >
            <Icon name="disconnect" />Desconectar y olvidar el token
          </SureButton>
        </p>
        {warning && <p className="notice warning" role="status"><Icon name="warning" /><span>{warning}</span></p>}
      </section>

      {overview && (
        <>
          <section>
            <h3>Funciones</h3>
            {!overview.functions.length ? <p className="empty">Este proyecto no tiene funciones.</p> : (
              <div className="scroll" tabIndex={0}>
                <table className="admin-table">
                  <thead><tr>{['Nombre', 'Estado', 'Versión', 'Publicada', 'Exige JWT', 'Acciones'].map((h) => <th key={h} scope="col">{h}</th>)}</tr></thead>
                  <tbody>
                    {overview.functions.map((f) => (
                      <tr key={f.slug}>
                        <td>{f.slug}</td>
                        <td>{STATUS[f.status] ?? f.status}</td>
                        <td>{f.version}</td>
                        <td>{f.updated_at ? new Date(f.updated_at).toLocaleString('es-MX') : ''}</td>
                        <td>{f.verify_jwt === null ? '' : f.verify_jwt ? 'sí' : 'no'}</td>
                        <td>
                          <span className="buttons">
                            <button disabled={busy} onClick={() => attempt(async () => setSeen({ slug: f.slug, source: await api.supabaseSource(f.slug) }))}>Ver código</button>
                            <span className="gap" />
                            <button className="danger-quiet" disabled={busy || readOnly} onClick={() => attempt(() => finish(`Eliminar ${f.slug}`, 'Función eliminada.', (c) => api.supabaseDelete(f.slug, f.version, c)))}>Eliminar</button>
                          </span>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </section>

          {seen && (
            <section>
              <h3>Código publicado de {seen.slug}</h3>
              {seen.source.problem && <p className="notice warning"><Icon name="warning" /><span>{seen.source.problem}</span></p>}
              {seen.source.files.map((f) => (
                <details key={f.path} open={seen.source.files.length === 1}>
                  <summary>{f.path}</summary>
                  <pre className="scroll" tabIndex={0}>{f.text ?? 'No es texto.'}</pre>
                </details>
              ))}
            </section>
          )}

          <section>
            <h3>Publicar desde una carpeta</h3>
            <p className="hint">Elige la carpeta principal del proyecto, la que contiene supabase/functions. Se suben la función y _shared; nunca los archivos ocultos, como .env, ni los que parecen llaves. Antes de publicar verás las diferencias.</p>
            <p className="buttons"><button disabled={busy || readOnly} onClick={() => attempt(async () => {
              const folder = await api.pickFolder()
              if (!folder) return
              const slugs = await api.supabaseLocal(folder)
              setLocal({ folder, slugs })
              choose(slugs[0] ?? '')
            })}>Elegir carpeta…</button></p>
            {local && (local.slugs.length ? (
              <form onSubmit={(e) => { e.preventDefault(); void attempt(() => finish(`Publicar ${slug}`, 'Función publicada.', (c) => api.supabasePublish({ folder: local.folder, slug, verify_jwt: jwt, seen: overview.functions.find((f) => f.slug === slug)?.version ?? null }, c))) }}>
                <p className="hint">{local.folder}</p>
                <label>Función<select value={slug} onChange={(e) => choose(e.target.value)}>{local.slugs.map((s) => <option key={s}>{s}</option>)}</select></label>
                <label className="check"><input type="checkbox" checked={jwt} onChange={(e) => setJwt(e.target.checked)} />Exigir un JWT válido para llamarla</label>
                <p className="buttons"><button className="primary" disabled={busy || readOnly}>Revisar y publicar</button></p>
              </form>
            ) : <p className="empty">Esa carpeta no tiene funciones con index.ts.</p>)}
            {readOnly && <p className="hint">La conexión está en solo lectura: no se puede publicar ni eliminar.</p>}
          </section>

          <section>
            <h3>Secretos</h3>
            <p className="hint">Solo los nombres. Balam descarta cualquier otro dato que mande Supabase.</p>
            {overview.secrets.length ? <ul className="differences">{overview.secrets.map((s) => <li key={s}><code>{s}</code></li>)}</ul> : <p className="empty">No hay secretos.</p>}
          </section>
        </>
      )}
    </div>
  )
}
