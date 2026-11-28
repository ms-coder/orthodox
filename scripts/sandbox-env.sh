# Sourced by the GUI test scripts (from the repository root): a throwaway HOME and no secrets, so
# that nothing a test starts (the app, an editor it launches) can touch the real user's files or
# see their API keys.
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
mkdir -p "$PWD/target"
OFM_SANDBOX_HOME="$(mktemp -d "$PWD/target/test-home.XXXXXX")"
export HOME="$OFM_SANDBOX_HOME"
unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME XDG_CACHE_HOME
unset $(env | sed -nE 's/^([A-Za-z0-9_]*(API_KEY|AUTH_TOKEN|_TOKEN|_SECRET))=.*/\1/p')
unset WAYLAND_DISPLAY
# Never the real desktop settings: GSettings lives in memory, and no "GNOME" desktop to ask about.
export GSETTINGS_BACKEND=memory
unset XDG_CURRENT_DESKTOP
export DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent
