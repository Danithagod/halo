# Written by Halo and read in place of ~/.bashrc, which it runs first. Turn it off with
# `shell_integration = false`.
# The key shows Halo that a report is from here, and not something a program printed.
__halo_key=${HALO_KEY:+halo=$HALO_KEY;}
unset HALO_KEY
# Bash ignores --rcfile in login mode. Load the Mac login files here instead.
if [[ $OSTYPE == darwin* && ${HALO_BASH_LOGIN-} == 1 ]]; then
  unset HALO_BASH_LOGIN
  [ -r /etc/profile ] && . /etc/profile
  for __halo_file in ~/.bash_profile ~/.bash_login ~/.profile ~/.bashrc; do
    if [ -r "$__halo_file" ]; then
      . "$__halo_file"
      break
    fi
  done
  unset __halo_file
else
  [ -r /etc/bash.bashrc ] && . /etc/bash.bashrc
  [ -r ~/.bashrc ] && . ~/.bashrc
fi
if [ -z "$__halo" ] && [ "${BASH_VERSINFO[0]}" -ge 5 ]; then
  __halo=1
  __halo_escape() {
    __halo_text=${1//'%'/%25}
    __halo_text=${__halo_text//;/%3B}
    __halo_text=${__halo_text//$'\n'/%0A}
    __halo_text=${__halo_text//[[:cntrl:]]/ }
  }
  __halo_branch() {
    local at=${PWD%/} git head
    __halo_git=
    until [ -e "$at/.git" ]; do
      [ -z "$at" ] && return
      at=${at%/*}
    done
    git=$at/.git
    if [ -f "$git" ]; then
      read -r head <"$git"
      head=${head#gitdir: }
      head=${head%$'\r'}
      case $head in
        # Not to another computer.
        [/\\][/\\?]*) return ;;
        /* | ?:*) git=$head ;;
        *) git=$at/$head ;;
      esac
    fi
    [ -r "$git/HEAD" ] && read -r head <"$git/HEAD" || return
    case $head in
      ref:*) head=${head#ref: } __halo_git=${head#refs/heads/} ;;
      *) __halo_git=${head:0:7} ;;
    esac
    __halo_git=${__halo_git//[[:cntrl:]]/}
    [ "${#__halo_git}" -gt 32 ] && __halo_git=${__halo_git:0:31}…
  }
  # The prompt that is chosen in Halo. The names in it are variables, so nothing in them runs.
  __halo_style() {
    local -a set
    local i=1 before=
    [ -n "$HALO_PROMPT" ] && [ -r "$HALO_PROMPT-bash" ] && mapfile -t set <"$HALO_PROMPT-bash"
    if [[ $PS1 == *'${__halo_on}'* ]]; then
      # Something may have been put before it, like the name of a Python environment.
      before=${PS1%%'${__halo_on}'*}
    elif [ "${#set[@]}" -ge 5 ]; then
      __halo_own=$PS1
      # A title it has set would stay as it is from here on.
      [ -n "$__halo_titled" ] && printf '\e]0;\a'
      __halo_titled=
    fi
    if [ "${#set[@]}" -lt 5 ]; then
      __halo_titled=1
      [[ $PS1 == *'${__halo_on}'* ]] && PS1=$before$__halo_own
      return
    fi
    __halo_dir=${PWD//[[:cntrl:]]/}
    [[ $__halo_dir == "$HOME" || $__halo_dir == "$HOME"/* ]] && __halo_dir="~${__halo_dir:${#HOME}}"
    __halo_name=${__halo_dir##*/}
    __halo_name=${__halo_name:-/}
    [[ $__halo_dir == */*/*/*/* ]] && __halo_dir="…/${__halo_dir#"${__halo_dir%/*/*/*}"/}"
    __halo_branch
    [ -n "$__halo_git" ] && i=2
    [ "$__halo_code" != 0 ] && i=$((i + 2))
    PS1=$before${set[i]}
  }
  __halo_prompt() {
    local status=$? number='\!' dir=$PWD
    # An empty line isn't a command, so what failed before it is shown once.
    __halo_code=0
    [ -n "$__halo_ran" ] && __halo_code=$status
    __halo_ran=
    __halo_number=${number@P}
    if [ "$PWD" != "$__halo_pwd" ]; then
      __halo_pwd=$PWD
      # Git Bash and MSYS2 say where a folder is on Windows.
      [ -n "$MSYSTEM" ] && dir=/$(builtin pwd -W)
      __halo_escape "$dir"
      printf '\e]7;%sfile://%s\a' "$__halo_key" "$__halo_text"
    fi
    printf '\e]133;D;%s%s\a\e]133;A;%s\a' "$__halo_key" "$status" "$__halo_key"
    return "$status"
  }
  __halo_mark() {
    local status=$?
    __halo_style
    [[ $PS1 == *"133;B;$__halo_key"* ]] || PS1+="\\[\\e]133;B;$__halo_key\\a\\]"
    return "$status"
  }
  __halo_run() {
    local entry number key=cmdline_url
    entry=$(HISTTIMEFORMAT= builtin history 1)
    read -r number entry <<<"$entry"
    # The history didn't grow, so this can be an older command: Halo checks it on the screen.
    [ "$1" = "$__halo_number" ] && key=maybe_url
    __halo_escape "${entry:0:2000}"
    printf '\e]133;C;%s%s=%s\a' "$__halo_key" "$key" "$__halo_text"
  }
  # The first part says nothing and sets the variable, which `$(…)` can't.
  PS0='${PS0:$((__halo_ran=1,0)):0}$(__halo_run \!)'$PS0
  if [ "${BASH_VERSINFO[0]}${BASH_VERSINFO[1]}" -ge 51 ]; then
    PROMPT_COMMAND=(__halo_prompt "${PROMPT_COMMAND[@]}" __halo_mark)
  else
    PROMPT_COMMAND="__halo_prompt;${PROMPT_COMMAND:+${PROMPT_COMMAND%;};}__halo_mark"
  fi
fi
