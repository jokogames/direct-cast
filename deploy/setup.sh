#!/bin/sh
# Prepares a machine, once, as root, to receive Direct Cast deployments. Idempotent: run again,
# it changes nothing that is already right.
#
#   sh setup.sh "<deployment public key>"
#
# It makes, if missing:
#   the direct-cast system user, which deployments log in as (never root)
#   the web directory /var/www/html/direct-cast, owned by that user
#   the public key in that user's authorized_keys, with `restrict` (no forwarding, no pty)
#
# It assumes Apache already serves /var/www/html at the site root, and touches no web server
# configuration.
set -eu

NAME=direct-cast
HOME_DIR=/home/$NAME
WEB_DIR=/var/www/html/$NAME
PUBKEY=${1:-}

say() { echo "==> $1"; }
die() { echo "error: $1" >&2; exit 1; }

[ "$(id -u)" = 0 ] || die "run as root"
[ -n "$PUBKEY" ] || die "usage: sh setup.sh \"<public key>\""
case "$PUBKEY" in
    ssh-*|ecdsa-*) ;;
    *) die "that does not look like an SSH public key" ;;
esac
[ -d /var/www/html ] || die "/var/www/html does not exist"

if ! id "$NAME" >/dev/null 2>&1; then
    say "creating the $NAME user"
    useradd --system --create-home --home-dir "$HOME_DIR" --shell /bin/sh "$NAME"
fi
# '*' rather than the '!' useradd leaves: no password login, but not "locked", which some
# sshd setups refuse even for key logins.
usermod -p '*' "$NAME"

if [ ! -d "$WEB_DIR" ]; then
    say "creating $WEB_DIR"
    install -d -m 755 "$WEB_DIR"
fi
chown "$NAME:$NAME" "$WEB_DIR"

install -d -o "$NAME" -g "$NAME" -m 700 "$HOME_DIR/.ssh"
KEYS=$HOME_DIR/.ssh/authorized_keys
[ -f "$KEYS" ] || install -o "$NAME" -g "$NAME" -m 600 /dev/null "$KEYS"
LINE="restrict $PUBKEY"
if ! grep -qxF "$LINE" "$KEYS"; then
    say "authorising the deployment key"
    echo "$LINE" >> "$KEYS"
fi
say "set up: deployments log in as $NAME and write to $WEB_DIR"
