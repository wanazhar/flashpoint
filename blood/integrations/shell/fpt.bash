# Source this file to bind Ctrl-T to the fpt picker.
_fpt_pick() {
  local selected
  selected="$(fpt)" || return
  READLINE_LINE="${selected}"
  READLINE_POINT=${#READLINE_LINE}
}
bind -x '"\C-t": _fpt_pick' 2>/dev/null || true
