#!/bin/sh
# Installs hcc and its herdr-app mod from the latest GitHub release, or from a checkout (--dev).
set -eu

repo=jkwill87/herdr-core-cron
mod_name=herdr-core-cron

usage() {
  cat <<'EOF'
usage: install.sh [--dev] [--version vX.Y.Z] [--bin-dir DIR] [--no-mod]

  --dev        build this checkout and symlink its mod instead of downloading a release
  --version    release tag to install (default: latest)
  --bin-dir    where to put hcc (default: the folder of the hcc on PATH, else ~/.local/bin)
  --no-mod     skip the herdr-app mod
EOF
}

die() {
  echo "install.sh: $*" >&2
  exit 1
}

dev=0
version=
bin_dir=
with_mod=1
while [ $# -gt 0 ]; do
  case $1 in
    --dev) dev=1 ;;
    --version) [ $# -ge 2 ] || die "--version needs a tag"; version=$2; shift ;;
    --bin-dir) [ $# -ge 2 ] || die "--bin-dir needs a folder"; bin_dir=$2; shift ;;
    --no-mod) with_mod=0 ;;
    -h | --help) usage; exit 0 ;;
    *) usage >&2; die "unknown option: $1" ;;
  esac
  shift
done

if [ -z "$bin_dir" ]; then
  if command -v hcc >/dev/null 2>&1; then
    bin_dir=$(dirname "$(command -v hcc)")
  else
    bin_dir=$HOME/.local/bin
  fi
fi
config=${XDG_CONFIG_HOME:-$HOME/.config}
mods=$config/herdr-app/mods
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

if [ "$dev" = 1 ]; then
  src=$(cd "$(dirname "$0")" && pwd)
  [ -f "$src/Cargo.toml" ] || die "--dev must run from a herdr-core-cron checkout"
  if command -v mise >/dev/null 2>&1; then
    (cd "$src" && mise exec -- cargo build --release --locked)
  else
    (cd "$src" && cargo build --release --locked)
  fi
  new_exe=$src/target/release/hcc
  mod_src=$src/mod
else
  command -v curl >/dev/null 2>&1 || die "needs curl"
  case $(uname -s)/$(uname -m) in
    Darwin/arm64) target=aarch64-apple-darwin ;;
    Linux/x86_64) target=x86_64-unknown-linux-musl ;;
    *) die "no release build for $(uname -s)/$(uname -m); clone the repo and run ./install.sh --dev" ;;
  esac
  if [ -n "$version" ]; then
    base=https://github.com/$repo/releases/download/$version
  else
    base=https://github.com/$repo/releases/latest/download
  fi
  asset=hcc-$target.tar.gz
  for f in "$asset" "$asset.sha256"; do
    curl -fsSL --proto =https -o "$tmp/$f" "$base/$f" || die "could not download $base/$f"
  done
  if command -v sha256sum >/dev/null 2>&1; then
    (cd "$tmp" && sha256sum -c "$asset.sha256" >/dev/null) || die "checksum mismatch for $asset"
  else
    (cd "$tmp" && shasum -a 256 -c "$asset.sha256" >/dev/null) || die "checksum mismatch for $asset"
  fi
  tar xzf "$tmp/$asset" -C "$tmp"
  new_exe=$tmp/hcc-$target/hcc
  mod_src=$tmp/hcc-$target/mod
fi

# Swap the binary in with a rename; overwriting a running binary in place can crash it.
mkdir -p "$bin_dir"
install -m 755 "$new_exe" "$bin_dir/.hcc.new"
mv -f "$bin_dir/.hcc.new" "$bin_dir/hcc"
echo "installed $bin_dir/hcc ($("$bin_dir/hcc" --version))"
case :$PATH: in
  *":$bin_dir:"*) ;;
  *) echo "note: $bin_dir is not on PATH" ;;
esac

if [ "$with_mod" = 1 ] && [ -d "$config/herdr-app" ]; then
  mkdir -p "$mods"
  dest=$mods/$mod_name
  if [ "$dev" = 1 ]; then
    if [ -e "$dest" ] && [ ! -L "$dest" ]; then
      rm -rf "$mods/.$mod_name.bak"
      mv "$dest" "$mods/.$mod_name.bak"
    fi
    ln -sfn "$mod_src" "$dest"
    echo "linked $dest -> $mod_src"
  else
    if [ -L "$dest" ]; then
      rm "$dest"
    fi
    rm -rf "$mods/.$mod_name.new" "$mods/.$mod_name.old"
    cp -R "$mod_src" "$mods/.$mod_name.new"
    if [ -d "$dest" ]; then
      mv "$dest" "$mods/.$mod_name.old"
    fi
    mv "$mods/.$mod_name.new" "$dest"
    rm -rf "$mods/.$mod_name.old"
    echo "installed the mod in $dest"
  fi

  echo "reload herdr-app to pick up the mod"
fi

if "$bin_dir/hcc" daemon status >/dev/null 2>&1; then
  "$bin_dir/hcc" daemon restart
else
  echo "start the scheduler with: hcc daemon start"
fi
echo "check the setup with: hcc doctor"
