// Light or dark. Runs before the page is drawn, so it never flashes in the
// wrong colours; that is why it isn't a module like the others.

window.theme = (() => {
  const systemIsDark = matchMedia("(prefers-color-scheme: dark)");

  /** "system", "light" or "dark". Only this window needs to know it. */
  const get = () => localStorage.getItem("theme") ?? "system";

  const show = () => {
    const isDark = get() === "dark" || (get() === "system" && systemIsDark.matches);
    document.documentElement.dataset.theme = isDark ? "dark" : "light";
  };

  systemIsDark.addEventListener("change", show);
  show();
  return {
    get,
    set(theme) {
      localStorage.setItem("theme", theme);
      show();
    },
  };
})();
