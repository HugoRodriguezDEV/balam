# Fase 4 — Conectividad

**Cubre:** 1.5a, 1.5d, 1.6b

## Problema
Muchas bases de producción solo se alcanzan por un servidor intermedio o piden un segundo factor, y SQL Server todavía no funciona. Sin esto, parte de los servidores reales queda fuera.

## Objetivos
- Conectar por SSH sin abrir una terminal.
- Completar un inicio de sesión con segundo factor sin guardar el código.
- Que SQL Server ofrezca lo mismo que los otros motores en las fases 2 y 3.

## Fuera de alcance
- **Cliente VPN propio:** lo resuelve el sistema (1.5c).
- **Kerberos y autenticación integrada de Windows:** se evalúa si alguien lo necesita.

## Historias
- Como desarrollador, quiero entrar a una base privada pasando por un bastión.
- Como usuario de una empresa con MFA, quiero escribir mi código cuando el servidor lo pida.
- Como desarrollador, quiero consultar SQL Server con la misma interfaz.

## Requisitos P0

### 1.5c VPN (viene de la fase 2)
- [ ] Conecta a un servidor accesible solo por una interfaz VPN.
- [ ] Si la red deja de responder sin cerrar la conexión, se avisa en un máximo de 60 segundos; ninguna escritura se reintenta.

### 1.5a Túneles SSH
- [ ] Autenticación por agente, llave (con o sin frase) y contraseña; los secretos van al llavero.
- [ ] SSH y TLS se pueden usar por separado o juntos, en todos los motores de servidor. SSH protege hasta el bastión; TLS, hasta la base.
- [ ] Verifica la huella con `known_hosts`. La primera vez la muestra y pregunta; si cambió, bloquea.
- [ ] El puerto local escucha solo en `127.0.0.1` y se cierra con la sesión.
- [ ] Si el túnel cae, se avisa y no se reintentan escrituras.
- [ ] TLS a través del túnel sigue verificando el nombre del servidor real, no `127.0.0.1`.

### 1.5d Autenticación multifactor
- [ ] SSH con `keyboard-interactive`: muestra las preguntas del servidor y acepta códigos de un solo uso.
- [ ] Los códigos no se guardan ni aparecen en logs; los tokens van al llavero o solo a memoria.
- [ ] Un código vencido permite reintentar sin reescribir el perfil.

### 1.6b SQL Server
- [ ] Usuario y contraseña con TLS, instancias con nombre y puerto propio.
- [ ] Cumple los criterios P0 de las fases 2 y 3, con las excepciones escritas aquí.
- [ ] Reconoce lotes separados por `GO`.
- [ ] Cancelar una consulta deja la sesión utilizable o la reconecta avisando que la transacción se perdió.
- [ ] Solo lectura: SQL Server no ofrece un modo de sesión equivalente. Balam aplica el análisis del SQL, avisa de que falta la segunda capa y recomienda un usuario con solo `db_datareader`.

## Requisitos P1
- SQL Server en Azure con Microsoft Entra ID y MFA en el navegador.
- Varios saltos SSH y lectura de `~/.ssh/config`.
- Tokens temporales de bases administradas (por ejemplo, AWS IAM).

## Diseño técnico
- SSH con `russh`, dentro del núcleo, para no depender del binario `ssh`.
- SQL Server con `tiberius`. No usa `sqlx`, así que antes conviene extraer un trait de motor de `Session`.
- Pruebas de CI con un contenedor OpenSSH y otro de SQL Server.

## Riesgos
| Riesgo | Respuesta |
|---|---|
| `sqlx` verifica el nombre contra la dirección a la que conecta, que en un túnel es local | Prototipo al inicio de la fase; es un requisito que bloquea la entrega |
| `tiberius` podría no permitir cancelar o estar poco mantenido | Evaluarlo primero; plan B: cerrar y reconectar, u ODBC |
| Entra ID exige registrar una aplicación | Resolver quién la registra antes de empezar ese P1 |

## Preguntas abiertas
- No bloquea (usuario): ¿alguien necesita Entra ID? Se asume que basta el código por SSH.
- **Bloquea (ingeniería):** ¿`tiberius` cubre lo necesario? Prototipo corto.

## Éxito
- Pruebas automáticas de túnel, huella cambiada y código MFA por SSH en CI.
- Las pruebas comunes de motores pasan en SQL Server, salvo las excepciones escritas.
