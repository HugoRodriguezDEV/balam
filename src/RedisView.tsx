import { useCallback, useEffect, useRef, useState, type FormEvent } from 'react'
import { confirmed } from './Admin'
import * as api from './api'
import { verb, ConfirmDialog, Dialog } from './design/Dialog'
import { EnvBadge } from './design/EnvBadge'
import { Icon, Mark } from './design/Icon'
import { Tabs } from './design/Tabs'
import { Toast, type Message } from './design/Toast'
import { useSlow } from './design/useSlow'
import { FavoritesDialog, HistoryDialog } from './Library'
import { SettingsButton } from './Settings'

const KINDS: Record<string, string> = { string: 'texto', hash: 'hash', list: 'lista', set: 'conjunto', zset: 'ordenado', stream: 'stream' }
const isText = (b: api.Bytes): b is string => typeof b === 'string'
const show = (b: api.Bytes) => (isText(b) ? b : `0x${b.hex}`)
const id = (b: api.Bytes) => JSON.stringify(b)
const describeTtl = (ms: number | null) => (ms === null ? 'No vence' : `Vence en ${Math.ceil(ms / 1000).toLocaleString('es-MX')} s`)

type Asked = api.Question & { title?: string; answer: (c: api.Confirmation | null) => void }
/** Verdadero si el cambio se hizo: con eso el formulario sabe si limpiarse o cambiar de pestaña. */
type Change = (key: api.Bytes, edit: api.RedisEdit, title: string, done: string) => Promise<boolean>
type Mark = (id: string, dirty: boolean) => void

export function RedisView({ profile, encrypted, onClose }: { profile: api.RedisProfile; encrypted: boolean; onClose: () => void }) {
  const [db, setDb] = useState(Number(profile.target.database) || 0)
  const [databases, setDatabases] = useState<[number, number][]>([])
  const [name, setName] = useState('')
  const [readOnly, setReadOnly] = useState(profile.read_only)
  const [pattern, setPattern] = useState('')
  // El patrón con el que se buscó: «Buscar más» sigue esa búsqueda, aunque el campo haya cambiado.
  const [found, setFound] = useState<{ keys: api.RedisKey[]; cursor: string; pattern: string }>({ keys: [], cursor: '0', pattern: '' })
  const [open, setOpen] = useState<{ key: api.Bytes; content: api.RedisContent } | null>(null)
  const [tab, setTab] = useState('key')
  const [line, setLine] = useState('')
  const [log, setLog] = useState<{ line: string; text: string; failed: boolean }[]>([])
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [asked, setAsked] = useState<Asked | null>(null)
  const [unlocking, setUnlocking] = useState(false)
  const [panel, setPanel] = useState<'history' | 'favorites' | null>(null)
  const [toast, setToast] = useState<Message | null>(null)
  const [failed, setFailed] = useState(false)
  const [leaving, setLeaving] = useState<(() => void) | null>(null)
  const working = useRef(false)
  const tree = useRef<HTMLDivElement>(null)
  // Ediciones abiertas en la llave a la vista: cambiar de llave o de base no las borra en silencio.
  const drafts = useRef(new Set<string>())
  const mark: Mark = useCallback((key, dirty) => { if (dirty) drafts.current.add(key); else drafts.current.delete(key) }, [])
  const guard = (go: () => void) => (drafts.current.size ? setLeaving(() => go) : go())
  const slow = useSlow(busy && !asked)
  const closeToast = useCallback(() => setToast(null), [])

  async function attempt(action: () => Promise<void>) {
    if (working.current) return
    working.current = true
    setBusy(true)
    setError('')
    try {
      await action()
    } catch (e) {
      setError(String(e))
    } finally {
      working.current = false
      setBusy(false)
    }
  }
  const ask = (question: api.Question & { title?: string }) =>
    new Promise<api.Confirmation | null>((resolve) => setAsked({ ...question, answer: (c) => { setAsked(null); resolve(c) } }))

  /** Varias vueltas: con un patrón, `SCAN` puede devolver páginas vacías antes de encontrar algo. */
  async function search(from: typeof found | null) {
    setFailed(false)
    try {
      await scan(from)
    } catch (e) {
      setFailed(true)
      throw e
    }
  }
  async function scan(from: typeof found | null) {
    const wanted = from?.pattern ?? pattern
    const keys = new Map((from?.keys ?? []).map((k) => [id(k.key), k]))
    const start = keys.size
    let cursor = from?.cursor ?? '0'
    for (let turn = 0; turn < 20; turn++) {
      const page = await api.redisKeys(wanted, cursor)
      for (const k of page.keys) keys.set(id(k.key), k)
      cursor = page.cursor
      if (cursor === '0' || keys.size - start >= 200) break
    }
    setFound({ keys: [...keys.values()], cursor, pattern: wanted })
  }
  const load = async () => {
    setDatabases(await api.redisDatabases().catch(() => []))
    setName(await api.redisName())
    await search(null)
  }
  useEffect(() => void attempt(load), [])

  // La llave anterior se queda a la vista hasta que llega la nueva: nada parpadea.
  const openKey = async (key: api.Bytes) => {
    setOpen({ key, content: await api.redisRead(key, null) })
    setTab('key')
  }
  /** Vuelve a leer hasta donde se había llegado con «Mostrar más»: guardar no te regresa al principio. */
  async function reread(key: api.Bytes, count: number) {
    let content = await api.redisRead(key, null)
    for (let turn = 0; content.next && content.items.length < count && turn < 20; turn++) {
      const more = await api.redisRead(key, content.next)
      content = { ...more, items: [...content.items, ...more.items], cut: more.cut || content.cut }
    }
    return content
  }
  const change: Change = (key, edit, title, done) => {
    let ok = false
    const had = open && id(open.key) === id(key) ? open.content.items.length : 0
    return attempt(async () => {
      if (!(await confirmed(ask, title, (c) => api.redisEdit(key, edit, c)))) return
      ok = true
      setToast({ kind: 'success', text: done })
      // Quitar el último elemento también borra la llave.
      const content = edit.type === 'delete-key' ? null : await reread(key, had).catch(() => null)
      setOpen(content && { key, content })
      if (!content) {
        setFound((f) => ({ ...f, keys: f.keys.filter((k) => id(k.key) !== id(key)) }))
        // El botón pulsado desaparece: el foco vuelve a la lista de llaves.
        requestAnimationFrame(() => tree.current?.querySelector<HTMLElement>('button')?.focus())
      } else if (!found.keys.some((k) => id(k.key) === id(key))) setFound((f) => ({ ...f, keys: [{ key, kind: content.kind, ttl: content.ttl }, ...f.keys] }))
    }).then(() => ok)
  }
  const run = (e: FormEvent) => {
    e.preventDefault()
    void attempt(async () => {
      const add = (text: string, failed: boolean) => setLog((l) => [{ line, text, failed }, ...l].slice(0, 100))
      try {
        const answer = await confirmed(ask, '¿Ejecutar este comando?', (c) => api.redisRun(line, c))
        if (!answer || answer.done.status !== 'answer') return
        add(answer.done.text, false)
        setLine('')
      } catch (e) {
        add(String(e), true)
      }
    })
  }
  const pick = (text: string) => { setTab('console'); setLine(text) }
  const where = `base ${db} en ${profile.target.host}:${profile.target.port}`
  const choices = [...new Set([...databases.map(([n]) => n), db, ...Array.from({ length: 16 }, (_, i) => i)])].sort((a, b) => a - b)

  return (
    <div className="app nosql" data-env={profile.environment}>
      <header className="topbar">
        <Mark />
        <EnvBadge env={profile.environment} />
        <p className="connection" title={`Redis: ${where}`}><strong>{profile.name}</strong> <span>{where}</span></p>
        <span className={encrypted ? 'tls' : 'tls warn'}><Icon name={encrypted ? 'encrypted' : 'unencrypted'} />{encrypted ? 'Cifrada' : 'Sin cifrar'}</span>
        {readOnly && <button onClick={() => setUnlocking(true)} disabled={busy} title="Permitir escrituras en esta sesión"><Icon name="read-only" />Solo lectura</button>}
        <SettingsButton />
        <button disabled={busy} onClick={() => attempt(async () => { await api.disconnect(); onClose() })}><Icon name="disconnect" />Desconectar</button>
      </header>

      <nav aria-label="Llaves">
        <div className="explorer-top">
          <select aria-label="Base" value={db} disabled={busy} onChange={(e) => {
            const next = Number(e.target.value)
            guard(() => void attempt(async () => {
              await api.redisSelect(next)
              setDb(next)
              setOpen(null)
              await load()
            }))
          }}>
            {choices.map((n) => <option key={n} value={n}>Base {n} ({(databases.find(([d]) => d === n)?.[1] ?? 0).toLocaleString('es-MX')})</option>)}
          </select>
          <form className="search" onSubmit={(e) => { e.preventDefault(); void attempt(() => search(null)) }}>
            <input type="search" aria-label="Patrón de llaves" placeholder="Patrón, como usuario:*" value={pattern} onChange={(e) => setPattern(e.target.value)} spellCheck={false} />
            <button className="square" disabled={busy} aria-label="Buscar" title="Buscar"><Icon name="search" /></button>
          </form>
        </div>
        <div className="tree" ref={tree} aria-busy={busy}>
          <ul>
            {found.keys.map((k) => (
              <li key={id(k.key)}>
                {/* Sin `disabled`: el foco no se pierde al abrir con Enter; `attempt` ya evita dobles clics. */}
                <button aria-current={(open && id(open.key) === id(k.key)) || undefined} title={show(k.key)} onClick={() => guard(() => void attempt(() => openKey(k.key)))}>
                  <Icon name="key" /><span>{show(k.key)}</span> <small>{KINDS[k.kind] ?? k.kind}</small>
                </button>
              </li>
            ))}
          </ul>
          {failed && !busy ? (
            <p className="empty">No se pudo buscar. <button onClick={() => attempt(() => search(null))}><Icon name="refresh" />Reintentar</button></p>
          ) : !found.keys.length && <p className="empty">{busy ? 'Buscando…' : found.cursor === '0' ? 'Ninguna llave coincide.' : 'Todavía nada: sigue buscando.'}</p>}
          {found.cursor !== '0' && <button disabled={busy} onClick={() => attempt(() => search(found))}><Icon name="more" />Buscar más</button>}
        </div>
      </nav>

      <main className="work">
        <Tabs label="Pestañas" panelId="redis-panel" active={tab} onSelect={setTab} tabs={[{ id: 'key', label: 'Llave' }, { id: 'new', label: 'Nueva llave' }, { id: 'console', label: 'Consola' }]} />
        {error && <pre className="error" role="alert">{error}</pre>}
        <div id="redis-panel" role="tabpanel" className="panel">
          <div className="admin">
            {tab === 'console' && (
              <div className="grid-bar">
                <button onClick={() => setPanel('history')}><Icon name="history" />Historial</button>
                <button onClick={() => setPanel('favorites')}><Icon name="favorite" />Favoritos</button>
              </div>
            )}
            <div className="admin-body" tabIndex={0}>
              {/* Las pestañas siguen montadas: cambiar de pestaña no borra lo que escribías. */}
              <div hidden={tab !== 'key'}>
                {open ? <KeyView key={id(open.key)} name={open.key} content={open.content} busy={busy} readOnly={readOnly} change={change} mark={mark} onMore={() => attempt(async () => {
                  const more = await api.redisRead(open.key, open.content.next)
                  setOpen({ key: open.key, content: { ...more, items: [...open.content.items, ...more.items], cut: more.cut || open.content.cut } })
                })} onReload={() => guard(() => void attempt(() => openKey(open.key)))} /> : <p className="empty">Elige una llave para verla.</p>}
              </div>
              <div hidden={tab !== 'new'}>
                <NewKey busy={busy} readOnly={readOnly} onCreate={async (key, edit) => { const ok = await change(key, edit, 'Crear la llave', 'Llave creada.'); if (ok) setTab('key'); return ok }} />
              </div>
              {tab === 'console' && (
                <div className="admin-stack wide">
                  <form onSubmit={run}>
                    <label>Comando de Redis<input autoFocus value={line} onChange={(e) => setLine(e.target.value)} placeholder="GET llave" spellCheck={false} autoComplete="off" /></label>
                    <p className="buttons"><button className="primary" disabled={busy || !line.trim()}><Icon name="run" />Ejecutar</button></p>
                    <p className="hint">Balam clasifica cada comando. En solo lectura se bloquea lo que no conoce; FLUSHALL, CONFIG y otros que afectan a todo el servidor siempre se confirman.</p>
                  </form>
                  <ul className="differences all" aria-live="polite">
                    {log.map((l, i) => <li key={log.length - i}><code>{l.line}</code><pre className={l.failed ? 'failed' : undefined} tabIndex={0}>{l.text}</pre></li>)}
                  </ul>
                </div>
              )}
            </div>
          </div>
        </div>
      </main>

      <footer className="status" role="status">
        {slow ? 'Trabajando…' : error ? <span className="failed">Error</span> : 'Listo'}
        <span className="end" />
        <span>{api.describeSize(found.keys.length, 'llave', 'llaves')}{found.cursor !== '0' && ', hay más'}</span>
      </footer>

      <ConfirmDialog
        open={!!asked}
        title={asked?.title ?? 'Confirmar'}
        env={profile.environment}
        target={where}
        sql={asked?.sql ?? ''}
        action={verb(asked?.title)}
        typeToConfirm={asked?.type_name ?? undefined}
        onCancel={() => asked?.answer(null)}
        onConfirm={(typed) => asked?.answer({ token: asked.token, typed })}
      />
      <ConfirmDialog
        open={unlocking}
        title="Permitir escrituras"
        env={profile.environment}
        target={where}
        sql="Dura hasta que te desconectes."
        action="Permitir escrituras"
        typeToConfirm={profile.critical ? name : undefined}
        onCancel={() => setUnlocking(false)}
        onConfirm={(typed) => { setUnlocking(false); void attempt(async () => { await api.redisAllowWrites(typed); setReadOnly(false) }) }}
      />
      <HistoryDialog open={panel === 'history'} profile={profile} onClose={() => setPanel(null)} onPick={pick} />
      <FavoritesDialog open={panel === 'favorites'} profile={profile} code={line} onClose={() => setPanel(null)} onPick={pick} />
      <Toast message={toast} onClose={closeToast} />
      <Dialog open={!!leaving} title="Hay cambios sin guardar" onClose={() => setLeaving(null)}>
        <p>Estás editando un valor de esta llave. Se perderá si sigues.</p>
        <footer>
          <button data-initial-focus onClick={() => setLeaving(null)}>Seguir editando</button>
          <button className="danger" onClick={() => { const go = leaving!; setLeaving(null); drafts.current.clear(); go() }}>Descartar cambios</button>
        </footer>
      </Dialog>
    </div>
  )
}

type KeyProps = { name: api.Bytes; content: api.RedisContent; busy: boolean; readOnly: boolean; change: Change; mark: Mark; onMore: () => void; onReload: () => void }

const READ_ONLY = 'Solo lectura: usa «Solo lectura» arriba para permitir escrituras'

function KeyView({ name, content, busy, readOnly, change, mark, onMore, onReload }: KeyProps) {
  const { kind, items, size } = content
  const [seconds, setSeconds] = useState('')
  const locked = busy || readOnly
  const why = readOnly ? READ_ONLY : undefined
  const save = (edit: api.RedisEdit) => change(name, edit, `Cambiar ${show(name)}`, 'Guardado.')
  const remove = (item: api.RedisContent['items'][number]) => {
    const at = item.at === null ? '' : show(item.at)
    const edit: api.RedisEdit =
      kind === 'hash' ? { type: 'delete-field', field: item.at! }
      : kind === 'list' ? { type: 'delete-at', index: Number(at), old: item.value }
      : kind === 'stream' ? { type: 'delete-entry', id: at }
      : { type: kind === 'set' ? 'remove' : 'unscore', value: item.value }
    void change(name, edit, `Quitar de ${show(name)}`, 'Quitado.')
  }
  const update = (item: api.RedisContent['items'][number], value: string) => {
    if (kind === 'hash') return save({ type: 'set-field', field: item.at!, old: item.value, value })
    if (kind === 'list') return save({ type: 'set-at', index: Number(show(item.at!)), old: item.value, value })
    return save({ type: 'score', value: item.value, score: Number(value) })
  }
  const heads: Record<string, [string, string]> = { hash: ['Campo', 'Valor'], list: ['Posición', 'Valor'], zset: ['Puntaje', 'Miembro'], stream: ['Entrada', 'Campos'], set: ['', 'Miembro'] }

  return (
    <div className="admin-stack wide">
      <section>
        <h3>{show(name)}</h3>
        <p className="hint">{KINDS[kind] ?? kind} · {size.toLocaleString('es-MX')} {kind === 'string' ? (size === 1 ? 'byte' : 'bytes') : size === 1 ? 'elemento' : 'elementos'} · {describeTtl(content.ttl)}</p>
        <form className="buttons" onSubmit={(e) => { e.preventDefault(); void save({ type: 'ttl', ms: Math.round(Number(seconds) * 1000) }).then((ok) => ok && setSeconds('')) }}>
          <button type="button" disabled={busy} onClick={onReload}><Icon name="refresh" />Actualizar</button>
          <input type="number" min={1} required aria-label="Segundos para vencer" placeholder="Segundos para vencer" value={seconds} onChange={(e) => setSeconds(e.target.value)} />
          <button disabled={locked} title={why}>Cambiar vencimiento</button>
          {content.ttl !== null && <button type="button" disabled={locked} title={why} onClick={() => save({ type: 'ttl', ms: null })}>Que no venza</button>}
          <button type="button" className="danger-quiet push-right" disabled={locked} title={why} onClick={() => change(name, { type: 'delete-key' }, `Eliminar ${show(name)}`, 'Llave eliminada.')}><Icon name="delete" />Eliminar llave</button>
        </form>
        {content.cut && <p className="notice warning"><Icon name="warning" /><span>Es demasiado grande para mostrarse completo, así que esa parte no se puede editar aquí.</span></p>}
      </section>
      {kind === 'string' && items[0] && <StringForm key={id(items[0].value)} value={items[0].value} disabled={locked || content.cut} why={why} mark={mark} onSave={(value) => save({ type: 'set-string', old: items[0].value, value })} />}
      {kind !== 'string' && (
        <>
          <AddForm kind={kind} disabled={locked} why={why} onAdd={save} />
          <section>
            <div className="scroll tall" tabIndex={0}>
              <table className="admin-table">
                <thead><tr>{kind !== 'set' && <th scope="col">{heads[kind]?.[0]}</th>}<th scope="col">{heads[kind]?.[1]}</th><th scope="col">Acciones</th></tr></thead>
                <tbody>
                  {items.map((item, i) => (
                    <Row key={`${i}.${item.at === null ? '' : id(item.at)}.${id(item.value)}`} id={`${i}`} mark={mark} why={why} item={item} kind={kind} disabled={locked || (content.cut && isText(item.value) && item.value.startsWith('(demasiado grande:'))} onSave={(v) => update(item, v)} onRemove={() => remove(item)} />
                  ))}
                </tbody>
              </table>
            </div>
            {content.next && <p className="buttons"><button disabled={busy} onClick={onMore}><Icon name="more" />Mostrar más</button></p>}
          </section>
        </>
      )}
    </div>
  )
}

function StringForm({ value, disabled, why, mark, onSave }: { value: api.Bytes; disabled: boolean; why?: string; mark: Mark; onSave: (v: string) => void }) {
  const [draft, setDraft] = useState(show(value))
  useEffect(() => { mark('string', draft !== show(value)); return () => mark('string', false) }, [draft])
  return (
    <form onSubmit={(e) => { e.preventDefault(); onSave(draft) }}>
      <label>Valor<textarea rows={12} value={draft} readOnly={disabled || !isText(value)} onChange={(e) => setDraft(e.target.value)} spellCheck={false} /></label>
      {isText(value) ? <p className="hint">Guardar conserva el vencimiento.</p> : <p className="hint">Son datos binarios: se ven en hexadecimal y solo se cambian desde la consola.</p>}
      <p className="buttons"><button className="primary" disabled={disabled || !isText(value) || draft === value} title={why}>Guardar</button></p>
    </form>
  )
}

type RowProps = { id: string; mark: Mark; why?: string; item: api.RedisContent['items'][number]; kind: string; disabled: boolean; onSave: (v: string) => Promise<boolean>; onRemove: () => void }

function Row({ id: rowId, mark, why, item, kind, disabled, onSave, onRemove }: RowProps) {
  const current = kind === 'zset' ? show(item.at!) : show(item.value)
  const [draft, setDraft] = useState<string | null>(null)
  useEffect(() => { mark(rowId, draft !== null && draft !== current); return () => mark(rowId, false) }, [draft])
  const editable = kind === 'zset' || ((kind === 'hash' || kind === 'list') && isText(item.value))
  const invalid = draft === null || draft === current || (kind === 'zset' && (!draft.trim() || Number.isNaN(Number(draft))))
  const field = draft === null ? null : (
    // Un área de texto: un campo de una línea borraría los saltos. Como en la tabla: Esc cancela y Ctrl+Enter guarda.
    <textarea rows={2} autoFocus aria-label="Valor nuevo" value={draft} onChange={(e) => setDraft(e.target.value)} spellCheck={false}
      onKeyDown={(e) => {
        if (e.key === 'Escape') { e.stopPropagation(); setDraft(null) }
        if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) { e.preventDefault(); if (!disabled && !invalid) void onSave(draft) }
      }} />
  )
  return (
    <tr>
      {kind !== 'set' && <td title={item.at === null ? '' : show(item.at)}>{kind === 'zset' && field ? field : item.at === null ? '' : show(item.at)}</td>}
      <td title={show(item.value)}>{kind !== 'zset' && field ? field : show(item.value)}</td>
      <td>
        <span className="buttons">
          {draft === null ? (
            <>
              {editable && <button disabled={disabled} title={why} onClick={() => setDraft(current)}>Editar</button>}
              {/* Lejos de Editar: lo frecuente no queda junto a lo que borra. */}
              {editable && <span className="gap" />}
              <button className="danger-quiet" disabled={disabled} title={why} onClick={onRemove}>Quitar</button>
            </>
          ) : (
            <>
              <button className="primary" disabled={disabled || invalid} title="Ctrl+Enter" onClick={() => void onSave(draft)}>Guardar</button>
              <button onClick={() => setDraft(null)}>Cancelar</button>
            </>
          )}
        </span>
      </td>
    </tr>
  )
}

/** Lo que agrega un elemento, según el tipo. */
function AddForm({ kind, disabled, why, onAdd }: { kind: string; disabled: boolean; why?: string; onAdd: (edit: api.RedisEdit) => Promise<boolean> }) {
  const [at, setAt] = useState('')
  const [value, setValue] = useState('')
  const [front, setFront] = useState(false)
  const needsAt = kind === 'hash' || kind === 'zset' || kind === 'stream'
  const submit = (e: FormEvent) => {
    e.preventDefault()
    void onAdd(
      kind === 'hash' ? { type: 'set-field', field: at, old: null, value }
      : kind === 'list' ? { type: 'push', value, front }
      : kind === 'set' ? { type: 'add', value }
      : kind === 'zset' ? { type: 'score', value, score: Number(at) }
      : { type: 'add-entry', fields: [[at, value]] },
    // Agregado: los campos se limpian para que un segundo Enter no lo repita.
    ).then((ok) => { if (ok) { setAt(''); setValue('') } })
  }
  return (
    <form onSubmit={submit}>
      <div className="pair">
        {needsAt && <label>{kind === 'zset' ? 'Puntaje' : 'Campo'}<input required type={kind === 'zset' ? 'number' : 'text'} step="any" value={at} onChange={(e) => setAt(e.target.value)} spellCheck={false} /></label>}
        <label>{kind === 'set' || kind === 'zset' ? 'Miembro' : 'Valor'}<input value={value} onChange={(e) => setValue(e.target.value)} spellCheck={false} /></label>
      </div>
      {kind === 'list' && <label className="check"><input type="checkbox" checked={front} onChange={(e) => setFront(e.target.checked)} />Al principio de la lista</label>}
      <p className="buttons"><button disabled={disabled} title={why}><Icon name="add" />Agregar</button></p>
    </form>
  )
}

function NewKey({ busy, readOnly, onCreate }: { busy: boolean; readOnly: boolean; onCreate: (key: string, edit: api.RedisEdit) => Promise<boolean> }) {
  const [key, setKey] = useState('')
  const [kind, setKind] = useState('string')
  const [value, setValue] = useState('')
  const why = readOnly ? READ_ONLY : !key ? 'Escribe un nombre' : undefined
  return (
    <div className="admin-stack">
      <section>
        <h3>Nueva llave</h3>
        <label>Nombre<input value={key} onChange={(e) => setKey(e.target.value)} spellCheck={false} /></label>
        <label>Tipo
          <select value={kind} onChange={(e) => setKind(e.target.value)}>{Object.entries(KINDS).map(([k, label]) => <option key={k} value={k}>{label}</option>)}</select>
        </label>
        {kind !== 'string' && <p className="hint">Se crea con su primer elemento. Si la llave ya existe y es del mismo tipo, el elemento se le agrega.</p>}
      </section>
      {kind === 'string' ? (
        <form onSubmit={(e) => { e.preventDefault(); void onCreate(key, { type: 'set-string', old: null, value }).then((ok) => { if (ok) { setKey(''); setValue('') } }) }}>
          <label>Valor<textarea rows={6} value={value} onChange={(e) => setValue(e.target.value)} spellCheck={false} /></label>
          <p className="buttons"><button className="primary" disabled={busy || readOnly || !key} title={why}>Crear</button></p>
        </form>
      ) : <AddForm key={kind} kind={kind} disabled={busy || readOnly || !key} why={why} onAdd={async (edit) => { const ok = await onCreate(key, edit); if (ok) setKey(''); return ok }} />}
    </div>
  )
}
