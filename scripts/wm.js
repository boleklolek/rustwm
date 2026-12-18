// Reglas y tema de ejemplo para el compositor usando la API nativa de rustrix.
// Uso: cargo run --release -- --script scripts/wm.js

wm_set_theme("#2B5868", "#1A4B8C", "#C0C0C0");

function on_wm_event(kind, id, title) {
    if (kind === "title" && title.indexOf("Información") !== -1) {
        wm_maximize(id);
    }
    // Ejemplo de atajo (tecla F12 = 88 en evdev):
    if (kind === "key" && id === 88) {
        wm_spawn("terminal");
    }
}
