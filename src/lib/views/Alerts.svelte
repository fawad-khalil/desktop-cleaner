<script lang="ts">
  import { listen } from "@tauri-apps/api/event";
  import { alertsApi, type AlertsView } from "../api";

  let v = $state<AlertsView | null>(null);
  let error = $state("");
  let tested = $state(false);

  const load = () => alertsApi.get().then((x) => (v = x)).catch((e) => (error = String(e)));

  $effect(() => {
    load();
    const un = [listen("alert", load), listen("alerts-changed", load)];
    return () => un.forEach((p) => p.then((f) => f()));
  });

  function save() {
    if (v) alertsApi.save(v.settings).then(load).catch((e) => (error = String(e)));
  }
  function test() {
    alertsApi.test().then(() => (tested = true)).catch((e) => (error = String(e)));
  }
  const when = (s: number) => new Date(s * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
</script>

<header>
  <h1>Alerts</h1>
  <p class="muted">Desktop notifications while DesktopCleaner runs, from the same readings as the Drives, Health and Processes screens. Each problem is announced once, when it starts. Nothing needs admin rights, and a reading the computer doesn't give never triggers an alert.</p>
</header>
{#if error}<p class="error">{error}</p>{/if}

{#if v}
  {@const s = v.settings}
  <div class="grid two">
    <div class="card">
      <h3>What to watch</h3>
      <label class="row"><input type="checkbox" bind:checked={s.enabled} onchange={save} /> <strong>Alerts on</strong></label>
      <fieldset disabled={!s.enabled}>
        <label class="row"><input type="checkbox" bind:checked={s.low_disk} onchange={save} /> Low disk space</label>
        <p class="sub">
          When a drive has less than
          <input type="number" min="1" max="50" bind:value={s.low_disk_pct} onchange={save} />% or
          <input type="number" min="0" max="1000" step="1" bind:value={s.low_disk_gb} onchange={save} /> GB free. Checked every 5 minutes.
        </p>
        <label class="row"><input type="checkbox" bind:checked={s.drive_health} onchange={save} /> Drive health</label>
        <p class="sub">When a drive's verdict drops to Watch or Replace soon (see Hardware › Storage).</p>
        <label class="row"><input type="checkbox" bind:checked={s.battery} onchange={save} /> Battery health</label>
        <p class="sub">When capacity falls below 90, 80, 70, 60 or 50% of design, the battery reaches its rated cycle count, or it reports a permanent failure.</p>
        <label class="row"><input type="checkbox" bind:checked={s.runaway} onchange={save} /> Busy processes</label>
        <p class="sub">
          When one process uses
          <input type="number" min="25" max="1000" step="5" bind:value={s.runaway_cpu_pct} onchange={save} />% of a CPU core or more for
          <input type="number" min="1" max="120" bind:value={s.runaway_minutes} onchange={save} /> minutes straight.
        </p>
      </fieldset>
      <button onclick={test}>Send a test notification</button>
      {#if tested}<p class="note">Sent. If nothing appeared, check that notifications are allowed for DesktopCleaner in your system's notification settings.</p>{/if}
    </div>

    <div class="card">
      <h3>In the background</h3>
      {#if v.tray}
        <label class="row"><input type="checkbox" bind:checked={s.run_in_background} onchange={save} /> Keep running in the tray when the window is closed</label>
        <p class="note">Open the window again or quit from the DesktopCleaner icon in the menu bar (macOS) or system tray (Windows, Linux).</p>
      {:else}
        <p class="na">This desktop has no system tray, so alerts only run while the window is open.</p>
      {/if}
      <h3>This session</h3>
      {#if v.recent.length}
        <ul class="recent">
          {#each v.recent as a}
            <li><strong>{a.title}</strong><span class="muted small"> · {when(a.at)}</span><br /><span class="muted">{a.body}</span></li>
          {/each}
        </ul>
      {:else}
        <p class="muted">No alerts yet.</p>
      {/if}
    </div>
  </div>
{:else if !error}
  <p class="muted">Loading…</p>
{/if}

<style>
  h3 { margin: 0 0 10px; font-size: 15px; }
  h3:not(:first-child) { margin-top: 18px; }
  .row { display: flex; gap: 8px; align-items: center; margin: 10px 0 2px; }
  .sub { margin: 0 0 6px 26px; color: var(--muted); font-size: 13px; }
  .sub input { width: 64px; }
  fieldset { border: 0; padding: 0; margin: 0 0 14px; }
  fieldset:disabled { opacity: 0.5; }
  .na { color: var(--muted); font-style: italic; }
  .small { font-size: 12px; }
  .recent { list-style: none; padding: 0; margin: 0; }
  .recent li { padding: 8px 0; border-top: 1px solid var(--border); }
</style>
