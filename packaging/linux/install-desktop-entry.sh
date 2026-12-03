#!/usr/bin/env bash
set -euo pipefail

package_dir=$(cd -- "$(dirname -- "$0")" && pwd -P)
app_id=com.exordos.workspace-desktop
executable="$package_dir/workspace-desktop"

if [[ ! -x "$executable" ]]; then
    printf 'Workspace Desktop executable is missing from %s.\n' "$package_dir" >&2
    exit 1
fi

# Путь распаковки задаём как рабочий каталог. В Exec символы вроде % имеют особый смысл.
entry_path=${package_dir//\\/\\\\}
entry_path=${entry_path//$'\n'/\\n}
entry_path=${entry_path//$'\r'/\\r}
entry_path=${entry_path//$'\t'/\\t}
entry_path=${entry_path// /\\s}

data_dir=${XDG_DATA_HOME:-}
if [[ "$data_dir" != /* ]]; then
    data_dir="$HOME/.local/share"
fi

for icon in "$package_dir"/icons/hicolor/*/apps/"$app_id".*; do
    install -D -m 644 -- "$icon" "$data_dir/${icon#"$package_dir/"}"
done
touch -- "$data_dir/icons/hicolor"

# Значки должны быть на месте до публикации ярлыка.
applications_dir="$data_dir/applications"
mkdir -p -- "$applications_dir"
entry_tmp=$(mktemp -- "$applications_dir/.$app_id.XXXXXX")
trap 'rm -f -- "$entry_tmp"' EXIT
{
    cat -- "$package_dir/$app_id.desktop"
    printf 'Path=%s\n' "$entry_path"
} > "$entry_tmp"
chmod 644 -- "$entry_tmp"
mv -fT -- "$entry_tmp" "$applications_dir/$app_id.desktop"
printf 'Registered Workspace Desktop in %s.\n' "$applications_dir"
