import { useEffect, useRef, useState, type FormEvent, type KeyboardEvent } from 'react'
import * as api from './api'
import iconLicense from './assets/icons/LICENSE?raw'
import sansLicense from './assets/licenses/ibm-plex-sans.txt?raw'
import monoLicense from './assets/licenses/jetbrains-mono.txt?raw'
import { Dialog } from './design/Dialog'
import { EnvBadge, ENVIRONMENTS, type Environment } from './design/EnvBadge'
import { Icon, Mark } from './design/Icon'
import { ProfileForm } from './ProfileForm'
import { SettingsButton } from './Settings'
import { useSlow } from './design/useSlow'
import { SshPrompt } from './SshPrompt'
import { TeamDialog } from './TeamDialog'

const blank = (): api.AnyProfile => ({
  id: '',
  name: '',
  environment: 'local',
  target: {
    engine: 'postgres',
    host: 'localhost',
    port: 5432,
    user: '',
    database: '',
    tls: { mode: 'preferred', ca: null, cert: null, key: null },
    timeout_secs: 10,
    ssh: null,
  },
  read_only: false,
  critical: false,
  history: true,
  allow_plain: false,
  team: null,
})

type Props = { onConnected: (profile: api.AnyProfile, encrypted: boolean | null) => Promise<void> }
type Notice = { kind: 'success' | 'warning' | 'error'; text: string }
type Asking = { profile: api.AnyProfile; reason: string | null; go: (password: string) => void }
type Doing = 'connect' | 'test' | 'save' | 'other'

/** Sin acentos ni mayúsculas: «produccion» encuentra «Producción». */
export const fold = (text: string) => text.normalize('NFD').replace(/\p{Diacritic}/gu, '').toLowerCase()

/** Quita los espacios de los bordes, que nunca son parte de un servidor, usuario o nombre. */
function tidy(p: api.AnyProfile): api.AnyProfile {
  const t = p.target
  const target = t.engine === 'sqlite'
    ? { ...t, path: t.path.trim() }
    : { ...t, host: t.host.trim(), user: t.user.trim(), database: t.database.trim(), ssh: t.ssh && { ...t.ssh, host: t.ssh.host.trim(), user: t.ssh.user.trim() } }
  return { ...p, name: p.name.trim(), target: target as api.Place }
}

const LAST = 'balam.last-profile'
function remembered() {
  try { return localStorage.getItem(LAST) } catch { return null }
}
function remember(id: string) {
  try { localStorage.setItem(LAST, id) } catch { /* sin almacenamiento, no pasa nada */ }
}

export function Profiles({ onConnected }: Props) {
  // `null` mientras carga: así no se ve un «aún no hay conexiones» falso.
  const [profiles, setProfiles] = useState<api.AnyProfile[] | null>(null)
  const [draft, setDraft] = useState(blank)
  // Lo guardado, para saber si hay cambios sin guardar.
  const [original, setOriginal] = useState(blank)
  const [editing, setEditing] = useState(true)
  const [leaving, setLeaving] = useState<(() => void) | null>(null)
  const [password, setPassword] = useState('')
  const [sshSecret, setSshSecret] = useState('')
  const [keep, setKeep] = useState(true)
  const [search, setSearch] = useState('')
  const [busy, setBusy] = useState<Doing | null>(null)
  const searchBox = useRef<HTMLInputElement>(null)
  const main = useRef<HTMLElement>(null)
  // Adónde va el foco cuando el botón pulsado desaparece al cambiar de vista.
  const focusNext = useRef<'form' | 'summary' | null>(null)
  const [notice, setNotice] = useState<Notice | null>(null)
  const [asking, setAsking] = useState<Asking | null>(null)
  const [deleting, setDeleting] = useState(false)
  const [teamOpen, setTeamOpen] = useState(false)
  const [team, setTeam] = useState<api.Team | null>(null)
  const [licenses, setLicenses] = useState(false)
  const [failed, setFailed] = useState<api.AutoStatus[]>([])

  const fail = (e: unknown) => setNotice({ kind: 'error', text: String(e) })
  const reloadTeam = () => api.getTeam().then(setTeam).catch(fail)
  const reload = () => api.listProfiles().then((all) => { setProfiles(all); return all }).catch((e) => { setProfiles([]); fail(e); return [] })

  useEffect(() => {
    // Vuelve a la última conexión usada: es casi siempre la que sigue.
    void reload().then((all) => {
      const last = all.find((p) => p.id === remembered())
      if (last) show(last)
      if (all.length) searchBox.current?.focus()
    })
    void reloadTeam()
    // Un respaldo que falló de noche se ve al abrir Balam.
    api.autoBackups().then((all) => setFailed(all.filter((s) => s.problem))).catch(fail)
    // Al volver a la ventana se revisa si el archivo del equipo cambió.
    addEventListener('focus', reloadTeam)
    return () => removeEventListener('focus', reloadTeam)
  }, [])

  async function attempt(action: () => Promise<void>, doing: Doing = 'other') {
    if (busy) return
    setBusy(doing)
    setNotice(null)
    try {
      await action()
    } catch (e) {
      fail(e)
    } finally {
      setBusy(null)
    }
  }

  // El aviso puede quedar fuera de la vista en un formulario largo.
  const noticeBox = useRef<HTMLParagraphElement>(null)
  useEffect(() => noticeBox.current?.scrollIntoView({ block: 'nearest' }), [notice])
  useEffect(() => {
    const to = focusNext.current
    if (!to) return
    focusNext.current = null
    const selector = to === 'form' ? 'form input:not([type=hidden]), form select' : '.summary .primary'
    main.current?.querySelector<HTMLElement>(selector)?.focus()
  })
  const slow = useSlow(!!busy)

  const dirty = JSON.stringify(draft) !== JSON.stringify(original) || !!password || !!sshSecret

  function show(profile: api.AnyProfile) {
    setDraft(profile)
    setOriginal(profile)
    setEditing(!profile.id)
    setPassword('')
    setSshSecret('')
    setNotice(null)
  }

  /** Cambiar de conexión no borra en silencio lo que estabas escribiendo. */
  function select(profile: api.AnyProfile) {
    if (profile.id && profile.id === draft.id && !dirty) return
    if (dirty) return setLeaving(() => () => show(profile))
    show(profile)
  }

  async function save() {
    const saved = await api.saveProfile(tidy(draft), keep && password ? password : null, keep && sshSecret ? sshSecret : null)
    setDraft(saved.profile)
    setOriginal(saved.profile)
    if (saved.warning) setNotice({ kind: 'warning', text: saved.warning })
    await reload()
    void reloadTeam()
    return saved
  }

  async function open(profile: api.AnyProfile, typed: string | null, secret: string | null) {
    const result = await api.connect(profile.id, typed, secret)
    if (result.status === 'connected') {
      remember(profile.id)
      return onConnected(profile, result.encrypted)
    }
    setAsking({ profile, reason: result.reason, go: (p) => attempt(() => open(profile, p, secret), 'connect') })
  }

  async function test(typed: string | null) {
    const result = await api.testConnection(tidy(draft), typed, sshSecret || null)
    if (result.status === 'needs-password') {
      return setAsking({ profile: draft, reason: result.reason, go: (p) => attempt(() => test(p), 'test') })
    }
    const how = { true: ' Cifrada.', false: ' Sin cifrar.', null: '' }[String(result.encrypted)]
    setNotice({ kind: result.encrypted === false ? 'warning' : 'success', text: `La conexión funciona.${how}` })
  }

  const matches = (profiles ?? []).filter((p) => fold(`${p.name} ${api.describeTarget(p.target)}`).includes(fold(search.trim())))
  const pending = team?.changes.length ?? 0
  const connect = (p: api.AnyProfile) => attempt(() => open(p, null, null), 'connect')
  /** Desde la lista: muestra la conexión (así el error sale bajo ella) y no pierde un borrador. */
  function connectTo(p: api.AnyProfile) {
    const go = () => { show(p); void connect(p) }
    if (dirty) setLeaving(() => go)
    else go()
  }

  function onSearchKey(e: KeyboardEvent) {
    if (e.key !== 'Enter' || !matches.length) return
    e.preventDefault()
    // Con una sola coincidencia se conecta; con varias, se elige la primera.
    if (matches.length === 1) connectTo(matches[0])
    else select(matches[0])
  }

  const label = { connect: 'Conectando…', test: 'Probando…', save: 'Guardando…', other: 'Trabajando…' }

  return (
    <div className="profiles">
      <aside aria-label="Conexiones guardadas">
        <header><Mark /><h1>Balam</h1><SettingsButton /></header>
        <div className="search">
          <input ref={searchBox} type="search" aria-label="Buscar conexión" placeholder="Buscar conexión" value={search} onChange={(e) => setSearch(e.target.value)} onKeyDown={onSearchKey} title="Enter conecta si solo hay una coincidencia" />
          <button className="square" onClick={() => select(blank())} aria-label="Nueva conexión" title="Nueva conexión"><Icon name="add" /></button>
        </div>
        <div className="alerts">
          {failed.map((s) => (
            <p key={s.plan.profile} role="alert" className="notice warning">
              <Icon name="warning" />
              <span>Respaldo automático de <strong>{profiles?.find((p) => p.id === s.plan.profile)?.name ?? s.plan.profile}</strong>: {s.problem}</span>
              <button className="square quiet" onClick={() => setFailed(failed.filter((f) => f !== s))} aria-label="Cerrar aviso" title="Cerrar aviso"><Icon name="close" /></button>
            </p>
          ))}
        </div>
        <div className="tree" aria-busy={profiles === null}>
          {(Object.keys(ENVIRONMENTS) as Environment[]).map((env) => {
            const items = matches.filter((p) => p.environment === env)
            return items.length > 0 && (
              <section key={env} aria-label={ENVIRONMENTS[env]}>
                <h2><EnvBadge env={env} /></h2>
                <ul>
                  {items.map((p) => (
                    <li key={p.id}>
                      <button
                        aria-current={p.id === draft.id || undefined}
                        title={`${api.describeTarget(p.target)}\nDoble clic o Enter para conectar`}
                        onClick={() => select(p)}
                        onDoubleClick={() => connectTo(p)}
                        onKeyDown={(e) => {
                          if (e.key !== 'Enter') return
                          e.preventDefault()
                          connectTo(p)
                        }}
                      >
                        <Icon name={p.team ? 'users' : 'database'} /><span>{p.name}</span>
                      </button>
                    </li>
                  ))}
                </ul>
              </section>
            )
          })}
          {profiles === null && <p className="empty">Cargando…</p>}
          {profiles !== null && matches.length === 0 && (
            <p className="empty">{profiles.length ? 'Ninguna conexión coincide.' : 'Aún no hay conexiones guardadas. Llena el formulario para crear la primera.'}</p>
          )}
        </div>
        <footer>
          <button onClick={() => setTeamOpen(true)}>
            <Icon name="users" />Equipo{pending > 0 && ` (${pending} por revisar)`}
          </button>
          <button className="link" onClick={() => setLicenses(true)}>Licencias</button>
        </footer>
      </aside>

      <main ref={main}>
        {!editing && draft.id ? (
          <section className="connect summary" aria-busy={!!busy} aria-labelledby="summary-title">
            <header>
              <h1 id="summary-title" title={draft.name}>{draft.name}</h1>
              <button type="button" onClick={() => { focusNext.current = 'form'; setEditing(true) }}><Icon name="edit" />Editar</button>
              <button type="button" onClick={() => { focusNext.current = 'form'; show({ ...draft, id: '', name: `${draft.name} (copia)`, team: null }) }}><Icon name="copy" />Duplicar</button>
            </header>
            <dl>
              <dt>Entorno</dt><dd><EnvBadge env={draft.environment} /></dd>
              <dt>Motor</dt><dd>{api.ENGINES[draft.target.engine]}</dd>
              <dt>Destino</dt><dd><code>{api.describeTarget(draft.target)}</code></dd>
              {draft.target.engine !== 'sqlite' && draft.target.user && <><dt>Usuario</dt><dd><code>{draft.target.user}</code></dd></>}
              {draft.target.engine !== 'sqlite' && draft.target.ssh && <><dt>Acceso</dt><dd>Por SSH, <code>{draft.target.ssh.user}@{draft.target.ssh.host}</code></dd></>}
              <dt>Protecciones</dt>
              <dd>{[draft.read_only && 'Solo lectura', draft.critical && 'Confirma cada escritura', !draft.history && 'Sin historial'].filter(Boolean).join(' · ') || 'Ninguna'}</dd>
            </dl>
            {notice && <p ref={noticeBox} className={`notice ${notice.kind}`} role={notice.kind === 'error' ? 'alert' : 'status'}><Icon name={notice.kind} /><span>{notice.text}</span></p>}
            <footer className="actions">
              <button type="button" className="danger-quiet push-left" disabled={!!busy} onClick={() => setDeleting(true)}><Icon name="delete" />Eliminar</button>
              <button type="button" disabled={!!busy} onClick={() => attempt(() => test(null), 'test')}>{busy === 'test' && slow ? label.test : 'Probar conexión'}</button>
              <button type="button" className="primary" disabled={!!busy} onClick={() => connect(draft)}>
                <Icon name="connect" />{busy === 'connect' && slow ? label.connect : 'Conectar'}
              </button>
            </footer>
          </section>
        ) : (
          <form
            className="connect"
            aria-busy={!!busy}
            onSubmit={(e: FormEvent) => {
              e.preventDefault()
              void attempt(async () => open((await save()).profile, password || null, sshSecret || null), 'connect')
            }}
          >
            <header>
              <h1>{draft.id ? `Editar ${draft.name || 'conexión'}` : 'Nueva conexión'}</h1>
            </header>
            <ProfileForm
              profile={draft}
              onChange={setDraft}
              password={password}
              onPassword={setPassword}
              sshSecret={sshSecret}
              onSshSecret={setSshSecret}
              remember={keep}
              onRemember={setKeep}
            />
            {notice && <p ref={noticeBox} className={`notice ${notice.kind}`} role={notice.kind === 'error' ? 'alert' : 'status'}><Icon name={notice.kind} /><span>{notice.text}</span></p>}
            <footer className="actions sticky">
              {draft.id && (
                <button type="button" className="push-left" disabled={!!busy} onClick={() => { focusNext.current = 'summary'; show(original) }}>Descartar cambios</button>
              )}
              <button type="button" disabled={!!busy} onClick={(e) => e.currentTarget.form!.reportValidity() && attempt(() => test(password || null), 'test')}>
                {busy === 'test' && slow ? label.test : 'Probar conexión'}
              </button>
              <button
                type="button"
                disabled={!!busy}
                onClick={(e) => e.currentTarget.form!.reportValidity() && attempt(async () => {
                  const saved = await save()
                  if (!saved.warning) setNotice({ kind: 'success', text: 'Conexión guardada.' })
                  if (keep) { setPassword(''); setSshSecret('') }
                  focusNext.current = 'summary'
                  setEditing(false)
                }, 'save')}
              >
                {busy === 'save' && slow ? label.save : 'Guardar'}
              </button>
              <button className="primary" disabled={!!busy}><Icon name="connect" />{busy === 'connect' && slow ? label.connect : 'Guardar y conectar'}</button>
            </footer>
          </form>
        )}
      </main>

      <SshPrompt />
      <PasswordDialog asking={asking} onClose={() => setAsking(null)} />
      <Dialog open={!!leaving} title="Hay cambios sin guardar" onClose={() => setLeaving(null)}>
        <p>Los cambios de “{draft.name || 'la conexión nueva'}” se perderán si sigues.</p>
        <footer>
          <button data-initial-focus onClick={() => setLeaving(null)}>Seguir editando</button>
          <button className="danger" onClick={() => { const go = leaving!; setLeaving(null); go() }}>Descartar cambios</button>
        </footer>
      </Dialog>
      <Dialog open={deleting} title={`Eliminar “${draft.name}”`} onClose={() => setDeleting(false)}>
        <p>Se borran el perfil y sus contraseñas del llavero. La base de datos no cambia.</p>
        <footer>
          <button data-initial-focus onClick={() => setDeleting(false)}>Cancelar</button>
          <button
            className="danger"
            onClick={() => {
              setDeleting(false)
              void attempt(async () => {
                const warning = await api.deleteProfile(draft.id)
                show(blank())
                if (warning) setNotice({ kind: 'warning', text: warning })
                await reload()
                void reloadTeam()
              })
            }}
          >
            <Icon name="delete" />Eliminar perfil
          </button>
        </footer>
      </Dialog>
      <TeamDialog open={teamOpen} profiles={profiles ?? []} team={team} onClose={() => setTeamOpen(false)} onChanged={() => {
        // Refresca la conexión abierta solo si no hay nada sin guardar en ella.
        void reload().then((all) => { if (!dirty) show(all.find((p) => p.id === draft.id) ?? blank()) })
        void reloadTeam()
      }} />
      <Dialog open={licenses} title="Licencias" onClose={() => setLicenses(false)}>
        <pre className="licenses" tabIndex={0}>{`Iconos: Lucide\n\n${iconLicense}\n\nIBM Plex Sans\n\n${sansLicense}\n\nJetBrains Mono\n\n${monoLicense}`}</pre>
        <footer><button data-initial-focus onClick={() => setLicenses(false)}>Cerrar</button></footer>
      </Dialog>
    </div>
  )
}

function PasswordDialog({ asking, onClose }: { asking: Asking | null; onClose: () => void }) {
  return (
    <Dialog open={!!asking} title={`Contraseña de ${asking?.profile.name || 'la conexión'}`} onClose={onClose}>
      <form
        onSubmit={(e) => {
          e.preventDefault()
          const typed = String(new FormData(e.currentTarget).get('password') ?? '')
          onClose()
          asking!.go(typed)
        }}
      >
        {asking && <p className="confirm-target"><EnvBadge env={asking.profile.environment} /><code>{api.describeTarget(asking.profile.target)}</code></p>}
        {asking?.reason && <p className="notice warning"><Icon name="warning" /><span>{asking.reason}</span></p>}
        <label>Se usará solo para esta conexión<input data-initial-focus name="password" type="password" /></label>
        <footer>
          <button type="button" onClick={onClose}>Cancelar</button>
          <button className="primary">Continuar</button>
        </footer>
      </form>
    </Dialog>
  )
}
