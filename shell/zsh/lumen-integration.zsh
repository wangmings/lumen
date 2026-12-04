# Lumen zsh integration: OSC 133 semantic prompt markers (MIT).
#
# The markers are embedded in PS1 as zero-width prompt escapes so prompt
# redraws (SIGWINCH, reset-prompt, clear) keep them. A = prompt start,
# B = input start, C = command output start.

[[ -o interactive ]] || builtin return 0
(( ! ${+_lumen_semantic_loaded} )) || builtin return 0
builtin typeset -gi _lumen_semantic_loaded=1

_lumen_precmd() {
    builtin emulate -L zsh -o no_aliases
    builtin typeset -g PS1
    builtin typeset _lumen_a=$'%{\e]133;A\a%}'
    builtin typeset _lumen_b=$'%{\e]133;B\a%}'
    [[ $PS1 == *$'\e]133;A'* ]] || PS1="${_lumen_a}${PS1}"
    [[ $PS1 == *$'\e]133;B'* ]] || PS1="${PS1}${_lumen_b}"
}

_lumen_preexec() {
    builtin emulate -L zsh -o no_aliases
    builtin printf '\e]133;C\a'
}

# Report the shell working directory (OSC 7) so the terminal can track it
# for the workspace card (path + git branch).
_lumen_report_pwd() {
    builtin emulate -L zsh -o no_aliases
    builtin printf '\e]7;file://%s%s\a' "${HOST:-localhost}" "$PWD"
}

builtin autoload -Uz add-zsh-hook
add-zsh-hook precmd _lumen_precmd
add-zsh-hook preexec _lumen_preexec
add-zsh-hook chpwd _lumen_report_pwd
add-zsh-hook precmd _lumen_report_pwd
