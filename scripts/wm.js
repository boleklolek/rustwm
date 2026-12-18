// Reglas, atajos y tema del compositor usando la API nativa de rustrix.
// Se auto-carga si existe librustrix.so, o explícitamente con:
//   cargo run --release -- --script scripts/wm.js

wm_set_theme("#2B5868", "#1A4B8C", "#C0C0C0");
// Modo de renderizado: "auto" (GPU si hay soporte, sino CPU), "gpu" o "cpu"
wm_set_render_mode("auto");

function on_wm_event(kind, id, title) {
    if (kind === "title" && title.indexOf("Información") !== -1) {
        wm_maximize(id);
    }
    // F12 (evdev 88) abre terminal
    if (kind === "key" && id === 88) {
        wm_spawn("terminal");
    }
    // F1..F4 (evdev 59..62) cambian rápidamente al workspace 0..3
    if (kind === "key" && id >= 59 && id <= 62) {
        wm_switch_workspace(id - 59);
    }
}
