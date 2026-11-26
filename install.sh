#!/usr/bin/env bash
# Сборка и установка утилит из этого репозитория.
#
#   ./install.sh                 # в ~/.local/bin, конфиги в ~/.config/my_gnu
#   ./install.sh --system        # в /usr/local/bin, конфиги в /etc/my_gnu
#   ./install.sh --no-build      # взять готовые бинарники из dist/
#   ./install.sh --uninstall     # удалить всё, что было поставлено
#
# Манифест установленного лежит в <share>/my_gnu_utils/manifest.txt, поэтому
# удаление всегда точное: сносятся только файлы из манифеста.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SYSTEM=0
NO_BUILD=0
UNINSTALL=0

for arg in "$@"; do
	case "$arg" in
	--system) SYSTEM=1 ;;
	--no-build) NO_BUILD=1 ;;
	--uninstall) UNINSTALL=1 ;;
	-h | --help)
		sed -n '2,12p' "$0"
		exit 0
		;;
	*)
		echo "неизвестный аргумент: $arg" >&2
		exit 2
		;;
	esac
done

if [ "$SYSTEM" -eq 1 ]; then
	BIN_DIR=/usr/local/bin
	ETC_DIR=/etc/my_gnu
	SHARE_DIR=/usr/local/share/my_gnu_utils
	SUDO=sudo
else
	BIN_DIR="$HOME/.local/bin"
	ETC_DIR="$HOME/.config/my_gnu"
	SHARE_DIR="$HOME/.local/share/my_gnu_utils"
	SUDO=""
fi
# Переопределение каталогов (удобно для проверки установки во временный путь).
[ -n "${MY_GNU_BIN_DIR:-}" ] && BIN_DIR="$MY_GNU_BIN_DIR"
[ -n "${MY_GNU_ETC_DIR:-}" ] && ETC_DIR="$MY_GNU_ETC_DIR"
[ -n "${MY_GNU_SHARE_DIR:-}" ] && SHARE_DIR="$MY_GNU_SHARE_DIR"

MANIFEST="$SHARE_DIR/manifest.txt"
TOOLS=(clip chime)

if [ "$UNINSTALL" -eq 1 ]; then
	if [ ! -f "$MANIFEST" ]; then
		echo "манифеста нет: похоже, ничего не установлено ($MANIFEST)"
		exit 0
	fi
	while IFS= read -r f; do
		[ -n "$f" ] || continue
		$SUDO rm -rf "$f" && echo "удалён $f"
	done <"$MANIFEST"
	$SUDO rm -rf "$SHARE_DIR"
	echo "готово"
	exit 0
fi

# --- сборка ---------------------------------------------------------------
if [ "$NO_BUILD" -eq 0 ]; then
	if ! command -v cargo >/dev/null 2>&1; then
		echo "cargo не найден." >&2
		echo "Поставь Rust (curl -sSf https://sh.rustup.rs | sh) или запусти с --no-build, если в dist/ уже есть бинарники." >&2
		exit 1
	fi
	echo "== сборка =="
	(cd "$ROOT" && cargo build --release --workspace)
fi
SRC="$ROOT/target/release"
[ "$NO_BUILD" -eq 1 ] && SRC="$ROOT/dist"
for t in "${TOOLS[@]}"; do
	if [ ! -x "$SRC/$t" ]; then
		echo "нет бинарника $SRC/$t" >&2
		exit 1
	fi
done

# --- установка ------------------------------------------------------------
echo "== установка в $BIN_DIR =="
$SUDO mkdir -p "$BIN_DIR" "$SHARE_DIR"
: >"$MANIFEST"

for t in "${TOOLS[@]}"; do
	$SUDO install -m 755 "$SRC/$t" "$BIN_DIR/$t"
	echo "$BIN_DIR/$t" >>"$MANIFEST"
	echo "поставлен $BIN_DIR/$t"
done

# configs: не перезаписываем существующие, чтобы не затереть настройки
$SUDO mkdir -p "$ETC_DIR"
for c in clip chime; do
	dst="$ETC_DIR/$c.toml"
	if [ -e "$dst" ]; then
		echo "конфиг $dst уже есть — не трогаю"
		continue
	fi
	$SUDO install -m 644 "$ROOT/configs/$c.toml" "$dst"
	echo "$dst" >>"$MANIFEST"
	echo "конфиг $dst"
done

echo
echo "готово. Проверка:"
echo "  $BIN_DIR/clip --help"
echo "  $BIN_DIR/chime --help"
echo "Удаление: $0 --uninstall$([ "$SYSTEM" -eq 1 ] && echo ' --system')"
