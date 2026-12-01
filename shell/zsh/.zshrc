# Lumen zsh bootstrap (MIT): source the real .zshrc, then install the OSC 133
# prompt markers. Loading the integration last lets its precmd hook run after
# prompt/theme hooks, so the markers survive theme-generated prompts.
ZDOTDIR="$_lumen_user_zdotdir"
[[ ! -r "$ZDOTDIR/.zshrc" ]] || builtin source -- "$ZDOTDIR/.zshrc"

if (( _lumen_had_zdotdir )); then
    builtin export ZDOTDIR="$_lumen_user_zdotdir"
else
    builtin unset ZDOTDIR
fi

[[ ! -r "$LUMEN_INTEGRATION_DIR/lumen-integration.zsh" ]] || \
    builtin source -- "$LUMEN_INTEGRATION_DIR/lumen-integration.zsh"

builtin unset LUMEN_INTEGRATION_DIR LUMEN_ORIG_ZDOTDIR
