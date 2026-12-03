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
- [x] Es opcional y por perfil. Sin configurarlo, Balam nunca contacta a Supabase, y CI lo comprueba.
- [x] El token se guarda solo en el llavero y nunca entra al perfil, al archivo de equipo, al historial ni a los logs.
- [x] El token solo se envía a `api.supabase.com` por TLS verificado, sin seguir redirecciones a otro servidor.
- [x] Antes de guardarlo se explica que un token personal da acceso a toda la cuenta, y cómo revocarlo.

### 5.2 Ver funciones
- [x] Lista nombre, estado, versión y fecha.
- [x] Muestra el código publicado cuando la API lo entrega; si no, lo dice.
- [x] Lista los nombres de los secretos, nunca sus valores.

### 5.3 Publicar y eliminar
- [x] Publicar muestra proyecto, entorno y diferencias con la versión actual.
- [x] Publicar y eliminar respetan solo lectura y la confirmación de la fase 2; en producción hay que escribir el nombre.
- [x] Si otra persona publicó mientras tanto, avisa en vez de pisar su versión. Excepción: la API no permite publicar con condición, así que si ambos publican en el mismo instante solo se avisa después.
- [x] Un error muestra la respuesta de Supabase sin incluir el token.

### Decisiones
- Todo lo anterior se comprobó contra un servidor simulado con TLS, no contra Supabase. La prueba con un proyecto real sigue pendiente.
- Solo se publica desde una carpeta con `supabase/functions`; no hay editor de funciones. Se suben la función y `_shared`.
- Solo archivos de texto. Nunca se suben archivos ocultos, los que parecen llaves, enlaces simbólicos ni `node_modules`; la confirmación dice cuáles se quedaron fuera.
- `config.toml` no se lee: exigir JWT se elige al publicar.
- La API devuelve un dato por cada secreto además del nombre. Balam lo descarta al leer la respuesta.
- La referencia del proyecto no va en el archivo de equipo, y se borra con su token si el perfil cambia de servidor.
- La conexión es directa: no usa proxy.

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
