import { useState } from 'react'
import * as api from './api'
import { Icon } from './design/Icon'
import type { IconName } from './design/icons'
import { Transfer } from './Transfer'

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

const SECTIONS: { id: string; label: string; icon: IconName; body: (p: AdminProps) => React.ReactNode }[] = [
  { id: 'transfer', label: 'Respaldos y archivos', icon: 'backup', body: (p) => <Transfer {...p} /> },
]

export function Admin(props: AdminProps) {
  const [section, setSection] = useState(SECTIONS[0].id)
  return (
    <div className="admin" hidden={props.hidden}>
      <div className="grid-bar">
        {SECTIONS.map((s) => (
          <button key={s.id} aria-pressed={section === s.id} onClick={() => setSection(s.id)}><Icon name={s.icon} />{s.label}</button>
        ))}
        <span className="push" />
        <button onClick={props.onClose}><Icon name="close" />Cerrar</button>
      </div>
      <div className="admin-body" tabIndex={0}>{SECTIONS.find((s) => s.id === section)!.body(props)}</div>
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
