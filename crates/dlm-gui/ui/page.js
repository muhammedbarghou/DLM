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
