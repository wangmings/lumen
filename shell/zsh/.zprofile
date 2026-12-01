# Lumen zsh bootstrap (MIT): source the real .zprofile.
ZDOTDIR="$_lumen_user_zdotdir"
[[ ! -r "$ZDOTDIR/.zprofile" ]] || builtin source -- "$ZDOTDIR/.zprofile"
ZDOTDIR="$LUMEN_INTEGRATION_DIR"
