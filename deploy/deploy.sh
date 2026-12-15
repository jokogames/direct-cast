#!/usr/bin/env bash
# Publishes the Direct Cast page at https://<host>/direct-cast/. The app is downloaded from the GitHub
# release; the page lists its files through the site's /shared/joko.js. Run by the CI on a version
# tag; works by hand as well.
#
#   deploy/deploy.sh --host <host> --version <x.y.z>
#                    [--user <user>]          default none (required)
#                    [--key <private key>]    default ~/.ssh/id_ed25519
#                    [--stage-only]           build the page into target/site, upload nothing
#
# The host is always given on the command line, never written here.
set -euo pipefail
cd "$(dirname "$0")/.."

host=
user=
key="$HOME/.ssh/id_ed25519"
version=
stage_only=false
while (($#)); do
    case "$1" in
        --host) shift; host="$1" ;;
        --user) shift; user="$1" ;;
        --key) shift; key="$1" ;;
        --version) shift; version="$1" ;;
        --stage-only) stage_only=true ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done

say() { printf '\033[36m==> %s\033[0m\n' "$*"; }
die() { echo "error: $*" >&2; exit 1; }

[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+ ]] || die "--version must look like 1.2.3"
if ! $stage_only; then
    [[ -n "$host" && -n "$user" ]] || die "--host and --user are required"
    [[ -f "$key" ]] || die "no SSH key at $key (--key)"
fi

web_dir=/var/www/html/direct-cast
stage=target/site
say "staging the page"
rm -rf "$stage"
mkdir -p "$stage"
sed -e "s|__VERSION__|$version|g" -e "s|__DATE__|$(date -u +%Y-%m-%d)|g" \
    deploy/site/index.html > "$stage/index.html"
cp logo/logo.svg "$stage/favicon.svg"
if $stage_only; then
    say "staged, nothing uploaded: $stage"
    exit 0
fi

ssh_opts=(-i "$key" -o BatchMode=yes -o ConnectTimeout=20)
remote="$user@$host"
say "uploading to $host"
ssh "${ssh_opts[@]}" "$remote" "install -d -m 755 $web_dir"
scp "${ssh_opts[@]}" "$stage/index.html" "$remote:$web_dir/.index.html.new"
scp "${ssh_opts[@]}" "$stage/favicon.svg" "$remote:$web_dir/favicon.svg"
# A rename is atomic: a visitor gets either the old page or the new one. The executable the page
# once served itself is gone: the release has it.
ssh "${ssh_opts[@]}" "$remote" "chmod 644 $web_dir/favicon.svg $web_dir/.index.html.new && mv -f $web_dir/.index.html.new $web_dir/index.html && rm -f $web_dir/*.exe"

url="https://$host/direct-cast/"
say "checking $url"
code=$(curl -s -o /dev/null -w '%{http_code}' "$url")
[[ "$code" == 200 ]] || die "the page answered $code"
curl -s "$url" | grep -q "$version" || die "the page does not show version $version"
printf '\033[32mDirect Cast %s is online at %s\033[0m\n' "$version" "$url"
