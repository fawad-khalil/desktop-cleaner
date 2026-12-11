<script lang="ts">
  import { homeDir } from "@tauri-apps/api/path";
  import { ask, open as openDialog } from "@tauri-apps/plugin-dialog";
  import { duplicatesApi, type CleanResult, type DupFile, type DupGroup, type DupReport } from "../api";
  import { ago, bytes, since } from "../format";
  import { refreshCleaningStats } from "../stats.svelte";
  import { Sorter } from "../sort.svelte";
  import SortTh from "../SortTh.svelte";

  const PAGE = 100;
  const trashName = navigator.userAgent.includes("Windows") ? "Recycle Bin" : "Trash";
  const MB = 1024 * 1024;
  const sizes = [
    { label: "1 MB", value: MB },
    { label: "10 MB", value: 10 * MB },
    { label: "100 MB", value: 100 * MB },
    { label: "1 GB", value: 1024 * MB },
  ];

  let folder = $state("");
  let minSize = $state(10 * MB);
  let report = $state<DupReport | null>(null);
  let busy = $state("");
  let progress = $state<{ done: number; total: number } | null>(null);
  let error = $state("");
  let result = $state<CleanResult | null>(null);
  let shown = $state(PAGE);
  /** Per group (by its first path when found): the path to keep. */
  let keep = $state<Record<string, string>>({});
  /** Paths ticked for the Trash. */
  let picked = $state<Set<string>>(new Set());

  $effect(() => {
    homeDir().then((d) => (folder ||= d)).catch(() => {});
  });

  const groupKey = (g: DupGroup) => g.files[0].path;

  async function choose() {
    const dir = await openDialog({ directory: true, defaultPath: folder || undefined });
    if (typeof dir === "string") folder = dir;
  }

  async function search() {
    error = "";
    result = null;
    busy = "Bringing the disk index up to date…";
    progress = null;
    const poll = setInterval(async () => {
      const p = await duplicatesApi.progress().catch(() => null);
      if (p && p.total > 0) {
        busy = "Comparing files with the same size…";
        progress = p;
      }
    }, 400);
    try {
      report = await duplicatesApi.find(folder, minSize);
      keep = Object.fromEntries(report.groups.map((g) => [groupKey(g), g.files[0].path]));
      picked = new Set();
      shown = PAGE;
    } catch (e) {
      error = String(e);
    } finally {
      clearInterval(poll);
      busy = "";
      progress = null;
    }
  }

  function setKeep(g: DupGroup, path: string) {
    keep[groupKey(g)] = path;
    if (picked.has(path)) {
      const s = new Set(picked);
      s.delete(path);
      picked = s;
    }
  }

  function toggle(path: string) {
    const s = new Set(picked);
    if (s.has(path)) s.delete(path);
    else s.add(path);
    picked = s;
  }

  /** Ticks every copy except the one kept in each group. */
  function pickAllExtras() {
    picked = new Set((report?.groups ?? []).flatMap((g) => g.files.map((f) => f.path).filter((p) => p !== keep[groupKey(g)])));
  }

  const pickedSize = $derived(
    (report?.groups ?? []).reduce((a, g) => a + g.size * g.files.filter((f) => picked.has(f.path)).length, 0),
  );

  async function trash() {
    if (!report) return;
    const sets = report.groups
      .map((g) => ({ keep: keep[groupKey(g)], remove: g.files.map((f) => f.path).filter((p) => picked.has(p)) }))
      .filter((s) => s.remove.length > 0);
    const count = sets.reduce((a, s) => a + s.remove.length, 0);
    if (!count) return;
    const ok = await ask(
      `Move ${count} duplicate${count === 1 ? "" : "s"}, ${bytes(pickedSize)}, to the ${trashName}?\n\n` +
        `One copy of each file is kept, and each duplicate is checked against it again before it is moved. ` +
        `You can restore them from the ${trashName} until it is emptied.`,
      { title: "Remove duplicates", kind: "warning", okLabel: `Move to ${trashName}`, cancelLabel: "Cancel" },
    );
    if (!ok) return;
    busy = `Checking and moving duplicates to the ${trashName}…`;
    try {
      result = await duplicatesApi.trash(sets);
      refreshCleaningStats();
      const failed = new Set(result.failed.map((f) => f.path));
      const gone = new Set([...picked].filter((p) => !failed.has(p)));
      const groups = report.groups
        .map((g) => ({ ...g, files: g.files.filter((f) => !gone.has(f.path)) }))
        .filter((g) => g.files.length > 1)
        .map((g) => ({ ...g, wasted: g.size * (g.files.length - 1) }));
      report = { ...report, groups, wasted: report.wasted - result.freed };
      picked = new Set([...picked].filter((p) => failed.has(p)));
    } catch (e) {
      error = String(e);
    } finally {
      busy = "";
    }
  }

  const name = (p: string) => p.split(/[\\/]/).pop() ?? p;

  // One sort for the copies in every set; oldest first until a header is clicked.
  type CopyRow = { f: DupFile; g: DupGroup };
  const copySort = new Sorter<CopyRow>(
    {
      keep: { value: (r) => keep[groupKey(r.g)] === r.f.path, first: -1 },
      remove: { value: (r) => picked.has(r.f.path), first: -1 },
      path: { value: (r) => r.f.path },
      modified: { value: (r) => r.f.modified, first: -1 },
    },
    [],
  );
  const copies = (g: DupGroup) => copySort.sort(g.files.map((f) => ({ f, g })));
</script>

<header>
  <h1>Duplicates</h1>
  <p class="muted">
    Finds files with exactly the same content, using the sizes already in the disk index, so only files that could
    match are read. Keep one copy of each and move the rest to the {trashName}. System files, app bundles, Git
    repositories and node_modules are left out.
  </p>
</header>
{#if error}<p class="error">{error}</p>{/if}

<div class="card">
  <div class="toolbar search">
    <label>Folder <input class="folder" bind:value={folder} disabled={!!busy} /></label>
    <button onclick={choose} disabled={!!busy}>Choose…</button>
    <label>
      At least
      <select bind:value={minSize} disabled={!!busy}>
        {#each sizes as s}<option value={s.value}>{s.label}</option>{/each}
      </select>
    </label>
    <button class="primary" onclick={search} disabled={!!busy || !folder}>Find duplicates</button>
  </div>
  {#if busy}
    <p class="muted">
      {busy}
      {#if progress}{bytes(progress.done)} of {bytes(progress.total)} read{/if}
    </p>
    {#if progress}<progress max={progress.total} value={progress.done}></progress>{/if}
  {/if}
</div>

{#if result}
  <div class="card">
    <strong>Moved {result.moved} duplicate{result.moved === 1 ? "" : "s"} to the {trashName}, freeing {bytes(result.freed)}.</strong>
    {#if result.failed.length}
      <p class="muted">{result.failed.length} not moved:</p>
      <ul>
        {#each result.failed as f}<li><code class="path">{f.path}</code>: {f.reason}</li>{/each}
      </ul>
    {/if}
  </div>
{/if}

{#if report && !busy}
  <div class="toolbar">
    <strong>{bytes(report.wasted)}</strong>
    <span class="muted">
      can be freed from {report.groups.length + report.more_groups} sets of duplicates among
      {report.candidates.toLocaleString()} files of at least {bytes(report.min_size)} · index updated {since(report.indexed_at)}
    </span>
  </div>
  {#if report.unreadable}
    <p class="note">{report.unreadable} file(s) couldn't be read and were left out.</p>
  {/if}
  {#if report.groups.length}
    <div class="toolbar">
      <button onclick={pickAllExtras}>Select all extra copies</button>
      <button onclick={() => (picked = new Set())} disabled={!picked.size}>Clear</button>
      <button class="primary" onclick={trash} disabled={!picked.size}>
        Move {picked.size} to {trashName} ({bytes(pickedSize)})
      </button>
    </div>
    {#each report.groups.slice(0, shown) as g (groupKey(g))}
      <div class="card group">
        <div class="row">
          <strong>{name(g.files[0].path)}</strong>
          <span class="muted">{g.files.length} copies × {bytes(g.size)} · {bytes(g.wasted)} extra</span>
        </div>
        <table>
          <thead><tr>
            <SortTh sorter={copySort} col="keep">Keep</SortTh>
            <SortTh sorter={copySort} col="remove">Remove</SortTh>
            <SortTh sorter={copySort} col="path">Path</SortTh>
            <SortTh sorter={copySort} col="modified" num>Modified</SortTh>
          </tr></thead>
          <tbody>
            {#each copies(g) as { f } (f.path)}
              {@const kept = keep[groupKey(g)] === f.path}
              <tr class:kept>
                <td><input type="radio" name={groupKey(g)} checked={kept} onchange={() => setKeep(g, f.path)} /></td>
                <td>
                  <input type="checkbox" disabled={kept} checked={picked.has(f.path)} onchange={() => toggle(f.path)}
                    title={kept ? "This is the copy you keep" : `Move this copy to the ${trashName}`} />
                </td>
                <td><code class="path">{f.path}</code></td>
                <td class="num">{ago(f.modified)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/each}
    {#if report.groups.length > shown}
      <button onclick={() => (shown += PAGE)}>Show {Math.min(PAGE, report.groups.length - shown)} more</button>
    {/if}
    {#if report.more_groups}
      <p class="note">
        {report.more_groups} smaller sets aren't listed. Remove some of these, or raise the minimum size, and search again.
      </p>
    {/if}
  {:else}
    <p class="muted">No duplicates of at least {bytes(report.min_size)} in this folder.</p>
  {/if}
{/if}

<style>
  .search label { display: flex; align-items: center; gap: 6px; }
  .folder { width: 340px; }
  progress { width: 100%; }
  .group table td:first-child, .group table td:nth-child(2) { width: 48px; }
  tr.kept td { font-weight: 600; }
</style>
