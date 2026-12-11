<script lang="ts">
  import { ask } from "@tauri-apps/plugin-dialog";
  import { api, type AppInfo, type AppLeftover, type RemoveOutcome } from "../api";
  import { ago, bytes } from "../format";
  import { refreshCleaningStats } from "../stats.svelte";
  import SearchBox from "../SearchBox.svelte";
  import { emptySearch, matcher } from "../search";
  import { Sorter } from "../sort.svelte";
  import SortTh from "../SortTh.svelte";

  const isMac = navigator.userAgent.includes("Mac");
  const isWin = navigator.userAgent.includes("Windows");

  let apps = $state<AppInfo[] | null>(null);
  let error = $state("");
  let search = $state(emptySearch());
  const match = $derived(matcher(search));
  const sorter = new Sorter<AppInfo>(
    {
      name: { value: (a) => a.name },
      publisher: { value: (a) => a.publisher },
      version: { value: (a) => a.version },
      size: { value: (a) => a.size, first: -1 },
      // Ascending last-used = least recently used first.
      last_used: { value: (a) => a.last_used },
    },
    { col: "size", dir: -1 },
  );

  /** The app being removed and the leftovers offered for it. */
  let removing = $state<AppInfo | null>(null);
  let leftovers = $state<AppLeftover[] | null>(null);
  let pickedLeftovers = $state<Set<string>>(new Set());
  let busy = $state(false);
  let outcome = $state<{ app: string; res: RemoveOutcome } | null>(null);

  const load = () => api.listApps().then((a) => (apps = a)).catch((e) => (error = String(e)));
  $effect(() => {
    load();
  });

  const rows = $derived.by(() => {
    const list = (apps ?? []).filter(
      (a) => !match.test || match.test([a.name, a.publisher ?? "", a.location ?? ""].join(" ")),
    );
    return sorter.sort(list);
  });
  const total = $derived((apps ?? []).reduce((a, x) => a + (x.size ?? 0), 0));

  async function startRemove(a: AppInfo) {
    outcome = null;
    error = "";
    if (isMac) {
      removing = a;
      leftovers = null;
      pickedLeftovers = new Set();
      leftovers = await api.appLeftovers(a.location!).catch(() => []);
      pickedLeftovers = new Set(leftovers.map((l) => l.path));
      return;
    }
    const ok = await ask(
      isWin
        ? `Uninstall ${a.name}?\n\nIts own uninstaller will open; follow its steps to finish.`
        : `Find the command that uninstalls ${a.name}?`,
      { title: "Remove app", kind: "warning", okLabel: isWin ? "Open uninstaller" : "Continue", cancelLabel: "Cancel" },
    );
    if (ok) await doRemove(a, []);
  }

  async function confirmMacRemove() {
    if (!removing) return;
    const a = removing;
    const extra = [...pickedLeftovers];
    const ok = await ask(
      `Move ${a.name}${extra.length ? ` and ${extra.length} leftover item(s)` : ""} to the Trash?\n\nQuit the app first. You can put it back from the Trash until you empty it.`,
      { title: "Remove app", kind: "warning", okLabel: "Move to Trash", cancelLabel: "Cancel" },
    );
    if (ok) await doRemove(a, extra);
  }

  async function doRemove(a: AppInfo, extra: string[]) {
    busy = true;
    try {
      const res = await api.removeApp(isWin ? a.name : a.location!, extra);
      outcome = { app: a.name, res };
      refreshCleaningStats();
      removing = null;
      if (res.moved.length) load();
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  const leftoverSize = $derived((leftovers ?? []).filter((l) => pickedLeftovers.has(l.path)).reduce((a, l) => a + l.size, 0));
</script>

<header>
  <h1>Applications</h1>
  <p class="muted">Installed applications, their size and when they were last used (best effort). Click a column to sort; Shift-click to sort by more columns.</p>
</header>
{#if error}<p class="error">{error}</p>{/if}

{#if outcome}
  {@const r = outcome.res}
  <div class="card rec">
    {#if r.moved.length}
      <strong>Moved {outcome.app} to the Trash{r.moved.length > 1 ? ` with ${r.moved.length - 1} leftover item(s)` : ""}, freeing {bytes(r.freed)}.</strong>
    {:else if r.launched}
      <strong>{outcome.app}'s uninstaller has opened. Follow its steps to finish.</strong>
    {:else if r.command}
      <strong>Run this in a terminal to uninstall {outcome.app}:</strong>
      <p><code>{r.command}</code> <button class="link" onclick={() => navigator.clipboard.writeText(r.command!)}>Copy</button></p>
    {/if}
    {#if r.failed.length}
      <p class="muted">Couldn't move:</p>
      <ul>{#each r.failed as [p, why]}<li><code class="path">{p}</code>: {why}</li>{/each}</ul>
    {/if}
    <button class="link" onclick={() => (outcome = null)}>Dismiss</button>
  </div>
{/if}

{#if removing}
  <div class="card remove">
    <div class="row">
      <strong>Remove {removing.name}</strong>
      <button class="link" onclick={() => (removing = null)}>Cancel</button>
    </div>
    <p class="muted">{removing.location} · {bytes(removing.size)}</p>
    {#if leftovers === null}
      <p class="muted">Looking for files it left in your Library…</p>
    {:else if leftovers.length}
      <p>Also move these support files to the Trash ({bytes(leftoverSize)} selected):</p>
      {#each leftovers as l}
        <label class="check">
          <input type="checkbox" checked={pickedLeftovers.has(l.path)}
            onchange={() => { const s = new Set(pickedLeftovers); if (s.has(l.path)) s.delete(l.path); else s.add(l.path); pickedLeftovers = s; }} />
          <code class="path grow">{l.path}</code>
          <span class="muted">{bytes(l.size)}</span>
        </label>
      {/each}
    {:else}
      <p class="muted">No leftover support files found.</p>
    {/if}
    <div class="toolbar">
      <button class="danger" disabled={busy || leftovers === null} onclick={confirmMacRemove}>Move to Trash</button>
    </div>
  </div>
{/if}

{#if apps}
  <div class="toolbar">
    <strong>{apps.length}</strong><span class="muted">apps · {bytes(total)} reported</span>
    <SearchBox bind:filter={search} placeholder="Search name, publisher or location…" error={match.error} count={rows.length} />
    {#if sorter.keys.length > 1}
      <button class="link" onclick={() => sorter.clearExtra()}>Clear extra sorting</button>
    {/if}
  </div>
  <div class="card">
    <table>
      <thead>
        <tr>
          <SortTh {sorter} col="name">Name</SortTh>
          <SortTh {sorter} col="publisher">Publisher</SortTh>
          <SortTh {sorter} col="version">Version</SortTh>
          <SortTh {sorter} col="size" num>Size</SortTh>
          <SortTh {sorter} col="last_used" num>Last used</SortTh>
          <th></th>
        </tr>
      </thead>
      <tbody>
        {#each rows as a (a.location ?? a.name)}
          <tr title={a.location ?? ""}>
            <td>{a.name}</td>
            <td>{a.publisher ?? "—"}</td>
            <td>{a.version ?? "—"}</td>
            <td class="num">{bytes(a.size)}</td>
            <td class="num">{ago(a.last_used)}</td>
            <td class="num">
              {#if a.blocked}
                <span class="muted small" title={a.blocked}>{a.blocked === "built into macOS" ? "Built in" : "—"}</span>
              {:else}
                <button onclick={() => startRemove(a)} disabled={busy}>Remove</button>
              {/if}
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
{:else}
  <p class="muted">Loading installed apps…</p>
{/if}

<style>
  .remove { border-left: 4px solid var(--danger); }
  .check { display: flex; gap: 8px; align-items: center; padding: 3px 0; }
  .grow { flex: 1; }
  .small { font-size: 12px; }
</style>
