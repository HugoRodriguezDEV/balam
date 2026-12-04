import { useEffect, useState } from 'react'

/** Lo que se nota como espera: verdadero solo si `busy` dura más de 400 ms. Lo rápido no parpadea. */
export function useSlow(busy: boolean, ms = 400) {
  const [slow, setSlow] = useState(false)
  useEffect(() => {
    if (!busy) return setSlow(false)
    const timer = setTimeout(() => setSlow(true), ms)
    return () => clearTimeout(timer)
  }, [busy, ms])
  return slow
}
