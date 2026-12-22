// What the background script and the panel share.

export const HOST = "io.github.muhammedbarghou.dlm";

export const NO_CONNECTION = "Your browser couldn't start dlm. Run `dlm browser install`.";

// Whether dlm is downloading `item`, or will by itself.
export function isActive(item) {
  return !item.held && ["Queued", "Downloading"].includes(item.status);
}
