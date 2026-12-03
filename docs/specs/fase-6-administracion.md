# Fase 6 — Administración, mantenimiento y migración

**Cubre:** 4.1a, 4.1b, 4.1c, 4.2b, 4.2c, 4.2d, 4.3a, 4.3b, 4.3c, 4.3d, 4.4a, 4.4b, 4.4c, 4.5

Es la fase más grande. Se entrega en cuatro partes, cada una útil por sí sola:
**6.1** respaldo, formatos y entre entornos · **6.2** monitoreo · **6.3** comparación y migración · **6.4** tareas y permisos.
El respaldo va primero porque lo demás puede dañar datos.

## Problema
Llevar cambios de local a producción, respaldar, investigar un bloqueo o dar permisos obliga a combinar varias herramientas y scripts manuales, justo en las tareas donde un error cuesta más.

## Objetivos
- Restaurar un respaldo y comprobar que coincide con el origen.
- Generar una migración revisable entre dos entornos.
- Identificar quién bloquea a quién en menos de un minuto.
- Conocer los permisos efectivos de un usuario sin escribir SQL.

## Fuera de alcance
- **Replicación y alta disponibilidad.**
- **Monitoreo histórico y alertas 24/7:** Balam es una app de escritorio.
- **Migrar entre motores distintos:** los tipos no son equivalentes.
- **Usuarios y tareas en SQLite:** el motor no los tiene.

## Historias
- Como desarrollador, quiero comparar local con producción y revisar el script antes de migrar.
- Como responsable, quiero un respaldo automático diario y saber si falló.
- Como soporte, quiero encontrar y detener la consulta que bloquea a las demás.
- Como responsable, quiero dar solo lectura sobre una tabla.

## Requisitos P0

### 6.1 Respaldo, formatos y entre entornos

**4.2b Exportar e importar**
- [x] SQL, CSV, JSON y Excel (`.xlsx`), de una tabla, varias o una consulta.
- [x] Importar ofrece vista previa, relación de columnas y tipos, y reporte de filas rechazadas.
- [x] La importación es todo o nada por omisión y 1 millón de filas CSV no se cargan completas en memoria.
- [x] Excel avisa antes de superar 1 048 576 filas y conserva como texto los números largos y ceros iniciales.

**4.2c Respaldar y restaurar**
- [x] Estructura, datos o ambos; toda la base o tablas elegidas.
- [x] Un respaldo se marca como correcto solo si la herramienta terminó bien; un archivo parcial nunca parece válido.
- [x] Restaurar muestra destino y entorno, y pasa por la compuerta de la fase 2.
- [x] En CI, respaldar y restaurar en una base vacía da el mismo esquema y los mismos datos.
- [x] Los archivos se crean con permisos solo para el usuario; el cifrado es P1.

**4.2d Mover datos entre entornos**
- [x] Elegir origen y destino, ambos con su etiqueta de entorno siempre visible.
- [x] Con producción como destino, exige un respaldo previo correcto o una renuncia explícita escrita.
- [x] De producción a local, excluye o enmascara por omisión las columnas que parecen personales (correo, teléfono, RFC, nombre, dirección). Copiarlas tal cual exige elegirlo columna por columna.
- [x] La detección por nombre puede fallar: antes de copiar se listan todas las columnas y qué pasará con cada una.

### 6.2 Monitoreo

**4.3a Conexiones y consultas activas**
- [x] Usuario, origen, base, estado, duración y consulta; se actualiza cada 5 segundos y se puede pausar.

**4.3b Cancelar consultas de otras sesiones**
- [x] Distingue "cancelar consulta" de "cerrar conexión"; siempre confirma y vuelve a comprobar que sea la misma consulta.

**4.3c Uso de memoria**
- [x] Muestra lo que cada motor expone por SQL, con su nombre exacto.
- [x] Donde no hay memoria total del servidor (por ejemplo, PostgreSQL estándar), lo dice y muestra la memoria compartida configurada. No estima.

**4.3d Bloqueos**
- [x] Árbol de quién bloquea a quién, con objeto, tipo y espera.
- [x] Sin permisos suficientes, indica cuál falta.

### 6.3 Comparación y migración

**4.1a Comparar estructura**
- [x] Tablas, columnas, tipos, llaves, índices, vistas, funciones y procedimientos entre dos perfiles del mismo motor.
- [x] La comparación solo lee en ambos lados.

**4.1b Comparar datos**
- [x] Por llave primaria o única: filas nuevas, distintas y faltantes.
- [x] Compara por bloques con sumas de verificación para no transferir tablas completas.
- [x] Sin llave, la tabla se omite y se explica.
- [x] Con producción como origen y otro entorno como destino, las columnas que parecen personales quedan fuera salvo que se elijan una por una; siempre se ven las que sí se comparan.
- [x] Guarda hasta 1000 diferencias por tabla y dice si hay más.

**4.1c Scripts de migración**
- [x] Se eligen diferencias una por una; el script respeta dependencias.
- [x] Lo destructivo viene desmarcado y separado; un posible renombrado se pregunta.
- [x] Se guarda como archivo o se ejecuta con la compuerta de la fase 2.
- [x] Antes de ejecutar se comprueba que el destino no cambió desde la comparación.
- [x] En CI, aplicar el script completo deja la comparación de estructura vacía.

### 6.4 Tareas y permisos

**4.4a Tareas en el servidor**
- [x] Listar, crear, pausar y eliminar con `pg_cron`, MySQL Events y SQL Server Agent.
- [x] Muestra las últimas ejecuciones cuando el motor las guarda.
- [x] Si falta la extensión o el servicio, explica qué activar; no lo instala por su cuenta.
- [x] Muestra la zona horaria y las próximas cinco ejecuciones.

**4.4c Llamar Edge Functions con horario (PostgreSQL)**
- [x] Un asistente crea la tarea de `pg_cron` que llama por HTTP a la función con `pg_net`, y muestra antes el SQL exacto.
- [x] La llave de la función se guarda en Supabase Vault y la tarea solo la menciona por nombre. Sin Vault, se explica que quedaría legible para quien pueda ver las tareas y se exige una confirmación aparte.
- [x] La llave no aparece en la vista previa, el historial ni los logs de Balam.
- [x] Muestra la respuesta de las últimas llamadas mientras `pg_net` la conserve.
- [x] Si falta `pg_cron` o `pg_net`, explica qué activar; no lo instala por su cuenta.

**4.4b Respaldos automáticos**
- [x] `balam backup --profile <nombre>` corre sin interfaz y devuelve un código de error correcto.
- [x] La app lo registra en el programador del sistema, así que corre con Balam cerrado.
- [x] Retención por cantidad o días; nunca borra el último respaldo correcto.
- [x] Un fallo se ve al abrir Balam y como notificación, si el sistema lo permite.
- Límites: SQL Server no entra, porque guarda sus copias en el servidor; para eso está SQL Server Agent (4.4a). La notificación existe en Linux y macOS; en Windows el fallo se ve al abrir Balam.

**4.5 Usuarios y permisos**
- [x] Crear, modificar y eliminar usuarios y roles; asignar roles.
- [x] Dar y quitar lectura, escritura y administración por base, esquema y tabla, viendo el `GRANT` o `REVOKE`.
- [x] Muestra permisos efectivos, incluidos los heredados y su origen.
- [x] Impide quitarse a uno mismo el acceso de administración sin una confirmación especial.
- [x] Las contraseñas nuevas no aparecen en la vista previa, el historial ni los logs de Balam.

## Requisitos P1
- Respaldos cifrados y destino S3 compatible.
- Guardar una comparación para repetirla.

## Diseño técnico
- Comparación y migración sobre `balam-core::schema`, de la fase 5.
- PostgreSQL y MySQL usan `pg_dump`, `pg_restore`, `mysqldump` y equivalentes. Balam los detecta y comprueba su versión.
- La contraseña nunca va en los argumentos del proceso, porque otros usuarios los pueden ver.
- SQLite usa `VACUUM INTO`. SQL Server usa `BACKUP DATABASE`, que escribe en el disco **del servidor**: la interfaz lo indica.
- Excel con `rust_xlsxwriter` y `calamine`.
- Programador: timers de systemd en Linux, `launchd` en macOS y Task Scheduler en Windows.

## Riesgos
| Riesgo | Respuesta |
|---|---|
| Una migración generada daña producción | Revisión obligatoria, destructivos desmarcados, respaldo previo y verificación del destino |
| El llavero está bloqueado cuando corre el respaldo | Falla visible; documentar un usuario de respaldo con credencial limitada |
| Copiar producción a local expone datos personales | Exclusión y enmascarado; advertencia en el asistente |
| `pg_dump` más antiguo que el servidor | Comprobar versión y detenerse con instrucciones |

## Preguntas abiertas
- No bloquea (usuario): ¿los servidores permiten `pg_cron` o Events? Se prueba en contenedores; donde falten, Balam explica qué activar.
- No bloquea (ingeniería): ¿incluir las herramientas de respaldo o pedir que se instalen?

## Éxito
- Respaldo → restauración → comparación sin diferencias en CI, por cada motor SQL.
- En un ejercicio con un bloqueo provocado, 4 de 5 personas encuentran la causa en menos de un minuto.
