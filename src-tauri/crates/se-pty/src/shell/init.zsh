# Only .zshenv is redirected. Let zsh load all subsequent files normally,
# including any change to ZDOTDIR made by the real .zshenv.
if (( ${+__SE_ZDOTDIR} )); then
  export ZDOTDIR=$__SE_ZDOTDIR
  unset __SE_ZDOTDIR
else
  unset ZDOTDIR
fi
if [[ -r ${ZDOTDIR-$HOME}/.zshenv ]]; then
  builtin source "${ZDOTDIR-$HOME}/.zshenv"
fi
[[ -o interactive ]] || return

function __se_preexec {
  typeset -g __se_running=1
  builtin printf '\033]133;C\a'
}
function __se_precmd {
  local result=$?
  if (( ${+__se_running} )); then
    builtin printf '\033]133;D;%d\a' "$result"
    unset __se_running
  fi
  builtin printf '\033]133;A\a'
}
# ZLE runs this after drawing PS1. Compose with framework widgets rather
# than rewriting PS1 (which many themes rebuild asynchronously).
function __se_line_init { builtin printf '\033]133;B\a' }
function __se_install {
  precmd_functions=(${precmd_functions:#__se_install})
  autoload -Uz add-zle-hook-widget
  add-zle-hook-widget line-init __se_line_init
}
preexec_functions+=(__se_preexec)
precmd_functions+=(__se_precmd __se_install)
