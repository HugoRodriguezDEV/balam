#!/usr/bin/env bash
# Bastión desechable para la prueba `ssh`. Escucha en 127.0.0.1:52222.
# Uso: scripts/ssh-server.sh start <carpeta> | stop
set -euo pipefail
name=balam-ssh
if [ "$1" = stop ]; then
  docker rm -f $name >/dev/null 2>&1 || true; exit
fi
mkdir -p "$2"; cd "$2"
for k in plain locked; do rm -f $k $k.pub; done
ssh-keygen -qt ed25519 -N '' -C prueba -f plain
ssh-keygen -qt rsa -b 3072 -N 'frase inventada' -C prueba -f locked
cat plain.pub locked.pub > authorized_keys
cat > sshd.sh <<'S'
set -e
apt-get update -qq && apt-get install -qqy openssh-server libpam-google-authenticator >/dev/null
mkdir -p /run/sshd /etc/ssh/keys
for u in clave llave codigo; do
  useradd -m -s /usr/sbin/nologin $u; echo "$u:contraseña-inventada" | chpasswd
  install -o $u -m 600 /t/authorized_keys /etc/ssh/keys/$u
done
# Códigos de un solo uso: el servidor borra cada uno al aceptarlo.
printf '%s\n' JBSWY3DPEHPK3PXPJBSWY3DPEH '" TOTP_AUTH' 11111111 22222222 33333333 44444444 55555555 66666666 > /home/codigo/.google_authenticator
chown codigo /home/codigo/.google_authenticator; chmod 400 /home/codigo/.google_authenticator
printf 'auth required pam_google_authenticator.so\naccount required pam_permit.so\nsession required pam_permit.so\n' > /etc/pam.d/sshd
cat > /etc/ssh/sshd_config <<'C'
Port 52222
ListenAddress 127.0.0.1
HostKey /etc/ssh/ssh_host_ed25519_key
HostKey /etc/ssh/ssh_host_rsa_key
AuthorizedKeysFile /etc/ssh/keys/%u
UsePAM yes
PasswordAuthentication no
KbdInteractiveAuthentication no
MaxStartups 100
PerSourcePenalties no
Match User codigo
  KbdInteractiveAuthentication yes
  AuthenticationMethods publickey,keyboard-interactive
Match User llave
  AuthenticationMethods publickey
C
# `clave` usa la contraseña del sistema: otro sshd con su propia pila PAM.
sed -e 's/52222/52223/' -e 's/^PasswordAuthentication no/PasswordAuthentication yes/' \
  -e 's/^UsePAM yes/UsePAM no/' -e '/^Match/,$d' /etc/ssh/sshd_config > /etc/ssh/sshd_password
/usr/sbin/sshd -f /etc/ssh/sshd_password
exec /usr/sbin/sshd -D -e
S
docker rm -f $name >/dev/null 2>&1 || true
docker run -d --name $name --network host --add-host otro.example.com:127.0.0.1 -v "$PWD:/t:ro" debian:trixie-slim bash /t/sshd.sh >/dev/null
for _ in $(seq 90); do
  ssh-keyscan -p 52222 127.0.0.1 2>/dev/null | grep -q ed25519 && exit
  sleep 1
done
docker logs $name; exit 1
