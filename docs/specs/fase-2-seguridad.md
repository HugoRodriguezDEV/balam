# Fase 2 — Seguridad y entornos

**Cubre:** 1.1, 1.2, 1.3, 1.4, 1.5b, 1.5c, 1.6a

## Problema
Hoy hay que escribir la conexión cada vez, local y producción se ven iguales, y un `DELETE` sin `WHERE` se ejecuta sin preguntar. Además, si TLS falla, la conexión puede seguir sin cifrar y sin avisar. Un descuido puede costar datos reales.

## Objetivos
- Abrir una conexión guardada en dos acciones o menos.
- Reconocer producción sin leer el nombre del servidor.
- Que ningún caso del banco de pruebas de escritura pase en solo lectura.
- Que ninguna conexión de producción viaje sin cifrar, salvo una excepción explícita.

## Fuera de alcance
- **SSH y MFA:** fase 4.
- **Servidor de Balam con cuentas y sincronización:** el equipo comparte un archivo. Un servicio central obligaría a guardar datos ajenos.
- **Sustituir los permisos del servidor:** Balam reduce errores; un usuario con permisos limitados sigue siendo la mejor defensa.

## Historias
- Como desarrollador, quiero guardar local, staging y producción para no reescribir datos.
- Como desarrollador, quiero ver de inmediato que estoy en producción para no confundirme de ventana.
- Como equipo, queremos compartir las conexiones sin compartir contraseñas.
- Como persona que descarga Balam, quiero empezar sin datos de nadie y sin que los míos salgan.
- Como responsable de una base, quiero abrir producción en solo lectura para consultar sin riesgo.
- Como desarrollador, quiero que Balam me frene y me diga qué va a cambiar antes de cambiarlo.

## Requisitos P0

### 1.1 Perfiles multi-entorno
Nombre, motor, datos de conexión, entorno (local, pruebas, producción) y opciones de seguridad.
- [x] Crear, editar, duplicar, eliminar y buscar perfiles, agrupados por entorno.
- [x] "Probar conexión" informa el resultado sin guardar el perfil.
- [x] Los perfiles persisten al reiniciar, en un archivo versionado de la carpeta de configuración.
- [x] Ese archivo no contiene contraseñas; una prueba lo comprueba.
- [x] Sin llavero disponible, Balam pide la contraseña cada vez y nunca la escribe en texto plano.
- [x] Eliminar un perfil borra también su secreto del llavero.

**Perfiles de equipo**
- [x] Exporta los perfiles elegidos a un archivo con motor, servidor, base, entorno y protecciones; sin usuario, contraseña, llaves ni rutas locales.
- [x] Antes de exportar se muestra el contenido exacto y se advierte que incluye nombres de servidores: debe guardarse en un lugar privado.
- [x] Balam puede leer un archivo compartido (por ejemplo, de un repo Git privado) y avisa cuando cambia; nunca aplica un cambio de servidor sin preguntar ni reutiliza con él la contraseña guardada.
- [x] Cada persona pone su usuario y contraseña, que quedan en su propio llavero.
- [x] Un perfil importado no puede ejecutar comandos ni abrir archivos por sí solo.
- [x] Bajar una protección definida por el equipo muestra una advertencia. Esto evita descuidos, pero no obliga: los permisos reales se ponen en el servidor.

### 1.2 Identificación visual
- [x] Verde para local, azul para pruebas y rojo para producción, siempre con icono y nombre del entorno. Usa los tokens `--env-*` de la fase 1.
- [x] Producción lleva un borde rojo en toda la ventana y el entorno en el título.
- [x] El color de la acción principal nunca indica un entorno.
- [x] Se distingue en escala de grises.

### 1.3 Solo lectura
Activado por omisión en producción. Dos capas: análisis del SQL y sesión del servidor.
- [x] Se permiten solo sentencias reconocidas como lectura; lo que no se puede analizar se bloquea.
- [x] Se bloquean `INSERT`, `UPDATE`, `DELETE`, `MERGE`, DDL, `GRANT`, `CALL`, `COPY`, `SET` de modo de transacción y `EXPLAIN ANALYZE` de una escritura.
- [x] Se bloquean escrituras dentro de un `WITH`, en la segunda sentencia de un lote y en comentarios ejecutables de MySQL (`/*! ... */`).
- [x] PostgreSQL y MySQL abren la sesión en solo lectura; SQLite abre el archivo en solo lectura.
- [x] Con la primera capa desactivada en pruebas, la segunda rechaza un `INSERT` en los tres motores.
- [x] Salir de solo lectura en producción exige escribir el nombre de la base y dura solo esa sesión.
- [x] La ayuda explica el límite: una función del servidor puede tener efectos que el modo de solo lectura no impide.

### 1.4 Confirmación de seguridad
- [x] En entornos críticos, toda escritura pide confirmación. Producción es crítica por omisión; cualquier perfil se puede marcar.
- [x] En cualquier entorno, piden confirmación `DROP`, `TRUNCATE` y `UPDATE` o `DELETE` sin `WHERE`.
- [x] El aviso muestra entorno, servidor, base y el SQL exacto; las acciones destructivas en producción exigen escribir el nombre de la base.
- [x] El foco inicial está en "Cancelar" y `Enter` por sí solo no confirma.
- [x] El núcleo rechaza una escritura sin confirmación aunque se llame al comando directamente. La confirmación vale para ese SQL y esa sesión, una sola vez.

### 1.5b SSL/TLS
- [x] Modos: desactivado, preferido, obligatorio, verificar CA y verificar CA y servidor.
- [x] Producción usa "verificar CA y servidor" por omisión; bajar de nivel muestra una advertencia.
- [x] Se puede elegir CA propia, certificado de cliente y llave.
- [x] Un certificado vencido, de otra CA o de otro servidor falla con un mensaje claro y sin pasar a texto plano.
- [x] La barra superior indica si la conexión está cifrada.

### 1.5c VPN
Balam usa la VPN del sistema operativo; no incluye un cliente propio.
- [ ] Conecta a un servidor accesible solo por una interfaz VPN.
- [x] Si no hay ruta, falla en un máximo de 10 segundos (configurable) y sugiere revisar la VPN.
- [ ] Si la VPN cae, se avisa; nunca se reintenta una escritura automáticamente.

Pendiente para la fase 4, junto con los túneles: probar con una VPN real y detectar una caída silenciosa. Hoy una conexión cortada se avisa y nada se reintenta, pero si la red deja de responder sin cerrar la conexión, la consulta espera.

### 1.6a PostgreSQL, MySQL/MariaDB y SQLite
- [x] Todo lo anterior funciona en los tres, salvo TLS y VPN en SQLite, que no aplican.

### Privacidad y distribución pública
- [x] La instalación nueva arranca sin perfiles, historial ni servidores de ejemplo.
- [x] Perfiles, historial y respaldos se guardan fuera de la carpeta del proyecto, con permisos solo para el usuario.
- [x] Una prueba registra las conexiones de red de la app: solo aparecen los servidores configurados por el usuario.
- [ ] (Falta la primera ejecución de `release.yml`.) Los instaladores se compilan en CI, no en la computadora de una persona, y CI falla si contienen rutas personales.
- [x] CI busca secretos en cada PR y `.gitignore` excluye perfiles, llaves, bases y respaldos.
- [x] Las pruebas, capturas y ejemplos usan solo datos inventados.
- [x] Los logs no incluyen contraseñas, filas ni el texto de las consultas.
- [x] El README explica qué se guarda, dónde y cómo borrarlo.

## Requisitos P1
- Varias conexiones abiertas en pestañas, cada una con su entorno visible.

## Diseño técnico
- `balam-core::policy`: clasifica con `sqlparser` en lectura, escritura, destructiva o desconocida. `Session::execute` la aplica siempre.
- `balam-core::profiles`: lectura y escritura atómica del archivo. Secretos con el crate `keyring`.
- Las contraseñas no vuelven a la interfaz después de guardarse.
- El análisis recibe el dialecto del motor. Lo desconocido se bloquea en solo lectura y se confirma en lo demás.

## Riesgos
| Riesgo | Respuesta |
|---|---|
| El analizador no entiende SQL válido y bloquea una lectura | Mensaje claro y salida explícita de solo lectura; cada caso se agrega a las pruebas |
| El analizador y el servidor interpretan distinto | La segunda capa en el servidor y un banco de casos hostiles |
| Avisos tan frecuentes que se ignoran | Solo en escrituras críticas o destructivas; sin avisos en lecturas |

## Preguntas abiertas
- No bloquea (usuario): ¿dónde guardará el equipo el archivo compartido? Propuesta: un repo Git privado.
- No bloquea (ingeniería): ¿qué hacer en Linux sin Secret Service, además de pedir la contraseña?

## Éxito
- 100 % del banco de escrituras bloqueado en solo lectura, en CI y en los tres motores.
- En una sesión de uso, 5 de 5 personas identifican el entorno en menos de 2 segundos.
