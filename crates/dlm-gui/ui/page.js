// Small helpers to change the page.

/** Only touches the page if the text is new: most things stay the same. */
export function setText(element, text) {
  const value = String(text);
  if (element.textContent !== value) element.textContent = value;
}

/** Lets `use` show the icon `name` from `index.html`. */
export function setIcon(use, name) {
  const href = `#icon-${name}`;
  if (use.getAttribute("href") !== href) use.setAttribute("href", href);
}

/**
 * The whole number in `field`; `null` if it is empty. What isn't one becomes
 * 0 or 255, which Rust refuses with an explanation.
 */
export function wholeNumber(field) {
  const text = field.value.trim();
  // For letters in a number field, the browser says "empty, but bad".
  if (!text) return field.validity.badInput ? 0 : null;
  return /^\d+$/.test(text) ? Math.min(Number(text), 255) : 0;
}
