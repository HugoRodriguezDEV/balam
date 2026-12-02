import mark from '../assets/brand/mark-mono.svg?raw'
import { ICONS, type IconName } from './icons'

/** Decorativo: el nombre accesible va en el texto o `aria-label` del control. */
export function Icon({ name }: { name: IconName }) {
  // Los SVG son archivos propios del repo, nunca datos del usuario.
  return <span className="icon" aria-hidden="true" dangerouslySetInnerHTML={{ __html: ICONS[name] }} />
}

export const Mark = () => (
  <span className="mark" aria-hidden="true" dangerouslySetInnerHTML={{ __html: mark }} />
)
