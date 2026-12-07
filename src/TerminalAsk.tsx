import { useEffect, useState } from 'react'
import * as api from './api'
import { ConfirmDialog, Dialog } from './design/Dialog'
import { EnvBadge } from './design/EnvBadge'
import { Icon } from './design/Icon'

const RISKS: Record<api.Risk, string> = {
  read: 'La terminal pide confirmar esta consulta',
  write: 'La terminal quiere escribir datos',
  destructive: 'La terminal quiere borrar o cambiar muchos datos',
  unknown: 'La terminal pide ejecutar algo que Balam no pudo analizar',
}

/**
 * Lo que pide balam-cli y solo una persona decide: usar una conexión de producción
 * o ejecutar algo que necesita confirmación. Se muestra esté o no conectada la ventana.
 */
export function TerminalAsk() {
  const [queue, setQueue] = useState<api.TerminalAsk[]>([])
  useEffect(() => {
    const stop = api.onTerminalAsk((asked) => setQueue((q) => [...q, asked]))
    return () => void stop.then((f) => f())
  }, [])

  const asked = queue[0]
  function answer(typed: string | null) {
    if (asked) void api.answerTerminal(asked.id, typed)
    setQueue((q) => q.slice(1))
  }

  const profile = asked?.profile
  const where = profile ? `${profile.name} · ${api.describeTarget(profile.target)}` : ''
  const question = asked?.question
  return (
    <>
      <Dialog open={!!asked && !question} title="La terminal quiere usar producción" onClose={() => answer(null)}>
        {profile && (
          <div className="terminal-ask">
            <p className="confirm-target"><EnvBadge env={profile.environment} /><code>{where}</code></p>
            <p>Un programa de tu equipo, por ejemplo un asistente de IA, pidió esta conexión con <code>balam-cli</code>.</p>
            <p className="hint">Si lo permites, podrá consultarla hasta que cierres Balam. Las escrituras se seguirán confirmando aquí, y si la conexión es de solo lectura, no podrá escribir.</p>
            <footer>
              <button type="button" data-initial-focus onClick={() => answer(null)}>No permitir</button>
              <button type="button" className="primary" onClick={() => answer('')}><Icon name="connect" />Permitir</button>
            </footer>
          </div>
        )}
      </Dialog>
      <ConfirmDialog
        key={asked?.id}
        open={!!question}
        title={question ? (question.commits ? 'La terminal confirmará la transacción abierta' : RISKS[question.risk]) : ''}
        env={profile?.environment ?? 'local'}
        target={where}
        sql={question?.sql ?? ''}
        action="Ejecutar"
        typeToConfirm={question?.type_name ?? undefined}
        onCancel={() => answer(null)}
        onConfirm={(typed) => answer(typed)}
      />
    </>
  )
}
