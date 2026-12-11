<script lang="ts" generics="T, C extends string">
  // A table header that sorts its table: click to sort or flip,
  // Shift-click to add it as another sort column.
  import type { Snippet } from "svelte";
  import type { Sorter } from "./sort.svelte";

  let {
    sorter,
    col,
    num = false,
    title = "",
    children,
  }: { sorter: Sorter<T, C>; col: C; num?: boolean; title?: string; children: Snippet } = $props();

  const s = $derived(sorter.state(col));
  const multi = $derived(sorter.keys.length > 1);
</script>

<th class:num aria-sort={!s ? "none" : s.dir > 0 ? "ascending" : "descending"} {title}>
  <button
    type="button"
    class="sort"
    class:on={!!s}
    onclick={(e) => sorter.click(col, e)}
    title={`${title ? title + "\n" : ""}Click to sort; Shift-click to add as another sort column`}
  >
    {@render children()}<span class="arrow" class:off={!s}
      >{s ? (s.dir > 0 ? "▲" : "▼") : "▲"}{#if s && multi}<sup>{s.rank}</sup>{/if}</span
    >
  </button>
</th>

<style>
  .sort { all: unset; cursor: pointer; user-select: none; white-space: nowrap; }
  .sort:hover, .sort.on { color: var(--text); }
  .sort:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; border-radius: 3px; }
  .arrow { margin-left: 4px; font-size: 10px; color: var(--accent); }
  .arrow.off { visibility: hidden; }
  .sort:hover .arrow.off { visibility: visible; opacity: 0.4; color: var(--muted); }
</style>
