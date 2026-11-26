# my_gnu_utils

Небольшие утилиты для терминала, которых не хватает в обычном наборе GNU:
работа с файлами через буфер обмена и звуковые сигналы по выводу команд.
Linux, Rust.

## Что внутри

| Утилита | Что делает |
|---|---|
| `clip` | копирует и вырезает файлы из терминала: `copy`, `cut`, `append`, `paste` |
| `chime` | слушает вывод команды и играет MIDI-ноты по шаблонам (регулярки) |

## Установка

```bash
git clone https://github.com/denizsincar29/my_gnu_utils
cd my_gnu_utils
./install.sh              # ~/.local/bin + ~/.config/my_gnu
./install.sh --system     # /usr/local/bin + /etc/my_gnu (через sudo)
```

`install.sh` собирает оба бинарника через `cargo build --release`, ставит их и
кладёт конфиги (существующие не перезаписывает). Всё установленное
записывается в `manifest.txt`, поэтому удаление точное:

```bash
./install.sh --uninstall
```

Без Rust: положи готовые бинарники в `dist/` и запусти `./install.sh --no-build`.

## clip

```bash
clip copy report.pdf photos/       # положить в буфер (копировать)
clip cut  old.txt                  # положить в буфер (вырезать)
clip append more.txt               # добавить ещё файл к текущему буферу
clip show                          # что сейчас в буфере

cd /куда/надо
clip paste                         # вставить: copy копирует, cut переносит

clip config list                   # настройки
clip config set system_clipboard true
clip config get system_clipboard
clip config path                   # где лежит конфиг
```

Состояние лежит в `$TMPDIR/clipboard` (переопределяется `$CLIP_STATE`), поэтому
буфер живёт между вызовами и оболочками.

Если в `/etc/my_gnu/clip.toml` включено `system_clipboard = true`, пути
дополнительно попадают в настоящий буфер обмена файлов: в X11 через `xclip`
(для «вырезать» — `x-special/gnome-copied-files` с пометкой cut, Caja и
Nautilus понимают это как перемещение), в Wayland через `wl-copy`. Тогда файлы
можно вставить прямо в файловом менеджере.

## chime

```bash
sudo apt upgrade | chime --scenario apt
```

Вывод apt проходит насквозь, но когда apt спрашивает про конфиг-файл, звучит
`F#4 G#4 C5` (быстро), а когда ставит пакет — `C4 E4 G4` (веско). Раскладка
«событие → ноты» задаётся в конфиге.

```bash
make 2>&1 | chime --chime "C4E4G4"      # ноты на каждой строке
make 2>&1 | chime -s build -f           # и фильтровать вывод по шаблонам
rsync ... | chime --progress            # хроматизм по прогрессу, A2 → A6
chime --dry-run ...                     # печатать ноты вместо MIDI

chime config list                       # настройки
chime config set velocity 40            # тише
chime config set progress_step 10       # пик каждые 10 %
```

Прогресс распознаётся в трёх видах: проценты (`45%`, `45,5%`), дроби
(`3/10`) и полоски (`[####      ]`, `[===>   ]`). Процент переводится в ноту
линейно между `progress_from` и `progress_to`, нота звучит стаккато
`progress_staccato_ms`; шаг настраивается `progress_step` (1, 2, 5, 10 %).
Сценарий может включить прогресс сам: `progress = true` в его секции.

Ноты: имя + октава, подряд или через пробел — `C4E4G4`, `C4 E4 G4`,
`F#4, G#4, C5`.

Конфиг: `~/.config/my_gnu/chime.toml` (или `/etc/my_gnu/chime.toml`).
Устройство — raw-MIDI из `/dev/snd` (`ls /dev/snd/midi*`); если устройства нет
или оно не открылось, вместо нот подаётся звонок терминала.

### Схема конфига

```toml
device = "midiC4D0"
velocity = 100
note_ms = 180

[patterns]
apt_config_question = '(?i)(файл конфигурации|configuration file).*(измен|differ)'
apt_done = '(?i)^(Настройка|Setting up) \S+'

[scenarios.apt.notes]
apt_config_question = "F#4 G#4 C5"
apt_done = "C4 E4 G4"

[scenarios.apt.ms]
apt_config_question = 70
apt_done = 260
```

Шаблоны — обычные регулярки (тот же синтаксис, что у ripgrep). Они нужны
только для сигналов: без `-f` вывод не фильтруется.

## Сборка из исходников

```bash
cargo build --release    # target/release/clip, target/release/chime
cargo test               # разбор нот, шаблоны, прогресс
```

## Лицензия

MIT.
