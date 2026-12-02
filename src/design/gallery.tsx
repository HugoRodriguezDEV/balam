// Solo para desarrollo: `npm run dev` y abrir /design.html. No entra en la app compilada.
import '@fontsource/ibm-plex-sans/latin-400.css'
import '@fontsource/ibm-plex-sans/latin-500.css'
import '@fontsource/ibm-plex-sans/latin-600.css'
import '@fontsource/jetbrains-mono/latin-400.css'
import { useState } from 'react'
import { createRoot } from 'react-dom/client'
import appIcon from '../assets/brand/app-icon.svg'
import logoDark from '../assets/brand/logo-on-dark.svg'
import logoLight from '../assets/brand/logo-on-light.svg'
import { Results } from '../Results'
import '../styles.css'
import { ConfirmDialog } from './Dialog'
import { ENVIRONMENTS, EnvBadge, type Environment } from './EnvBadge'
import './gallery.css'
import { Icon, Mark } from './Icon'
import { ICONS, type IconName } from './icons'
import { Menu } from './Menu'
import { PALETTES } from './palette'
import { Tabs } from './Tabs'
import { Toast, type Message } from './Toast'
import tokens from './tokens.css?raw'

const colors = [...tokens.matchAll(/(--[\w-]+): (#\w+);/g)]
const rows = [
  ['1', 'Aleksandra Wiśniewska-Kowalczyk', 'bartholomew.fitzgerald@northwind-industries-holdings.example.com'],
  ['2', 'Jo', null],
]

/** Resumen de la app para comparar paletas de un vistazo. */
function Preview({ id, name }: { id: string; name: string }) {
  return (
    <article className="preview" data-palette={id}>
      <header className="topbar">
        <Mark /><strong>{name}</strong><span className="spacer" />
        <button className="primary"><Icon name="run" />Ejecutar</button>
      </header>
      <pre>
        <b>select</b> nombre, saldo{'\n'}<b>from</b> clientes{'\n'}<b>where</b> ciudad = <i>'Mérida'</i> <b>limit</b> <u>50</u>
      </pre>
      <Results result={{ columns: ['id', 'nombre'], rows: [['1', 'Ana'], ['2', null]], kinds: [], rows_affected: 0, truncated: false }} />
      <p>{(Object.keys(ENVIRONMENTS) as Environment[]).map((e) => <EnvBadge key={e} env={e} />)}</p>
      <p className="error">La tabla no existe</p>
    </article>
  )
}

function Gallery() {
  const [tab, setTab] = useState('a')
  const [confirm, setConfirm] = useState(false)
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null)
  const [toast, setToast] = useState<Message | null>(null)
  return (
    <div className="gallery">
      <h1>Design system de Balam</h1>

      <h2>Paletas (se eligen en Configuración)</h2>
      <div className="previews">
        {Object.entries(PALETTES).map(([id, name]) => <Preview key={id} id={id} name={name} />)}
      </div>

      <h2>Colores</h2>
      <div className="swatches">
        {colors.map(([, name, value]) => (
          <div key={name}><i style={{ background: `var(${name})` }} /><code>{name}</code><small>{value}</small></div>
        ))}
      </div>

      <h2>Botones y campos: normal, foco, desactivado y cargando</h2>
      <div className="wrap">
        <button className="primary"><Icon name="run" />Ejecutar <kbd>Ctrl ↵</kbd></button>
        <button className="primary focus"><Icon name="run" />Foco</button>
        <button className="primary" disabled><Icon name="run" />Desactivado</button>
        <button className="primary" disabled aria-busy="true">Conectando…</button>
        <button>Secundario</button>
        <button className="danger"><Icon name="warning" />Eliminar</button>
        <button className="danger" disabled>Eliminar</button>
        <button className="square" aria-label="Actualizar" title="Actualizar"><Icon name="refresh" /></button>
      </div>
      <div className="wrap">
        <div className="field"><input aria-label="Vacío" placeholder="Vacío" /></div>
        <div className="field"><input aria-label="Foco" className="focus" defaultValue="Foco" /></div>
        <div className="field"><input aria-label="Desactivado" defaultValue="Desactivado" disabled /></div>
      </div>

      <h2>Pestañas</h2>
      <Tabs
        label="Ejemplo"
        panelId="panel"
        active={tab}
        onSelect={setTab}
        tabs={[{ id: 'a', label: 'Consulta 1' }, { id: 'b', label: 'reporte_mensual_de_facturacion_2026' }, { id: 'c', label: 'Historial' }]}
      />
      <div id="panel" role="tabpanel" className="panel">Pestaña activa: {tab}</div>

      <h2>Diálogo, menú y avisos</h2>
      <div className="wrap">
        <button id="open-confirm" onClick={() => setConfirm(true)}>Abrir confirmación</button>
        <button id="open-menu" aria-haspopup="menu" onClick={(e) => { const r = e.currentTarget.getBoundingClientRect(); setMenu({ x: r.left, y: r.bottom + 4 }) }}>Abrir menú</button>
        {(['success', 'info', 'warning', 'error'] as const).map((kind) => (
          <button key={kind} onClick={() => setToast({ kind, text: `Ejemplo de aviso: ${kind}` })}><Icon name={kind} />{kind}</button>
        ))}
      </div>
      <ConfirmDialog
        open={confirm}
        title="Vas a eliminar filas en producción"
        env="production"
        target="ventas en db.example.com:5432"
        sql="DELETE FROM clientes;"
        action="Eliminar filas"
        typeToConfirm="ventas"
        onCancel={() => setConfirm(false)}
        onConfirm={() => { setConfirm(false); setToast({ kind: 'success', text: 'Confirmado' }) }}
      />
      {menu && (
        <Menu
          label="Tabla clientes"
          {...menu}
          onClose={() => setMenu(null)}
          items={[
            { label: 'Abrir', icon: 'table', onSelect: () => {} },
            { label: 'Copiar nombre', icon: 'copy', onSelect: () => {} },
            { label: 'Editar', icon: 'edit', disabled: true, onSelect: () => {} },
            { label: 'Eliminar tabla', icon: 'delete', danger: true, onSelect: () => {} },
          ]}
        />
      )}
      <Toast message={toast} onClose={() => setToast(null)} />

      <h2>Resultados: con datos, cargando, vacío y error</h2>
      <div className="states">
        <div className="results"><Results result={{ columns: ['id', 'nombre', 'correo'], rows, kinds: [], rows_affected: 0, truncated: false }} /></div>
        <div className="results" aria-busy="true"><Results result={{ columns: ['id', 'nombre', 'correo'], rows, kinds: [], rows_affected: 0, truncated: false }} /></div>
        <div className="results"><Results result={{ columns: [], rows: [], kinds: [], rows_affected: 0, truncated: false }} /></div>
        <div className="results"><pre className="error">relation "no_existe" does not exist</pre></div>
      </div>

      <h2>Marca</h2>
      <div className="wrap">
        <Mark />
        <img src={logoDark} alt="Logo sobre fondo oscuro" height="48" />
        <span className="light"><img src={logoLight} alt="Logo sobre fondo claro" height="48" /></span>
        <img src={appIcon} alt="Icono de la app" height="48" />
      </div>

      <h2>Iconos</h2>
      <div className="icons">
        {(Object.keys(ICONS) as IconName[]).map((n) => <div key={n}><Icon name={n} /><code>{n}</code></div>)}
      </div>
    </div>
  )
}

createRoot(document.getElementById('root')!).render(<Gallery />)
