<script lang="ts">
  import { hardwareApi, type Hardware, type DiskHealth } from "../api";
  import { bytes, mem } from "../format";
  import { Sorter } from "../sort.svelte";
  import SortTh from "../SortTh.svelte";

  let hw = $state<Hardware | null>(null);
  let error = $state("");

  // Every 5 s while this screen is open (it unmounts when hidden).
  $effect(() => {
    const tick = () => hardwareApi.get().then((x) => (hw = x)).catch((e) => (error = String(e)));
    tick();
    const id = setInterval(tick, 5000);
    return () => clearInterval(id);
  });

  const deg = (c: number | null | undefined) => (c == null ? "—" : `${c.toFixed(0)} °C`);
  const pctOf = (a: number, b: number) => (b > 0 ? (a / b) * 100 : 0);
  const load = (p: number) => (p >= 85 ? "hot" : p >= 60 ? "warm" : "ok");
  const tone = (v: string | null | undefined) =>
    v === "Good" || v === "Normal" ? "good" : v === "Watch" || v === "Elevated" ? "watch" : v ? "bad" : "";
  const n = (v: number | null | undefined) => (v == null ? "—" : v.toLocaleString());
  type Cache = Hardware["caches"][number];
  type Module = Hardware["memory"]["modules"][number];
  // Keep the order the OS reports (L1 → L3, slot order) until a header is clicked.
  const cacheSort = new Sorter<Cache>(
    {
      name: { value: (c) => [c.level, c.kind] },
      size: { value: (c) => c.size_bytes, first: -1 },
      count: { value: (c) => c.count, first: -1 },
      scope: { value: (c) => c.scope },
    },
    [],
  );
  const moduleSort = new Sorter<Module>(
    {
      slot: { value: (m) => m.slot },
      size: { value: (m) => m.size_bytes, first: -1 },
      kind: { value: (m) => m.kind },
      speed: { value: (m) => m.speed_mts || null, first: -1 },
      maker: { value: (m) => m.manufacturer },
    },
    [],
  );
  const cacheName = (level: number, kind: string) =>
    `L${level}${kind === "Data" ? " data" : kind === "Instruction" ? " instruction" : ""}`;
  const ghz = (mhz: number) => (mhz >= 1000 ? `${(mhz / 1000).toFixed(2)} GHz` : `${mhz} MHz`);
  const years = (h: number) => (h >= 24 * 365 ? ` (${(h / 24 / 365).toFixed(1)} years)` : "");

  const coreSummary = $derived.by(() => {
    const c = hw?.cpu;
    if (!c) return "";
    const parts = [];
    if (c.physical_cores != null) parts.push(`${c.physical_cores} cores`);
    if (c.performance_cores != null && c.efficiency_cores != null)
      parts.push(`${c.performance_cores} performance + ${c.efficiency_cores} efficiency`);
    parts.push(`${c.logical_cores} threads`);
    return parts.join(" · ");
  });

  const totalCache = $derived(hw?.caches.reduce((a, c) => a + c.size_bytes * (c.count ?? 1), 0) ?? 0);
  const diskLabel = (d: DiskHealth) =>
    [d.kind, d.interface && !d.kind?.includes(d.interface) ? d.interface : null, d.internal === false ? "external" : null, d.capacity_bytes != null ? bytes(d.capacity_bytes) : null]
      .filter(Boolean)
      .join(" · ");
</script>

<header>
  <h1>Hardware</h1>
  <p class="muted">Processor, caches, memory, graphics and drive health, from what this computer reports without admin rights. Updates every 5 seconds.</p>
</header>
{#if error}<p class="error">{error}</p>{/if}

{#if !hw}
  <p class="muted">Reading hardware…</p>
{:else}
  <div class="grid two">
    <!-- Processor -->
    <div class="card">
      <h3>Processor</h3>
      <p class="title">{hw.cpu.brand}</p>
      <p class="muted small">{coreSummary}{hw.cpu.frequency_mhz ? ` · ${ghz(hw.cpu.frequency_mhz)}` : ""} · {hw.cpu.arch}</p>
      <div class="big"><span class={load(hw.cpu.usage)}>{hw.cpu.usage.toFixed(0)}%</span><span class="muted small">busy overall</span></div>
      <div class="cores" style:--cols={Math.min(8, Math.ceil(Math.sqrt(hw.cpu.per_core.length * 2)))}>
        {#each hw.cpu.per_core as u, i}
          <div class="core" title="Core {i + 1}: {u.toFixed(0)}%">
            <div class="fill {load(u)}" style:height="{Math.max(2, u)}%"></div>
            <span>{i + 1}</span>
          </div>
        {/each}
      </div>
      <p class="note">Each bar is one logical core (thread). Hybrid chips run light work on efficiency cores and heavy work on performance cores.</p>
    </div>

    <!-- Caches -->
    <div class="card">
      <h3>Processor caches</h3>
      {#if hw.caches.length}
        <table>
          <thead><tr>
            <SortTh sorter={cacheSort} col="name">Cache</SortTh>
            <SortTh sorter={cacheSort} col="size">Size</SortTh>
            <SortTh sorter={cacheSort} col="count">How many</SortTh>
            <SortTh sorter={cacheSort} col="scope">Shared by</SortTh>
          </tr></thead>
          <tbody>
            {#each cacheSort.sort(hw.caches) as c}
              <tr>
                <td>{cacheName(c.level, c.kind)}</td>
                <td>{mem(c.size_bytes)}</td>
                <td>{c.count ?? "—"}</td>
                <td class="muted">{c.scope ?? "—"}</td>
              </tr>
            {/each}
          </tbody>
        </table>
        {#if hw.caches.every((c) => c.count != null)}<p class="muted small">{mem(totalCache)} of cache in total.</p>{/if}
      {/if}
      {#if hw.caches_note}<p class={hw.caches.length ? "note" : "na"}>{hw.caches_note}</p>{/if}
      <p class="note">Small, fast memory on the chip: L1 is closest to each core, L2 and L3 are larger and slower. Bigger caches help with large working sets such as games, compiling and databases.</p>
    </div>

    <!-- Memory -->
    <div class="card">
      <h3>Memory <span class="badge {tone(hw.memory.health)}">{hw.memory.health}</span></h3>
      <div class="big"><span>{mem(hw.memory.used_bytes)}</span><span class="muted small">used of {mem(hw.memory.total_bytes)} · {mem(hw.memory.available_bytes)} available</span></div>
      <div class="meter"><div class={tone(hw.memory.pressure)} style:width="{pctOf(hw.memory.used_bytes, hw.memory.total_bytes)}%"></div></div>
      <dl>
        <dt>Pressure</dt><dd><span class="badge {tone(hw.memory.pressure)}">{hw.memory.pressure}</span> <span class="muted small">{hw.memory.pressure_basis}</span></dd>
        <dt>Swap</dt><dd>{hw.memory.swap_total_bytes ? `${mem(hw.memory.swap_used_bytes)} of ${mem(hw.memory.swap_total_bytes)}` : hw.memory.swap_used_bytes ? mem(hw.memory.swap_used_bytes) : "None in use"}</dd>
        {#if hw.memory.compressed_bytes != null}<dt>Compressed</dt><dd>{mem(hw.memory.compressed_bytes)}</dd>{/if}
        {#if hw.memory.ecc}<dt>Error correction</dt><dd class:warnc={hw.memory.ecc.uncorrected > 0}>{n(hw.memory.ecc.corrected)} corrected · {n(hw.memory.ecc.uncorrected)} uncorrectable</dd>{/if}
      </dl>
      {#each hw.memory.concerns as c}<p class="concern">{c}</p>{/each}
      {#if hw.memory.modules.length}
        <table>
          <thead><tr>
            <SortTh sorter={moduleSort} col="slot">Module</SortTh>
            <SortTh sorter={moduleSort} col="size">Size</SortTh>
            <SortTh sorter={moduleSort} col="kind">Type</SortTh>
            <SortTh sorter={moduleSort} col="speed">Speed</SortTh>
            <SortTh sorter={moduleSort} col="maker">Maker</SortTh>
          </tr></thead>
          <tbody>
            {#each hw.memory.modules as md, i}
              <tr>
                <td title={md.part ?? ""}>{md.slot ?? `Module ${i + 1}`}{#if md.status}<span class="muted small"> · {md.status}</span>{/if}</td>
                <td>{md.size_bytes != null ? mem(md.size_bytes) : "—"}</td>
                <td>{md.kind ?? "—"}</td>
                <td>{md.speed_mts ? `${md.speed_mts} MT/s` : "—"}</td>
                <td>{md.manufacturer ?? "—"}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      {/if}
      {#if hw.memory.modules_note}<p class={hw.memory.modules.length ? "note" : "na"}>{hw.memory.modules_note}</p>{/if}
      <p class="note">{hw.memory.test_hint}</p>
    </div>

    <!-- Graphics -->
    <div class="card">
      <h3>Graphics</h3>
      {#each hw.gpus as g}
        <p class="title">{g.name}</p>
        <dl>
          {#if g.vendor}<dt>Maker</dt><dd>{g.vendor}</dd>{/if}
          <dt>GPU cores</dt><dd>{g.cores ?? "Not reported"}</dd>
          <dt>Video memory</dt>
          <dd>
            {#if g.unified_memory}
              Shared with the processor{#if g.vram_used_bytes != null} · {mem(g.vram_used_bytes)} in use by graphics{/if}
            {:else if g.vram_total_bytes != null}
              {g.vram_used_bytes != null ? `${mem(g.vram_used_bytes)} used of ` : ""}{mem(g.vram_total_bytes)}
            {:else}
              Not reported
            {/if}
          </dd>
          {#if g.utilization != null}<dt>Busy</dt><dd>{g.utilization.toFixed(0)}%</dd>{/if}
          {#if g.temp_c != null}<dt>Temperature</dt><dd>{deg(g.temp_c)}</dd>{/if}
          {#if g.driver}<dt>Driver · support</dt><dd>{g.driver}</dd>{/if}
        </dl>
        {#if !g.unified_memory && g.vram_total_bytes && g.vram_used_bytes != null}
          <div class="meter"><div style:width="{pctOf(g.vram_used_bytes, g.vram_total_bytes)}%"></div></div>
        {/if}
        {#if g.note}<p class="note">{g.note}</p>{/if}
      {:else}
        <p class="na">{hw.gpus_note ?? "No graphics devices found."}</p>
      {/each}
    </div>
  </div>

  <!-- Drives -->
  <div class="card drives">
    <h3>Drives (SSD and HDD health)</h3>
    {#each hw.disks as d}
      <div class="drive">
        <div class="head">
          <p class="title">{d.name}</p>
          {#if d.verdict}<span class="badge {tone(d.verdict)}">{d.verdict}</span>{/if}
        </div>
        <p class="muted small">{diskLabel(d)}</p>
        {#each d.concerns as c}<p class="concern">{c}</p>{/each}
        <dl class="cols">
          <dt>SMART status</dt><dd>{d.smart_status ?? "Not available"}</dd>
          <dt>Temperature</dt><dd>{deg(d.temp_c)}</dd>
          {#if d.wear_pct != null}<dt>Wear</dt><dd>{d.wear_pct.toFixed(0)}% of rated life used</dd>{/if}
          {#if d.available_spare_pct != null}<dt>Spare blocks</dt><dd>{d.available_spare_pct.toFixed(0)}%{d.spare_threshold_pct != null ? ` (warns at ${d.spare_threshold_pct.toFixed(0)}%)` : ""}</dd>{/if}
          {#if d.data_written_bytes != null}<dt>Data written</dt><dd>{bytes(d.data_written_bytes)}</dd>{/if}
          {#if d.data_read_bytes != null}<dt>Data read</dt><dd>{bytes(d.data_read_bytes)}</dd>{/if}
          {#if d.power_on_hours != null}<dt>Powered on</dt><dd>{d.power_on_hours.toLocaleString()} h{years(d.power_on_hours)}</dd>{/if}
          {#if d.power_cycles != null}<dt>Power cycles</dt><dd>{n(d.power_cycles)}</dd>{/if}
          {#if d.unsafe_shutdowns != null}<dt>Unsafe shutdowns</dt><dd>{n(d.unsafe_shutdowns)}</dd>{/if}
          {#if d.media_errors != null}<dt>Media errors</dt><dd class:warnc={d.media_errors > 0}>{n(d.media_errors)}</dd>{/if}
          {#if d.reallocated_sectors != null}<dt>Remapped sectors</dt><dd class:warnc={d.reallocated_sectors > 0}>{n(d.reallocated_sectors)}</dd>{/if}
          {#if d.pending_sectors != null}<dt>Pending sectors</dt><dd class:warnc={d.pending_sectors > 0}>{n(d.pending_sectors)}</dd>{/if}
          {#if d.uncorrectable_sectors != null}<dt>Unreadable sectors</dt><dd class:warnc={d.uncorrectable_sectors > 0}>{n(d.uncorrectable_sectors)}</dd>{/if}
        </dl>
        {#if d.note}<p class="note">{d.note}</p>{/if}
      </div>
    {:else}
      <p class="na">{hw.disks_note ?? "No drives found."}</p>
    {/each}
    <p class="note">"Watch" means a reading drive makers treat as an early warning; "Replace soon" means back up now. SSDs wear by data written; hard drives fail by sectors going bad.</p>
  </div>
{/if}

<style>
  h3 { margin: 0 0 10px; font-size: 14px; color: var(--muted); font-weight: 600; display: flex; align-items: center; gap: 8px; }
  .title { font-weight: 600; margin: 0 0 2px; }
  .big { display: flex; align-items: baseline; gap: 8px; margin: 8px 0; }
  .big > span:first-child { font-size: 26px; font-weight: 700; }
  .big .warm { color: #b7791f; }
  .big .hot { color: var(--danger); }
  .small { font-size: 12px; }
  .na { color: var(--muted); font-size: 13px; font-style: italic; }
  .meter { height: 8px; background: var(--border); border-radius: 4px; overflow: hidden; margin: 4px 0 10px; }
  .meter > div { height: 100%; background: var(--accent); }
  .meter > .watch { background: var(--warn); }
  .meter > .bad { background: var(--danger); }
  .cores { display: grid; grid-template-columns: repeat(var(--cols), 1fr); gap: 4px; }
  .core { position: relative; height: 38px; background: var(--border); border-radius: 4px; overflow: hidden; }
  .core .fill { position: absolute; left: 0; right: 0; bottom: 0; }
  .core span { position: absolute; top: 2px; left: 4px; font-size: 10px; color: var(--muted); }
  .fill.ok { background: #34c38f99; }
  .fill.warm { background: #f5a524bb; }
  .fill.hot { background: var(--danger); }
  table { width: 100%; border-collapse: collapse; font-size: 13px; margin: 6px 0; }
  table :global(th) { text-align: left; color: var(--muted); font-weight: 500; font-size: 12px; padding: 3px 6px 3px 0; border-bottom: 1px solid var(--border); }
  td { padding: 3px 6px 3px 0; border-bottom: 1px solid var(--border); }
  dl { display: grid; grid-template-columns: auto 1fr; gap: 4px 12px; margin: 6px 0; font-size: 13px; }
  dl.cols { grid-template-columns: repeat(auto-fill, minmax(130px, auto) minmax(160px, 1fr)); }
  dt { color: var(--muted); }
  dd { margin: 0; }
  .warnc { color: var(--danger); font-weight: 600; }
  .badge { font-size: 11px; padding: 1px 8px; border-radius: 9px; background: var(--border); color: var(--muted); font-weight: 600; }
  .badge.good { background: #34c38f22; color: #1f8a5f; }
  .badge.watch { background: #f5a52422; color: #b7791f; }
  .badge.bad { background: #e5484d22; color: var(--danger); }
  .concern { margin: 4px 0; font-size: 13px; color: #b7791f; }
  .drives { margin-top: 16px; }
  .drive { padding: 10px 0; border-bottom: 1px solid var(--border); }
  .drive:last-of-type { border-bottom: none; }
  .head { display: flex; align-items: center; gap: 10px; }
</style>
