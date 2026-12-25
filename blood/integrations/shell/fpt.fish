# Source this file to bind Ctrl-T to the fpt picker.
function fpt-pick
    set -l selected (fpt)
    if test -n "$selected"
        commandline -r -- $selected
        commandline -f repaint
    end
end
bind \ct fpt-pick 2>/dev/null || true
