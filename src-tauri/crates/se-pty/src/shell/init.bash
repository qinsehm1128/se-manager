if [[ ${HISTFILE-} == "$HOME/.bash_history" ]]; then HISTFILE=$__SE_HOME/.bash_history; fi
export HOME=$__SE_HOME
unset __SE_HOME

# bash normally reads just the first readable login file.
for __se_file in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
  if [[ -f $__se_file && -r $__se_file ]]; then
    builtin source "$__se_file"
    break
  fi
done
unset __se_file

__se_status() {
  __se_code=$?
  __se_armed=
  if [[ ${__se_ready-} ]]; then builtin printf '\033]133;D;%d\a' "$__se_code" >&2; fi
  __se_ready=1
  return "$__se_code"
}
__se_prompt() {
  local a='\[\e]133;A\a\]' b='\[\e]133;B\a\]'
  [[ ${PS1-} == *"$a"* ]] || PS1=$a${PS1-}
  [[ $PS1 == *"$b"* ]] || PS1=$PS1$b
  __se_armed=1
}
__se_preexec() {
  if [[ ${__se_armed-} && $BASH_COMMAND != __se_status && ! ${READLINE_LINE+x} ]]; then
    __se_armed=
    builtin printf '\033]133;C\a' >&2
  fi
}
if (( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4) )); then
  PS0=${PS0-}'\e]133;C\a'
elif [[ $(declare -p preexec_functions 2>/dev/null) == 'declare -a'* ]]; then
  preexec_functions+=(__se_preexec)
elif [[ -z $(trap -p DEBUG) ]]; then
  trap __se_preexec DEBUG
else
  # On old bash there is no PS0. Never displace a user's DEBUG trap.
  return 0
fi
if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == 'declare -a'* ]]; then
  PROMPT_COMMAND=(__se_status "${PROMPT_COMMAND[@]}" __se_prompt)
else
  PROMPT_COMMAND=$'__se_status\n'${PROMPT_COMMAND-}$'\n__se_prompt'
fi
