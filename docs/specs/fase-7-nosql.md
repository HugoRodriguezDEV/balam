# Fase 7 — NoSQL

**Cubre:** 1.6c, 1.6d

**Acceso remoto:** SSH como vía recomendada, combinable con TLS. Reutiliza los túneles de la fase 4.

## Problema
Los proyectos que combinan una base relacional con MongoDB o Redis obligan a usar otra herramienta, sin las protecciones de entorno de Balam.

## Objetivos
- Abrir MongoDB y Redis con los mismos perfiles, colores y protecciones.
- Que ninguna función de SQL aparezca donde no tiene sentido.

## Fuera de alcance
- **ERD, comparación, respaldo, usuarios y tareas** en estos motores: son otro producto; se evalúan según el uso.
- **Traducir SQL a MongoDB:** esconde diferencias importantes.
- **Uniones entre motores.**

## Historias
- Como desarrollador, quiero revisar un documento de MongoDB junto a mi base relacional.
- Como soporte, quiero consultar una llave de Redis sin arriesgar el servidor.

## Requisitos P0

### 1.6c MongoDB
- [x] Conecta con URI normal y `mongodb+srv`, con TLS y SSH.
- [x] Explora bases, colecciones e índices.
- [x] Consulta con `find` y `aggregate`, con resultados en árbol JSON y en tabla, por páginas.
- [x] Inserta, edita y elimina documentos conservando los tipos BSON (`ObjectId`, fechas, `Decimal128`).
- [x] Solo lectura bloquea también `$out` y `$merge` dentro de `aggregate`.
- [x] `deleteMany` o `updateMany` con filtro vacío se trata como destructivo.

Decisiones:
- El driver habla con un relevo en 127.0.0.1 que abre la red o el túnel y el TLS. Así el certificado se comprueba contra el nombre real en todos los modos. Por eso no se admite certificado de cliente: otro proceso local podría usarlo a través del relevo.
- Sin SSH, Balam busca el primario del conjunto al conectar. Si cambia después, hay que volver a conectar.
- Con `mongodb+srv` y SSH a la vez se pide escribir un nodo.
- Solo usuario y contraseña (SCRAM); no LDAP, Kerberos, X.509 ni AWS.
- La consola lee la sintaxis común de `mongosh`, pero no ejecuta JavaScript. `$where`, `$function` y `$accumulator` cuentan como escritura, porque no se sabe qué hacen; `$out`, como destructivo.
- Editar y eliminar comparan el documento completo en el servidor: si cambió, no se toca. Eliminar siempre se confirma. Los documentos de más de 1 MB no se muestran ni se editan.

### 1.6d Redis
- [x] Conecta con usuario ACL, TLS y SSH; elige base numérica.
- [x] Explora llaves con `SCAN`; nunca usa `KEYS`.
- [x] Muestra y edita cadenas, hashes, listas, conjuntos, conjuntos ordenados y streams, con su TTL. En streams se agregan y eliminan entradas, porque no se modifican.
- [x] Editar conserva el TTL, salvo que se cambie a propósito.
- [x] La consola clasifica cada comando. Lo desconocido se bloquea en solo lectura.
- [x] `FLUSHALL`, `FLUSHDB`, `CONFIG SET` y `SHUTDOWN` siempre piden confirmación; `EVAL` se trata como escritura.

Decisiones: «TLS preferido» cifra siempre, porque Redis no negocia y bajar a texto plano expondría la contraseña. La consola rechaza `KEYS`, `SELECT`, `MULTI`, `SUBSCRIBE` y los que bloquean la conexión. Los valores de más de 1 MB se ven cortados y no se editan. Redis 6 o posterior.

### Para ambos
- [x] Funcionan con SSH, con TLS y con ambos, incluido el código de un solo uso por SSH.
- [x] Por SSH, MongoDB se conecta directamente al nodo indicado; un conjunto de réplicas completo avisa de que necesita un túnel por nodo.
- [x] En producción se rechaza una conexión sin SSH ni TLS, salvo excepción explícita.
- [x] Cumplen 1.1, 1.2, 1.3 (solo la primera capa), 1.4, 1.5b y 1.5c de la fase 2, con su propio clasificador de comandos. Excepciones: MongoDB no admite certificado de cliente, y ninguno de los dos tiene botón para cancelar: cada respuesta tiene un límite cercano a 60 segundos. La caída de una VPN no se probó aparte con estos motores.
- [x] No hay modo de solo lectura por sesión equivalente al de PostgreSQL: se avisa y se recomienda un usuario con permisos de lectura.
- [x] El historial y los favoritos funcionan igual.

## Requisitos P1
- Explain de MongoDB.
- Redis Cluster y Sentinel.

## Diseño técnico
- Drivers oficiales o principales: crates `mongodb` y `redis`.
- El trait de motor de la fase 4 declara capacidades; la interfaz se arma a partir de ellas.
- El resultado común deja de ser solo tabla: tabla, documento o valor.

## Riesgos
| Riesgo | Respuesta |
|---|---|
| Forzar NoSQL en una interfaz de tablas | Vistas propias; comparten perfiles, historial y seguridad |
| Comandos lentos que afectan a un Redis de producción | `SCAN` por páginas, límites de tamaño y confirmación |

## Preguntas abiertas
- **Bloquea (usuario):** ¿usan hoy MongoDB o Redis? Si no, esta fase puede esperar.

## Éxito
- Banco de escrituras bloqueado al 100 % en solo lectura, en CI, para ambos motores.
- 4 de 5 personas encuentran y corrigen un documento y una llave sin ayuda.
