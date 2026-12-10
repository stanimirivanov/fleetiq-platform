#!/usr/bin/env bash
# Install the reviewed formatter without changing the system Perl installation.
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
tools="$root/target/tools"
destination="$tools/pgformatter"
version=5.11
checksum=563619e13294b3db55d7a98a761786024ea3609d007fa94654a69a7346b8fd67
unset PERL5OPT PERL5LIB PERLLIB

if [[ -e "$destination" || -L "$destination" ]]; then
    if [[ $(perl "$destination/pg_format" --version) != "pg_format version $version" ]]; then
        printf 'Remove the old formatter at %s and rerun this installer.\n' "$destination" >&2
        exit 1
    fi
    exit 0
fi

mkdir -p "$tools"
scratch=$(mktemp -d "$tools/.pgformatter.XXXXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
    --connect-timeout 10 --max-time 60 --retry 2 --output "$scratch/source.tar.gz" \
    "https://codeload.github.com/darold/pgFormatter/tar.gz/refs/tags/v$version"
(
    cd "$scratch"
    printf '%s  source.tar.gz\n' "$checksum" | sha256sum --check --status
)
mkdir "$scratch/formatter"
tar -xzf "$scratch/source.tar.gz" -C "$scratch/formatter" --strip-components=1 -- \
    "pgFormatter-$version/pg_format" "pgFormatter-$version/lib"
test "$(perl "$scratch/formatter/pg_format" --version)" = "pg_format version $version"
mv -T -- "$scratch/formatter" "$destination"
printf 'Installed pgFormatter %s at %s.\n' "$version" "$destination"
