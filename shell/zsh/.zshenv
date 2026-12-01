# Lumen zsh bootstrap (MIT).
#
# zsh is started with ZDOTDIR pointing here. This shim restores the user's
# ZDOTDIR, loads their .zshenv, then lets zsh load our .zprofile/.zshrc
# wrappers (which source the real files first).

if [[ -n "${LUMEN_ORIG_ZDOTDIR+x}" ]]; then
    builtin typeset -g _lumen_user_zdotdir="$LUMEN_ORIG_ZDOTDIR"
    builtin typeset -gi _lumen_had_zdotdir=1
else
    builtin typeset -g _lumen_user_zdotdir="$HOME"
    builtin typeset -gi _lumen_had_zdotdir=0
fi

ZDOTDIR="$_lumen_user_zdotdir"
[[ ! -r "$ZDOTDIR/.zshenv" ]] || builtin source -- "$ZDOTDIR/.zshenv"
ZDOTDIR="$LUMEN_INTEGRATION_DIR"
