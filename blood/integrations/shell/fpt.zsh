# Source this file to bind Ctrl-T to the fpt picker.
fpt-widget() {
  LBUFFER="$(fpt | head -n1)"
}
zle -N fpt-widget
bindkey '^T' fpt-widget 2>/dev/null || true
