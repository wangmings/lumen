# Lumen zsh bootstrap (MIT): source the real .zlogout.
ZDOTDIR="$_lumen_user_zdotdir"
[[ ! -r "$ZDOTDIR/.zlogout" ]] || builtin source -- "$ZDOTDIR/.zlogout"
