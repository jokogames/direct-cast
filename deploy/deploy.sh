#!/usr/bin/env bash
# Publishes a Direct Cast build at https://<host>/direct-cast/: the executable and its download
# page. Run by the CI on a version tag; works by hand as well. The machine must have been set up
# once with deploy/setup.sh.
#
#   deploy/deploy.sh --host <host> --user <user> --exe <path to direct-cast.exe> --version <x.y.z>
#                    [--key <private key>]    default ~/.ssh/id_ed25519
#                    [--stage-only]           build the site into target/site, upload nothing
#
# The machine and the user are always given on the command line, never written here.
set -euo pipefail
cd "$(dirname "$0")/.."

host=
user=
key="$HOME/.ssh/id_ed25519"
exe=
version=
stage_only=false
while (($#)); do
    case "$1" in
        --host) shift; host="$1" ;;
        --user) shift; user="$1" ;;
        --key) shift; key="$1" ;;
        --exe) shift; exe="$1" ;;
        --version) shift; version="$1" ;;
        --stage-only) stage_only=true ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done

say() { printf '\033[36m==> %s\033[0m\n' "$*"; }
die() { echo "error: $*" >&2; exit 1; }

[[ -f "$exe" ]] || die "no executable at '$exe' (--exe)"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+ ]] || die "--version must look like 1.2.3"
if ! $stage_only; then
    [[ -n "$host" && -n "$user" ]] || die "--host and --user are required"
    [[ -f "$key" ]] || die "no SSH key at $key (--key)"
fi

web_dir=/var/www/html/direct-cast
stage=target/site

say "staging the site"
rm -rf "$stage"
mkdir -p "$stage"
cp "$exe" "$stage/direct-cast.exe"
size=$(awk -v b="$(wc -c < "$stage/direct-cast.exe")" 'BEGIN { printf "%.1f Mo", b / 1048576 }')
sha=$(sha256sum "$stage/direct-cast.exe" | cut -d ' ' -f 1)
sed -e "s|__VERSION__|$version|g" \
    -e "s|__SIZE__|$size|g" \
    -e "s|__SHA256__|$sha|g" \
    -e "s|__DATE__|$(date -u +%Y-%m-%d)|g" \
    deploy/site/index.html > "$stage/index.html"
if $stage_only; then
    say "staged, nothing uploaded: $stage"
    exit 0
fi

ssh_opts=(-i "$key" -o BatchMode=yes -o ConnectTimeout=20)
remote="$user@$host"

say "uploading to $host"
ssh "${ssh_opts[@]}" "$remote" "rm -rf $web_dir/.incoming && mkdir $web_dir/.incoming"
scp "${ssh_opts[@]}" "$stage/direct-cast.exe" "$stage/index.html" "$remote:$web_dir/.incoming/"

# Renames are atomic: a visitor gets either the old files or the new ones. The executable goes
# first so the new page never links to an old build.
say "installing"
ssh "${ssh_opts[@]}" "$remote" "set -e
cd $web_dir
chmod 644 .incoming/*
mv -f .incoming/direct-cast.exe direct-cast.exe
mv -f .incoming/index.html index.html
rmdir .incoming"

url="https://$host/direct-cast/"
say "checking $url"
page=$(curl -s "$url")
grep -q "$version" <<< "$page" || die "the page does not show version $version"
code=$(curl -s -o /dev/null -w '%{http_code}' -I "${url}direct-cast.exe")
[[ "$code" == 200 ]] || die "the executable answered $code"
printf '\033[32mDirect Cast %s is online at %s\033[0m\n' "$version" "$url"
