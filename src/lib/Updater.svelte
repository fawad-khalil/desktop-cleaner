<script lang="ts">
  import { check, type Update } from "@tauri-apps/plugin-updater";
  import { relaunch } from "@tauri-apps/plugin-process";
  import { api, type UpdateSupport } from "./api";
  import { bytes } from "./format";

  /** First check a few seconds after launch, then every few hours while open. */
  const FIRST_CHECK_MS = 5_000;
  const RECHECK_MS = 6 * 60 * 60 * 1000;

  type Status = "idle" | "checking" | "current" | "available" | "downloading" | "installing" | "error";

  let support = $state<UpdateSupport | null>(null);
  let status = $state<Status>("idle");
  let update = $state<Update | null>(null);
  let error = $state<string | null>(null);
  let done = $state(0);
  let total = $state<number | null>(null);
  /** A manual check shows "up to date"; background checks stay quiet. */
  let manual = $state(false);

  $effect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    let interval: ReturnType<typeof setInterval> | undefined;
    api.updateSupport().then((s) => {
      support = s;
      if (!s.enabled) return;
      timer = setTimeout(() => runCheck(false), FIRST_CHECK_MS);
      interval = setInterval(() => runCheck(false), RECHECK_MS);
    }).catch(() => {});
    return () => {
      clearTimeout(timer);
      clearInterval(interval);
    };
  });

  async function runCheck(byUser: boolean) {
    // Never interrupt a download, and keep an update already found.
    if (status === "checking" || status === "downloading" || status === "installing") return;
    if (status === "available" && !byUser) return;
    manual = byUser;
    status = "checking";
    error = null;
    try {
      const found = await check();
      update = found;
      status = found ? "available" : "current";
    } catch (e) {
      update = null;
      error = String(e);
      status = "error";
    }
  }

  async function install() {
    if (!update) return;
    status = "downloading";
    done = 0;
    total = null;
    error = null;
    try {
      await update.downloadAndInstall((ev) => {
        if (ev.event === "Started") total = ev.data.contentLength ?? null;
        else if (ev.event === "Progress") done += ev.data.chunkLength;
        else if (ev.event === "Finished") status = "installing";
      });
      // Windows quits by itself to run the installer; elsewhere restart into the new version.
      await relaunch();
    } catch (e) {
      error = String(e);
      status = "error";
    }
  }

  const pct = $derived(total ? Math.min(100, Math.round((done / total) * 100)) : null);
</script>

{#if support}
  <div class="updater" class:highlight={status === "available" || status === "downloading" || status === "installing"}>
    {#if status === "available" && update}
      <strong>Update available: v{update.version}</strong>
      {#if update.body}<p class="notes" title={update.body}>{update.body}</p>{/if}
      <button class="go" onclick={install}>Install and restart</button>
    {:else if status === "downloading"}
      <strong>Downloading v{update?.version}…</strong>
      <div class="bar"><div style:width={pct === null ? "30%" : `${pct}%`} class:indeterminate={pct === null}></div></div>
      <span class="small">{bytes(done)}{total ? ` of ${bytes(total)}` : ""}</span>
    {:else if status === "installing"}
      <strong>Installing v{update?.version}…</strong>
      <span class="small">DesktopCleaner restarts when it's done.</span>
    {:else}
      <div class="row">
        <span>Version {support.version}</span>
        {#if support.enabled}
          <button class="link" onclick={() => runCheck(true)} disabled={status === "checking"}>
            {status === "checking" ? "Checking…" : "Check for updates"}
          </button>
        {/if}
      </div>
      {#if !support.enabled}
        <span class="small" title={support.reason ?? ""}>Updates off: {support.reason}</span>
      {:else if status === "current" && manual}
        <span class="small">You're on the latest version.</span>
      {:else if status === "error" && !update}
        <span class="small err" title={error ?? ""}>Couldn't check for updates: {error}</span>
      {/if}
    {/if}
    {#if status === "error" && update}
      <span class="small err" title={error ?? ""}>The update didn't install: {error}</span>
      <button class="go" onclick={install}>Try again</button>
    {/if}
  </div>
{/if}

<style>
  .updater {
    padding: 10px 10px 4px; border-top: 1px solid #ffffff1a; font-size: 12px; color: var(--nav-text);
    display: flex; flex-direction: column; gap: 6px;
  }
  .updater.highlight { background: #4f8cff22; border-radius: 8px; border-top-color: transparent; padding-bottom: 10px; }
  strong { color: #fff; }
  .row { display: flex; justify-content: space-between; align-items: center; gap: 8px; }
  .small { color: var(--nav-text); opacity: 0.8; overflow: hidden; text-overflow: ellipsis; display: -webkit-box;
    -webkit-line-clamp: 3; line-clamp: 3; -webkit-box-orient: vertical; }
  .err { color: #ffb4b6; opacity: 1; }
  .notes { margin: 0; opacity: 0.8; overflow: hidden; display: -webkit-box; -webkit-line-clamp: 3; line-clamp: 3;
    -webkit-box-orient: vertical; white-space: pre-line; }
  .updater button.link {
    all: unset; cursor: pointer; color: var(--accent); padding: 0; font-size: 12px;
  }
  .updater button.link:disabled { cursor: default; opacity: 0.7; }
  .updater button.go {
    all: unset; cursor: pointer; background: var(--accent); color: #fff; padding: 6px 10px; border-radius: 6px;
    text-align: center; font-weight: 600;
  }
  .bar { height: 4px; background: #ffffff22; border-radius: 2px; overflow: hidden; }
  .bar div { height: 100%; background: var(--accent); transition: width 0.2s; }
  .bar div.indeterminate { animation: slide 1.2s infinite linear; }
  @keyframes slide { from { transform: translateX(-100%); } to { transform: translateX(350%); } }
</style>
