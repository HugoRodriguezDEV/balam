import { useEffect } from 'react'
import { Icon } from './Icon'

export type Message = { kind: 'success' | 'info' | 'warning' | 'error'; text: string }

/** Los errores no desaparecen solos. El contenedor siempre existe, para que el lector de pantalla lo anuncie. */
export function Toast({ message, onClose }: { message: Message | null; onClose: () => void }) {
  useEffect(() => {
    if (!message || message.kind === 'error') return
    const timer = setTimeout(onClose, 6000)
    return () => clearTimeout(timer)
  }, [message, onClose])
  return (
    <div className="toast-area" role="status">
      {message && (
        <div className={`toast ${message.kind}`}>
          <Icon name={message.kind} /><span>{message.text}</span>
          <button className="square" onClick={onClose} aria-label="Cerrar aviso" title="Cerrar aviso"><Icon name="close" /></button>
        </div>
      )}
    </div>
  )
}
