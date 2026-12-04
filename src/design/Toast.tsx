import { useEffect, useState } from 'react'
import { Icon } from './Icon'

export type Message = { kind: 'success' | 'info' | 'warning' | 'error'; text: string }

/** Los errores no desaparecen solos. El contenedor siempre existe, para que el lector de pantalla lo anuncie. */
export function Toast({ message, onClose }: { message: Message | null; onClose: () => void }) {
  // Mientras el puntero o el foco estén encima, no se va: se está leyendo.
  const [held, setHeld] = useState(false)
  useEffect(() => setHeld(false), [message])
  useEffect(() => {
    if (!message || message.kind === 'error' || held) return
    const timer = setTimeout(onClose, 6000)
    return () => clearTimeout(timer)
  }, [message, onClose, held])
  return (
    <div className="toast-area" role={message?.kind === 'error' ? 'alert' : 'status'}>
      {message && (
        <div
          className={`toast ${message.kind}`}
          onPointerEnter={() => setHeld(true)}
          onPointerLeave={() => setHeld(false)}
          onFocus={() => setHeld(true)}
          onBlur={() => setHeld(false)}
        >
          <Icon name={message.kind} /><span>{message.text}</span>
          <button className="square" onClick={onClose} aria-label="Cerrar aviso" title="Cerrar aviso"><Icon name="close" /></button>
        </div>
      )}
    </div>
  )
}
