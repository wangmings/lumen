# Lumen zsh bootstrap (MIT): source the real .zlogin.
ZDOTDIR="$_lumen_user_zdotdir"
[[ ! -r "$ZDOTDIR/.zlogin" ]] || builtin source -- "$ZDOTDIR/.zlogin"
if (( _lumen_had_zdotdir )); then
    builtin export ZDOTDIR="$_lumen_user_zdotdir"
else
    builtin unset ZDOTDIR
fi
