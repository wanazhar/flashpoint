" Minimal fpt integration for Vim/Neovim.
command! -nargs=* Fpt call FptOpen(<q-args>)

function! FptOpen(query) abort
  let l:query = empty(a:query) ? '' : a:query
  let l:cmd = empty(l:query) ? 'fpt --list .' : 'fpt --filter ' . shellescape(l:query) . ' < /dev/null'
  if empty(l:query)
    let l:cmd = 'fpt --list .'
  endif
  let l:out = system(l:cmd)
  if v:shell_error != 0 && v:shell_error != 1
    echohl ErrorMsg | echomsg l:out | echohl None
    return
  endif
  let l:files = filter(split(l:out, "\n"), '!empty(v:val)')
  if empty(l:files)
    echomsg 'fpt: no matches'
    return
  endif
  execute 'edit ' . fnameescape(l:files[0])
endfunction
