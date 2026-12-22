// The window's own buttons. Moving it and double-clicking the title bar are
// done by Tauri, for every element with `data-tauri-drag-region`.

const appWindow = window.__TAURI__.window.getCurrentWindow();
const $ = (id) => document.getElementById(id);

$("minimize").addEventListener("click", () => appWindow.minimize());
$("maximize").addEventListener("click", () => appWindow.toggleMaximize());
$("close").addEventListener("click", () => appWindow.close());

// Rounded corners only while the window floats.
async function showShape() {
  document.body.classList.toggle("maximized", await appWindow.isMaximized());
}
window.addEventListener("resize", showShape);
showShape();
