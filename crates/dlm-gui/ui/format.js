// Numbers and times, written for people.

/** `1536` → `1.5 KiB`, as everywhere in dlm. */
export function bytes(count) {
  if (count < 1024) return `${Math.round(count)} B`;
  const units = ["KiB", "MiB", "GiB", "TiB", "PiB"];
  let unit = -1;
  do {
    count /= 1024;
    unit += 1;
  } while (count >= 1024 && unit < units.length - 1);
  return `${count.toFixed(1)} ${units[unit]}`;
}

/** Seconds as `1m 5s`; empty if there is no end in sight. */
export function duration(seconds) {
  if (!Number.isFinite(seconds)) return "";
  const s = Math.ceil(seconds);
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${s % 60}s`;
  return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
}

const midnight = (date) => new Date(date.getFullYear(), date.getMonth(), date.getDate());

/** How long before `now` (a `Date`) `time` (Unix seconds) was. */
export function ago(time, now = new Date()) {
  const date = new Date(time * 1000);
  const minutes = Math.floor((now - date) / 60_000);
  if (minutes < 1) return "Just now";
  if (minutes < 60) return `${minutes}m ago`;
  // Rounded, because a day has 23 or 25 hours when the clocks change.
  const days = Math.round((midnight(now) - midnight(date)) / 86_400_000);
  if (days === 0) return "Today";
  if (days === 1) return "Yesterday";
  return days < 30 ? `${days} days ago` : date.toLocaleDateString();
}

/** The bytes of the files in `recent` that finished since local midnight. */
export function today(recent, now = new Date()) {
  const start = midnight(now) / 1000;
  return recent.filter(({ at }) => at >= start).reduce((sum, file) => sum + file.bytes, 0);
}

/** The average speed over the last 5 samples, taken once a second. */
export class Speed {
  #samples = [];

  add(seconds, bytesDone) {
    this.#samples.push([seconds, bytesDone]);
    this.#samples = this.#samples.slice(-6);
  }

  /** `null` if not known yet. */
  perSecond() {
    if (this.#samples.length < 2) return null;
    const [startTime, startBytes] = this.#samples[0];
    const [endTime, endBytes] = this.#samples.at(-1);
    // Fewer bytes than before: the download started over.
    return Math.max(0, endBytes - startBytes) / (endTime - startTime);
  }
}
