import { useState } from 'react'
import * as api from './api'
import { ENVIRONMENTS, type Environment } from './design/EnvBadge'
import { Icon } from './design/Icon'

const PORTS = { postgres: 5432, mysql: 3306, mssql: 1433, mongo: 27017, redis: 6379 }
const NO_CLUSTER: api.Cluster = { srv: false, others: [], auth_source: '' }

type Props = {
  profile: api.AnyProfile
  onChange: (p: api.AnyProfile) => void
  password: string
  onPassword: (p: string) => void
  sshSecret: string
  onSshSecret: (s: string) => void
  remember: boolean
  onRemember: (r: boolean) => void
}

export function ProfileForm({ profile, onChange, password, onPassword, sshSecret, onSshSecret, remember, onRemember }: Props) {
  const { target } = profile
  const set = (change: Partial<api.AnyProfile>) => onChange({ ...profile, ...change })
  const setServer = (change: Partial<api.Server>) => set({ target: { ...target, ...change } as api.Place })
  const server = target.engine === 'sqlite' ? null : target
  const [raised, setRaised] = useState(false)

  function setEnvironment(environment: Environment) {
    setRaised(environment === 'production')
    if (environment !== 'production') return set({ environment })
    set({
      environment,
      read_only: true,
      critical: true,
      target: server ? { ...server, tls: { ...server.tls, mode: 'verify-full' } } : target,
    })
  }

  function setEngine(engine: api.Kind) {
    if (engine === 'sqlite') return set({ target: { engine, path: '' } })
    const plain = engine === 'redis' || engine === 'mongo'
    set({
      target: {
        host: 'localhost',
        user: '',
        timeout_secs: 10,
        ssh: null,
        tls: { mode: profile.environment === 'production' ? 'verify-full' : plain ? 'disabled' : 'preferred', ca: null, cert: null, key: null },
        ...server,
        // En Redis la base es un número: lo que hubiera de otro motor no sirve.
        database: engine === 'redis' ? '0' : target.engine === 'redis' ? '' : (server?.database ?? ''),
        engine,
        ...(engine === 'mongo' && { cluster: NO_CLUSTER }),
        port: PORTS[engine],
        // SQL Server no sabe verificar solo la CA.
        ...(plain && server?.tls.mode === 'preferred' && { tls: { ...server.tls, mode: 'disabled' as const } }),
        ...(engine === 'mssql' && server?.tls.mode === 'verify-ca' && { tls: { ...server.tls, mode: 'verify-full' as const } }),
      } as api.Place,
    })
  }

  const noSql = target.engine === 'redis' || target.engine === 'mongo'
  const warnings = weakPoints(profile)

  return (
    <>
      <label>Nombre<input value={profile.name} onChange={(e) => set({ name: e.target.value })} required /></label>
      <fieldset className="choices">
        <legend>Entorno</legend>
        {(Object.keys(ENVIRONMENTS) as Environment[]).map((id) => (
          <label key={id} className={`choice-${id}`}>
            <input type="radio" name="environment" checked={profile.environment === id} onChange={() => setEnvironment(id)} />
            <span className="choice"><Icon name={`env-${id}`} />{ENVIRONMENTS[id]}</span>
          </label>
        ))}
      </fieldset>
      {raised && (
        <p className="notice info" role="status">
          <Icon name="info" />
          <span>Para producción se activaron solo lectura, confirmar cada escritura{server ? ' y TLS que verifica la CA y el servidor' : ''}. Puedes cambiarlos abajo.</span>
        </p>
      )}
      <fieldset className="choices">
        <legend>Motor</legend>
        {(Object.keys(api.ENGINES) as api.Kind[]).map((id) => (
          <label key={id}>
            <input type="radio" name="engine" checked={target.engine === id} onChange={() => setEngine(id)} />
            {api.ENGINES[id]}
          </label>
        ))}
      </fieldset>

      {target.engine === 'sqlite' ? (
        <FileField label="Archivo" value={target.path} required onChange={(path) => set({ target: { engine: 'sqlite', path: path ?? '' } })} />
      ) : (
        <>
          {target.engine === 'mongo' && <MongoUri onParsed={(t, secret) => { setServer({ ...t, ssh: target.ssh, timeout_secs: target.timeout_secs, tls: { ...target.tls, mode: t.tls.mode } }); onPassword(secret) }} />}
          <div className="row">
            <label>Servidor<input
                value={target.host}
                onChange={(e) => setServer({ host: e.target.value })}
                onPaste={(e) => {
                  // «servidor:5432» pegado de otro lado: el puerto va a su campo.
                  const found = /^\s*([^\s:/\\]+):(\d{1,5})\s*$/.exec(e.clipboardData.getData('text'))
                  if (!found || +found[2] > 65535) return
                  e.preventDefault()
                  setServer({ host: found[1], port: +found[2] })
                }}
                spellCheck={false}
                required
              /></label>
            <label>
              Puerto
              <input type="number" min={1} max={65535} value={target.port || ''} onChange={(e) => setServer({ port: e.target.valueAsNumber || 0 })} required />
            </label>
          </div>
          {target.engine === 'mongo' && <ClusterFields cluster={target.cluster} onChange={(cluster) => setServer({ cluster } as Partial<api.Server>)} />}
          {target.engine === 'mssql' && (
            <p className="hint">Para una instancia con nombre escribe <code>servidor\instancia</code>: el puerto se busca solo. Por SSH escribe el puerto de la instancia.</p>
          )}
          <label>{target.engine === 'redis' ? 'Número de base' : target.engine === 'mongo' ? 'Base de datos (opcional)' : 'Base de datos'}<input inputMode={target.engine === 'redis' ? 'numeric' : undefined} pattern={target.engine === 'redis' ? '[0-9]+' : undefined} value={target.database} onChange={(e) => setServer({ database: e.target.value })} spellCheck={false} required={target.engine !== 'mongo'} /></label>
          <div className="pair">
            <label>Usuario{noSql && ' (opcional)'}<input value={target.user} onChange={(e) => setServer({ user: e.target.value })} spellCheck={false} autoComplete="off" required={!noSql} /></label>
            <label>
              Contraseña
              <input type="password" value={password} onChange={(e) => onPassword(e.target.value)} placeholder={profile.id ? 'Sin cambios' : ''} autoComplete="new-password" />
            </label>
          </div>
          <label className="check">
            <input type="checkbox" checked={remember} onChange={(e) => onRemember(e.target.checked)} />
            Guardar las contraseñas en el llavero del sistema
          </label>
          <SshFields ssh={target.ssh} onChange={(ssh) => setServer({ ssh })} secret={sshSecret} onSecret={onSshSecret} saved={!!profile.id} />
        </>
      )}

      <fieldset className="checks">
        <legend>Protecciones</legend>
        <label className="check">
          <input type="checkbox" checked={profile.read_only} onChange={(e) => set({ read_only: e.target.checked })} />
          Abrir en solo lectura
        </label>
        <label className="check">
          <input type="checkbox" checked={profile.critical} onChange={(e) => set({ critical: e.target.checked })} />
          Confirmar cada escritura
        </label>
        <label className="check">
          <input type="checkbox" checked={profile.history} onChange={(e) => set({ history: e.target.checked })} />
          Guardar el historial de consultas en esta computadora
        </label>
        {noSql && profile.environment === 'production' && !target.ssh && target.tls.mode === 'disabled' && (
          <label className="check">
            <input type="checkbox" checked={profile.allow_plain} onChange={(e) => set({ allow_plain: e.target.checked })} />
            Aceptar producción sin SSH ni TLS: la contraseña viaja sin cifrar
          </label>
        )}
        <p className="hint">
          El historial guarda el SQL tal como lo escribes, con los datos que contenga. Solo lectura evita descuidos, pero una función del servidor puede tener efectos que Balam no ve. Un usuario con permisos limitados es la mejor defensa.
        </p>
      </fieldset>

      {server && (
        <details>
          <summary>Cifrado y tiempo de espera</summary>
          <label>
            TLS
            <select value={server.tls.mode} onChange={(e) => setServer({ tls: { ...server.tls, mode: e.target.value as api.TlsMode } })}>
              {(Object.keys(api.TLS_MODES) as api.TlsMode[]).filter((id) => (target.engine !== 'mssql' || id !== 'verify-ca') && (!noSql || id !== 'preferred' || server.tls.mode === id)).map((id) => <option key={id} value={id}>{api.TLS_MODES[id]}</option>)}
            </select>
          </label>
          <FileField label="Certificado de la CA (opcional)" value={server.tls.ca} onChange={(ca) => setServer({ tls: { ...server.tls, ca } })} />
          {(target.engine !== 'mongo' || server.tls.cert || server.tls.key) && <>
          <FileField label="Certificado de cliente (opcional)" value={server.tls.cert} onChange={(cert) => setServer({ tls: { ...server.tls, cert } })} />
          <FileField label="Llave del cliente (opcional)" value={server.tls.key} onChange={(key) => setServer({ tls: { ...server.tls, key } })} />
          </>}
          {target.engine === 'mongo' && <p className="hint">MongoDB todavía no admite certificado de cliente en Balam.</p>}
          <label>
            Segundos de espera al conectar
            <input type="number" min={1} max={300} value={server.timeout_secs || ''} onChange={(e) => setServer({ timeout_secs: e.target.valueAsNumber || 0 })} required />
          </label>
        </details>
      )}
      {warnings.map((w) => <p key={w} className="notice warning" role="status"><Icon name="warning" /><span>{w}</span></p>)}
    </>
  )
}

function MongoUri({ onParsed }: { onParsed: (target: api.Server & { cluster: api.Cluster }, password: string) => void }) {
  const [uri, setUri] = useState('')
  const [note, setNote] = useState<{ error: boolean; text: string } | null>(null)
  async function fill() {
    try {
      const { target, password, ignored } = await api.parseMongoUri(uri)
      onParsed(target, password)
      // La URI trae la contraseña: no se queda en pantalla.
      setUri('')
      setNote({ error: false, text: ignored.length ? `Listo. Balam no usa estas opciones: ${ignored.join(', ')}.` : 'Listo. Revisa los datos.' })
    } catch (e) {
      setNote({ error: true, text: String(e) })
    }
  }
  return (
    <>
      <div className="file">
        <label>Pegar una URI (opcional)<input type="password" value={uri} onChange={(e) => setUri(e.target.value)} placeholder="mongodb:// o mongodb+srv://" spellCheck={false} autoComplete="off"
          // Enter aquí llena el formulario; no lo envía.
          onKeyDown={(e) => { if (e.key === 'Enter') { e.preventDefault(); if (uri.trim()) void fill() } }} /></label>
        <button type="button" disabled={!uri.trim()} onClick={fill}>Llenar</button>
      </div>
      {note && <p className={note.error ? 'notice error' : 'hint'} role="status">{note.text}</p>}
    </>
  )
}

function ClusterFields({ cluster, onChange }: { cluster: api.Cluster; onChange: (c: api.Cluster) => void }) {
  return (
    <>
      <label className="check">
        <input type="checkbox" checked={cluster.srv} onChange={(e) => onChange({ ...cluster, srv: e.target.checked, others: [] })} />
        Es un nombre mongodb+srv: el DNS indica los nodos
      </label>
      {!cluster.srv && (
        <label>Otros nodos (opcional)<input value={cluster.others.join(',')} onChange={(e) => onChange({ ...cluster, others: e.target.value ? e.target.value.split(',').map((n) => n.trim()) : [] })} placeholder="servidor2:27017,servidor3:27017" spellCheck={false} /></label>
      )}
      <label>Base de autenticación (opcional)<input value={cluster.auth_source} onChange={(e) => onChange({ ...cluster, auth_source: e.target.value })} placeholder="admin" spellCheck={false} /></label>
    </>
  )
}

const SSH_METHODS: Record<api.SshAuth['type'], string> = { agent: 'Agente SSH', key: 'Archivo de llave', password: 'Contraseña' }

type SshProps = { ssh: api.Ssh | null; onChange: (ssh: api.Ssh | null) => void; secret: string; onSecret: (s: string) => void; saved: boolean }

function SshFields({ ssh, onChange, secret, onSecret, saved }: SshProps) {
  const [last, setLast] = useState<api.Ssh>({ host: '', port: 22, user: '', auth: { type: 'agent' } })
  const set = (change: Partial<api.Ssh>) => onChange({ ...ssh!, ...change })
  const setMethod = (type: api.SshAuth['type']) => {
    onSecret('')
    set({ auth: type === 'key' ? { type, path: '' } : { type } })
  }
  return (
    <fieldset className="checks">
      <legend>Acceso</legend>
      <label className="check">
        <input
          type="checkbox"
          checked={!!ssh}
          onChange={(e) => { if (ssh) setLast(ssh); onChange(e.target.checked ? last : null) }}
        />
        Entrar por un servidor SSH
      </label>
      {ssh && (
        <>
          <div className="row">
            <label>Servidor SSH<input value={ssh.host} onChange={(e) => set({ host: e.target.value })} spellCheck={false} required /></label>
            <label>
              Puerto SSH
              <input type="number" min={1} max={65535} value={ssh.port || ''} onChange={(e) => set({ port: e.target.valueAsNumber || 0 })} required />
            </label>
          </div>
          <div className="pair">
            <label>Usuario SSH<input value={ssh.user} onChange={(e) => set({ user: e.target.value })} spellCheck={false} autoComplete="off" required /></label>
            <label>
              Método
              <select value={ssh.auth.type} onChange={(e) => setMethod(e.target.value as api.SshAuth['type'])}>
                {Object.entries(SSH_METHODS).map(([id, name]) => <option key={id} value={id}>{name}</option>)}
              </select>
            </label>
          </div>
          {ssh.auth.type === 'key' && (
            <FileField label="Llave privada" value={ssh.auth.path} required onChange={(path) => set({ auth: { type: 'key', path: path ?? '' } })} />
          )}
          {ssh.auth.type !== 'agent' && (
            <label>
              {ssh.auth.type === 'key' ? 'Frase de la llave (si tiene)' : 'Contraseña SSH'}
              <input type="password" value={secret} onChange={(e) => onSecret(e.target.value)} placeholder={saved ? 'Sin cambios' : ''} autoComplete="new-password" />
            </label>
          )}
          <p className="hint">
            El servidor y el puerto de la base son los que ve el servidor SSH. SSH protege hasta ahí; para proteger el resto del camino, usa también TLS. Si pide un código, Balam te lo preguntará y no lo guardará.
          </p>
        </>
      )}
    </fieldset>
  )
}

function weakPoints({ environment, target, read_only, critical, team }: api.AnyProfile) {
  const out: string[] = []
  const tls = target.engine === 'sqlite' ? null : target.tls.mode
  if (target.engine === 'mssql' && read_only) {
    out.push('SQL Server no tiene un modo de solo lectura: aquí solo protege el análisis de Balam. Usa un usuario que solo tenga db_datareader.')
  }
  if (target.engine === 'redis' && read_only) {
    out.push('Redis no tiene un modo de solo lectura por sesión: aquí solo protege el análisis de Balam. Usa un usuario ACL con permisos de lectura.')
  }
  if (target.engine === 'mongo' && read_only) {
    out.push('MongoDB no tiene un modo de solo lectura por sesión: aquí solo protege el análisis de Balam. Usa un usuario con el rol read.')
  }
  if (environment === 'production') {
    if (tls && tls !== 'verify-full') out.push('Con este modo de TLS, alguien en la red podría hacerse pasar por producción.')
    if (!read_only) out.push('Producción se abrirá con permiso de escritura.')
    if (!critical) out.push('Las escrituras comunes en producción no pedirán confirmación.')
  }
  if (team) {
    const lowered =
      (team.read_only && !read_only) ||
      (team.critical && !critical) ||
      (team.environment === 'production' && environment !== 'production') ||
      (tls && api.weakerTls(tls, team.tls))
    if (lowered) out.push('Este perfil tiene menos protecciones que las definidas por tu equipo.')
  }
  return out
}

type FileProps = { label: string; value: string | null; required?: boolean; onChange: (path: string | null) => void }

function FileField({ label, value, required, onChange }: FileProps) {
  return (
    <div className="file">
      <label>{label}<input value={value ?? ''} onChange={(e) => onChange(e.target.value || null)} spellCheck={false} required={required} /></label>
      <button type="button" aria-label={`Elegir ${label.toLowerCase()}`} onClick={async () => { const path = await api.pickFile(); if (path) onChange(path) }}>Elegir…</button>
    </div>
  )
}
