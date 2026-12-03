import { useEffect, useState } from 'react'
import * as api from './api'
import { Compare } from './Compare'
import { Copy } from './Copy'
import { Icon } from './design/Icon'
import type { IconName } from './design/icons'
import { Jobs } from './Jobs'
import { Monitor } from './Monitor'
import { Supabase } from './Supabase'
import { Transfer } from './Transfer'
import { Users } from './Users'

export type AdminProps = {
  profile: api.Profile
  hidden: boolean
  busy: boolean
  readOnly: boolean
  tables: api.Table[]
  attempt: (action: () => Promise<void>) => Promise<void>
  ask: (q: api.Question & { title?: string }) => Promise<api.Confirmation | null>
  onChanged: () => Promise<void>
  onText: (sql: string) => void
  onToast: (text: string) => void
  onClose: () => void
}

/** La otra conexión, ya abierta y en solo lectura. */
export type Other = { profile: api.Profile; tables: api.Table[] }
export type SectionProps = AdminProps & { other: Other | null; setOther: (o: Other | null) => void }

const SECTIONS: { id: string; label: string; icon: IconName; body: (p: SectionProps) => React.ReactNode }[] = [
  { id: 'transfer', label: 'Respaldos y archivos', icon: 'backup', body: (p) => <Transfer {...p} /> },
  { id: 'copy', label: 'Copiar entre entornos', icon: 'copy', body: (p) => <Copy {...p} /> },
  { id: 'compare', label: 'Comparar y migrar', icon: 'compare', body: (p) => <Compare {...p} /> },
  { id: 'jobs', label: 'Tareas', icon: 'schedule', body: (p) => <Jobs {...p} /> },
  { id: 'users', label: 'Usuarios y permisos', icon: 'users', body: (p) => <Users {...p} /> },
  { id: 'monitor', label: 'Actividad', icon: 'monitor', body: (p) => <Monitor {...p} /> },
  { id: 'supabase', label: 'Supabase', icon: 'function', body: (p) => <Supabase {...p} /> },
]

export function Admin(props: AdminProps) {
  const [section, setSection] = useState(SECTIONS[0].id)
  const [other, setOther] = useState<Other | null>(null)
  // Al cerrar la pestaña no debe quedar una conexión abierta de más.
  useEffect(() => () => void api.disconnectOther(), [])
  return (
    <div className="admin" hidden={props.hidden}>
      <div className="grid-bar">
        {SECTIONS.filter((s) => s.id !== 'supabase' || props.profile.target.engine === 'postgres').map((s) => (
          <button key={s.id} aria-pressed={section === s.id} onClick={() => setSection(s.id)}><Icon name={s.icon} />{s.label}</button>
        ))}
        <span className="push" />
        <button onClick={props.onClose}><Icon name="close" />Cerrar</button>
      </div>
      <div className="admin-body" tabIndex={0}>{SECTIONS.find((s) => s.id === section)!.body({ ...props, other, setOther })}</div>
    </div>
  )
}

/** Repite la acción con la confirmación, si el núcleo la pide. Nada si la persona cancela. */
export async function confirmed<T>(
  ask: AdminProps['ask'],
  title: string,
  action: (c: api.Confirmation | null) => Promise<T | api.Question>,
): Promise<{ done: T } | null> {
  const isQuestion = (a: T | api.Question): a is api.Question => (a as api.Question | null)?.status === 'needs-confirmation'
  const first = await action(null)
  if (!isQuestion(first)) return { done: first }
  const confirmation = await ask({ ...first, title })
  if (!confirmation) return null
  const second = await action(confirmation)
  if (isQuestion(second)) throw new Error('La confirmación ya no es válida. Inténtalo de nuevo.')
  return { done: second }
}
