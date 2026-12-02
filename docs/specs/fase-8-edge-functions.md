# Fase 8 — Edge Functions de Supabase

**Cubre:** 5.1, 5.2, 5.3

## Problema
Quien usa Supabase cambia entre la base, el panel web y la terminal para ver qué función corre y con qué código.

## Objetivos
- Ver las Edge Functions de un proyecto junto a su base.
- Publicar una versión sin dudar a qué proyecto va.

## Fuera de alcance
- **Otros proveedores** (Cloudflare, Vercel, Netlify): cada uno tiene su propia API.
- **Ejecutar funciones en local:** lo hace la CLI de Supabase.
- **Llamarlas con horario:** es 4.4c, en la fase 6.

## Historias
- Como desarrollador, quiero ver el código publicado de una función sin salir de Balam.
- Como responsable, quiero saber si voy a publicar en pruebas o en producción.

## Requisitos P0

### 5.1 Conectar un proyecto
- [ ] Es opcional y por perfil. Sin configurarlo, Balam nunca contacta a Supabase, y CI lo comprueba.
- [ ] El token se guarda solo en el llavero y nunca entra al perfil, al archivo de equipo, al historial ni a los logs.
- [ ] El token solo se envía a `api.supabase.com` por TLS verificado, sin seguir redirecciones a otro servidor.
- [ ] Antes de guardarlo se explica que un token personal da acceso a toda la cuenta, y cómo revocarlo.

### 5.2 Ver funciones
- [ ] Lista nombre, estado, versión y fecha.
- [ ] Muestra el código publicado cuando la API lo entrega; si no, lo dice.
- [ ] Lista los nombres de los secretos, nunca sus valores.

### 5.3 Publicar y eliminar
- [ ] Publicar muestra proyecto, entorno y diferencias con la versión actual.
- [ ] Publicar y eliminar respetan solo lectura y la confirmación de la fase 2; en producción hay que escribir el nombre.
- [ ] Si otra persona publicó mientras tanto, avisa en vez de pisar su versión.
- [ ] Un error muestra la respuesta de Supabase sin incluir el token.

## Diseño técnico
- `balam-core::supabase`, sobre la Management API. Sus límites y permisos se verifican al empezar la fase.
- Las pruebas usan un servidor HTTP simulado. Una prueba contra un proyecto real necesita una cuenta de prueba del usuario.

## Riesgos
| Riesgo | Respuesta |
|---|---|
| El token da acceso a toda la cuenta | Llavero, aviso al guardarlo y permisos mínimos donde Supabase los ofrezca |
| Supabase cambia su API | Módulo aislado; el resto de Balam sigue funcionando |

## Preguntas abiertas
- **Bloquea la prueba real (usuario):** ¿hay un proyecto de Supabase sin datos importantes para probar?

## Éxito
- Publicar una función y ver su versión nueva en la lista, contra un proyecto real.
