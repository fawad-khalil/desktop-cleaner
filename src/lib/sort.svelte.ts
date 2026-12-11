// Click-to-sort for every table in the app. One Sorter per table holds the
// sort keys; <SortTh> renders a header that drives it.
//
// Columns sort by the raw value (bytes, seconds, counts), never by the text
// shown, so "9 MB" comes before "10 GB". Unknown values (null, undefined,
// NaN) always go last, whatever the direction.

export type Dir = 1 | -1;
type Prim = string | number | boolean | null | undefined;
/** A column's sort value: one primitive, or several compared in turn (tie-breakers). */
export type SortValue = Prim | readonly Prim[];

export interface Column<T> {
  value: (row: T) => SortValue;
  /** Direction on the first click: -1 (largest first) suits sizes and usage, 1 suits names. */
  first?: Dir;
}

export interface SortKey<C extends string> {
  col: C;
  dir: Dir;
}

const unknown = (v: Prim) => v == null || (typeof v === "number" && Number.isNaN(v));

/** Compares two primitives ascending; unknowns are reported as ±Infinity so the caller keeps them last. */
function cmpPrim(a: Prim, b: Prim): number {
  const ua = unknown(a);
  const ub = unknown(b);
  if (ua && ub) return 0;
  if (ua) return Infinity;
  if (ub) return -Infinity;
  if (typeof a === "number" && typeof b === "number") return a - b;
  if (typeof a === "boolean" && typeof b === "boolean") return Number(a) - Number(b);
  return String(a).localeCompare(String(b), undefined, { numeric: true, sensitivity: "base" });
}

export function compareValues(a: SortValue, b: SortValue): number {
  const la = Array.isArray(a) ? a : [a];
  const lb = Array.isArray(b) ? b : [b];
  for (let i = 0; i < Math.max(la.length, lb.length); i++) {
    const c = cmpPrim(la[i] as Prim, lb[i] as Prim);
    if (c) return c;
  }
  return 0;
}

export class Sorter<T, C extends string = string> {
  keys = $state<SortKey<C>[]>([]);
  readonly cols: Record<C, Column<T>>;
  readonly #initial: SortKey<C>[];

  constructor(cols: Record<C, Column<T>>, initial: SortKey<C> | SortKey<C>[]) {
    this.cols = cols;
    this.#initial = Array.isArray(initial) ? initial : [initial];
    this.keys = [...this.#initial];
  }

  #first(col: C): Dir {
    return this.cols[col].first ?? 1;
  }

  /** Click: sort by this column, or flip it. Shift-click: add it as another key, flip it, then drop it. */
  click(col: C, e?: { shiftKey?: boolean }) {
    const first = this.#first(col);
    const i = this.keys.findIndex((k) => k.col === col);
    if (e?.shiftKey) {
      if (i < 0) this.keys = [...this.keys, { col, dir: first }];
      else if (this.keys[i].dir === first) this.keys = this.keys.map((k, j) => (j === i ? { col, dir: (-first) as Dir } : k));
      else if (this.keys.length > 1) this.keys = this.keys.filter((_, j) => j !== i);
    } else {
      const flip = i === 0 && this.keys.length === 1;
      this.keys = [{ col, dir: flip ? ((-this.keys[0].dir) as Dir) : first }];
    }
  }

  /** Where a column sits in the sort, if it does. */
  state(col: C): { dir: Dir; rank: number } | null {
    const i = this.keys.findIndex((k) => k.col === col);
    return i < 0 ? null : { dir: this.keys[i].dir, rank: i + 1 };
  }

  clearExtra() {
    this.keys = this.keys.slice(0, 1);
  }

  reset() {
    this.keys = [...this.#initial];
  }

  /** Comparator for Array.prototype.sort; reads the current keys. */
  get compare(): (a: T, b: T) => number {
    const keys = this.keys;
    const cols = this.cols;
    return (a, b) => {
      for (const k of keys) {
        const col = cols[k.col];
        if (!col) continue;
        const c = compareValues(col.value(a), col.value(b));
        if (c === Infinity || c === -Infinity) return c > 0 ? 1 : -1;
        if (c) return c * k.dir;
      }
      return 0;
    };
  }

  /** A sorted copy; the input is left alone. */
  sort(rows: readonly T[]): T[] {
    return [...rows].sort(this.compare);
  }
}
