# Written by Halo as the .zshenv of a folder zsh starts in. It puts the real folder back, so
# every other startup file is the user's own. Turn it off with `shell_integration = false`.
if [[ -n ${HALO_ZDOTDIR+x} ]]; then
  export ZDOTDIR=$HALO_ZDOTDIR
  unset HALO_ZDOTDIR
else
  unset ZDOTDIR
fi
# The key shows Halo that a report is from here, and not something a program printed.
__halo_key=${HALO_KEY:+halo=$HALO_KEY;}
unset HALO_KEY
[[ -r ${ZDOTDIR:-$HOME}/.zshenv ]] && source ${ZDOTDIR:-$HOME}/.zshenv
if [[ -o interactive && -z $__halo ]]; then
  __halo=1
  __halo_escape() {
    REPLY=${1//'%'/%25}
    REPLY=${REPLY//;/%3B}
    REPLY=${REPLY//$'\n'/%0A}
    REPLY=${REPLY//[[:cntrl:]]/ }
  }
  __halo_branch() {
    local at=${PWD%/} git head
    REPLY=
    until [[ -e $at/.git ]]; do
      [[ -z $at ]] && return
      at=${at%/*}
    done
    git=$at/.git
    if [[ -f $git ]]; then
      read -r head <$git
      head=${head#gitdir: }
      # Not to another computer.
      [[ $head == [/\\][/\\?]* ]] && return
      [[ $head == /* ]] && git=$head || git=$at/$head
    fi
    [[ -r $git/HEAD ]] && read -r head <$git/HEAD || return
    if [[ $head == ref:* ]]; then
      REPLY=${${head#ref: }#refs/heads/}
    else
      REPLY=${head[1,7]}
    fi
  }
  # The prompt that is chosen in Halo. The names in it are in psvar, so nothing in them runs.
  __halo_style() {
    emulate -L zsh
    local file=$HALO_PROMPT-zsh before= dir i=2 REPLY
    local -a set
    [[ -n $HALO_PROMPT && -r $file ]] && set=("${(@f)$(<$file)}")
    if [[ $PROMPT == *%9v* ]]; then
      # Something may have been put before it, like the name of a Python environment.
      before=${PROMPT%%'%9v'*}
    elif (( $#set >= 5 )); then
      __halo_own=$PROMPT __halo_right=$RPROMPT
      # A title it has set would stay as it is from here on.
      [[ -n $__halo_titled ]] && printf '\e]0;\a'
      __halo_titled=
    fi
    if (( $#set < 5 )); then
      __halo_titled=1
      [[ $PROMPT == *%9v* ]] && PROMPT=$before$__halo_own RPROMPT=$__halo_right
      return
    fi
    dir=$PWD
    [[ $dir == $HOME || $dir == $HOME/* ]] && dir="~${dir#$HOME}"
    psvar[6]=${${dir##*/}:-/}
    [[ $dir == */*/*/*/* ]] && dir="…/${dir#${dir%/*/*/*}/}"
    psvar[5]=$dir
    __halo_branch
    (( $#REPLY > 32 )) && REPLY=${REPLY[1,31]}…
    psvar[7]=$REPLY
    psvar[8]=$__halo_code
    psvar[9]=
    psvar=("${(@)psvar//[[:cntrl:]]/}")
    [[ -n $REPLY ]] && i=3
    (( __halo_code )) && (( i += 2 ))
    PROMPT=$before${set[i]//$'\v'/$'\n'} RPROMPT=
  }
  __halo_prompt() {
    local code=$? REPLY
    # An empty line isn't a command, so what failed before it is shown once.
    __halo_code=$(( __halo_ran ? code : 0 ))
    __halo_ran=0
    # After what the user's own files have for each prompt.
    if [[ $precmd_functions[-1] != __halo_style ]]; then
      precmd_functions=(${precmd_functions:#__halo_style} __halo_style)
      __halo_style
    fi
    __halo_escape "$PWD"
    printf '\e]133;D;%s%s\a\e]7;%sfile://%s\a\e]133;A;%s\a' \
      "$__halo_key" "$code" "$__halo_key" "$REPLY" "$__halo_key"
    return $code
  }
  __halo_run() {
    local REPLY
    __halo_ran=1
    __halo_escape "${1[1,2000]}"
    printf '\e]133;C;%scmdline_url=%s\a' "$__halo_key" "$REPLY"
  }
  typeset -ag precmd_functions preexec_functions
  precmd_functions=(__halo_prompt $precmd_functions)
  preexec_functions+=(__halo_run)
fi
