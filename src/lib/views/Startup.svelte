<script lang="ts">
  import { startupApi, type Startup, type StartupItem } from "../api";
  import { mem } from "../format";
  import { nav } from "../nav.svelte";
  import SearchBox from "../SearchBox.svelte";
  import { emptySearch, matcher } from "../search";
  import { Sorter } from "../sort.svelte";
  import SortTh from "../SortTh.svelte";

  const isMac = navigator.userAgent.includes("Mac");
  const isWin = navigator.userAgent.includes("Windows");
  const LOGIN_ITEMS_KEY = "startup.loginItems";

  let data = $state<Startup | null>(null);
  let error = $state("");
  let loading = $state(false);
  /** Ids being switched right now. */
  let busy = $state<Set<string>>(new Set());
  let show = $state<"all" | "on" | "off">("all");
  let search = $state(emptySearch());
  const match = $derived(matcher(search));
  /** macOS: reading classic login items asks for Automation permission, so only once the user opts in. */
  let loginItems = $state(isMac && localStorage.getItem(LOGIN_ITEMS_KEY) === "1");

  async function load() {
    loading = true;
    error = "";
    try {
      data = await startupApi.list(loginItems);
    } catch (e) {
      error = String(e);
    } finally {
      loading = false;
    }
  }

  $effect(() => {
    load();
  });

  function readLoginItems() {
    localStorage.setItem(LOGIN_ITEMS_KEY, "1");
    loginItems = true;
    load();
  }

  async function toggle(it: StartupItem) {
    error = "";
    busy = new Set([...busy, it.id]);
    try {
      await startupApi.setEnabled(it.id, !it.enabled, loginItems);
      data = await startupApi.list(loginItems);
    } catch (e) {
      error = `${it.name}: ${e}`;
    } finally {
      const s = new Set(busy);
      s.delete(it.id);
      busy = s;
    }
  }

  const rank = { high: 3, medium: 2, low: 1 } as const;
  const items = $derived(data?.items ?? []);
  const sorter = new Sorter<StartupItem>(
    {
      // Until a header is clicked: on first, then heaviest, then by name.
      default: { value: (i) => [-Number(i.enabled), -(i.impact ? rank[i.impact] : 0), -(i.memory ?? 0), i.name] },
      enabled: { value: (i) => i.enabled, first: -1 },
      name: { value: (i) => i.name },
      impact: { value: (i) => (i.impact ? rank[i.impact] : null), first: -1 },
      memory: { value: (i) => (i.running ? i.memory : null), first: -1 },
      cpu: { value: (i) => (i.running ? i.cpu : null), first: -1 },
      scope: { value: (i) => (i.scope === "user" ? "You" : "All users") },
    },
    { col: "default", dir: 1 },
  );
  const rows = $derived(
    sorter.sort(
      items
        .filter((i) => show === "all" || (show === "on") === i.enabled)
        .filter((i) => !match.test || match.test([i.name, i.kind, i.command ?? "", i.location].join(" "))),
    ),
  );
  const on = $derived(items.filter((i) => i.enabled));
  const running = $derived(on.filter((i) => i.running));
  const runningMem = $derived(running.reduce((a, i) => a + (i.memory ?? 0), 0));

  function usage(i: StartupItem): string {
    if (i.running === null) return "Can't tell";
    if (!i.running) return "Not running";
    return mem(i.memory);
  }
  const impactLabel = (i: StartupItem) => (i.impact ? i.impact[0].toUpperCase() + i.impact.slice(1) : null);
</script>

<header>
  <h1>Startup</h1>
  <p class="muted">
    Programs that start on their own when you log in. Turning one off takes effect from your next login and
    deletes nothing; turn it back on here any time. To stop one right now, quit it on the
    <button class="link" onclick={() => (nav.tab = "processes")}>What's running</button> tab.
  </p>
</header>
{#if error}<p class="error">{error}</p>{/if}

{#if isMac && !loginItems}
  <div class="card rec">
    <div class="row">
      <strong>Also show login items</strong>
      <button onclick={readLoginItems}>Show login items</button>
    </div>
    <p class="muted">
      Apps added under System Settings › General › Login Items are read through System Events, so macOS asks once
      whether DesktopCleaner may control it. Launch agents below are listed without asking.
    </p>
  </div>
{/if}

{#if data}
  {#each data.notes as n}<p class="note">{n}</p>{/each}
  <div class="toolbar">
    <strong>{on.length}</strong><span class="muted">of {items.length} on</span>
    {#if running.length}<span class="muted">· {running.length} running now, using {mem(runningMem)}</span>{/if}
    <div class="seg">
      <button class:on={show === "all"} onclick={() => (show = "all")}>All</button>
      <button class:on={show === "on"} onclick={() => (show = "on")}>On</button>
      <button class:on={show === "off"} onclick={() => (show = "off")}>Off</button>
    </div>
    <SearchBox bind:filter={search} placeholder="Search name, command or location…" error={match.error} count={rows.length} />
    <span class="grow"></span>
    {#if data.settings_page}
      <button class="link" onclick={() => startupApi.openSettings().catch((e) => (error = String(e)))}>
        {isWin ? "Open Startup apps settings" : "Open Login Items settings"}
      </button>
    {/if}
    <button onclick={load} disabled={loading}>{loading ? "Checking…" : "Refresh"}</button>
  </div>

  {#if items.length}
    <div class="card">
      <table>
        <thead>
          <tr>
            <SortTh {sorter} col="enabled">Starts at login</SortTh>
            <SortTh {sorter} col="name">Name</SortTh>
            <SortTh {sorter} col="impact">Impact</SortTh>
            <SortTh {sorter} col="memory" num>Memory now</SortTh>
            <SortTh {sorter} col="cpu" num>Processor now</SortTh>
            <SortTh {sorter} col="scope">For</SortTh>
          </tr>
        </thead>
        <tbody>
          {#each rows as i (i.id)}
            <tr class:off={!i.enabled}>
              <td>
                <label class="switch" title={i.locked ?? (i.enabled ? "Turn off from next login" : "Turn on from next login")}>
                  <input type="checkbox" checked={i.enabled} disabled={!!i.locked || busy.has(i.id)} onchange={() => toggle(i)} />
                  <span class="slider"></span>
                </label>
                {#if i.locked}<span class="muted small" title={i.locked}>Locked</span>{/if}
              </td>
              <td title={[i.command, i.location].filter(Boolean).join("\n")}>
                <div>{i.name}</div>
                <div class="muted small">{i.kind}{i.when ? ` · ${i.when}` : ""}</div>
              </td>
              <td>
                {#if impactLabel(i)}
                  <span class="badge {i.impact}" title="Same rule as What's running: from its processes' processor and memory use right now">{impactLabel(i)}</span>
                {:else}
                  <span class="muted small" title={i.running === null ? "It's started through a shell or helper, so its process can't be told apart" : ""}>{usage(i)}</span>
                {/if}
              </td>
              <td class="num">{i.running ? mem(i.memory) : "—"}</td>
              <td class="num">{i.running && i.cpu != null ? `${i.cpu.toFixed(1)}%` : "—"}</td>
              <td class="small">{i.scope === "user" ? "You" : "All users"}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
    <p class="note">
      Memory and processor are what its processes (and the ones they started) use right now. "Can't tell" means it's
      started through a shell or helper, so its process can't be told apart from others.
      {#if isMac}Apps that register background items through newer macOS versions without a launch agent file are
        managed in Login Items settings.{/if}
    </p>
  {:else}
    <p class="muted">Nothing is set to start at login.</p>
  {/if}
{:else if !error}
  <p class="muted">Looking for programs that start at login…</p>
{/if}

<style>
  .grow { flex: 1; }
  .small { font-size: 12px; }
  tr.off td:not(:first-child) { opacity: 0.6; }
  .badge { font-size: 12px; font-weight: 600; padding: 2px 8px; border-radius: 10px; }
  .badge.high { background: #e5484d22; color: var(--danger); }
  .badge.medium { background: #f5a52422; color: #b7791f; }
  .badge.low { background: #34c38f22; color: #1f8a5f; }
  .switch { position: relative; display: inline-block; width: 34px; height: 20px; vertical-align: middle; }
  .switch input { opacity: 0; width: 0; height: 0; }
  .slider { position: absolute; inset: 0; background: var(--border); border-radius: 10px; cursor: pointer; transition: background 0.15s; }
  .slider::before {
    content: ""; position: absolute; width: 16px; height: 16px; left: 2px; top: 2px;
    background: #fff; border-radius: 50%; transition: transform 0.15s;
  }
  .switch input:checked + .slider { background: var(--accent); }
  .switch input:checked + .slider::before { transform: translateX(14px); }
  .switch input:disabled + .slider { opacity: 0.5; cursor: default; }
  .switch input:focus-visible + .slider { outline: 2px solid var(--accent); outline-offset: 2px; }
</style>
