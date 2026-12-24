<script lang="ts">
  import { tick, untrack } from "svelte";

  import Button from "../../../components/ui/Button.svelte";
  import { locale, t } from "../../../data/locale.svelte";
  import { ask } from "../../../utils/confirm.svelte";
  import {
    fileFailure,
    loadStrategies,
    removeStrategy,
    removeStrategyFile,
    strategies,
    strategyFailure,
    strategyFiles,
    uploadStrategyFile,
  } from "../strategies.svelte";
  import { search } from "../strategy-search.svelte";
  import AddStrategiesDialog from "./AddStrategiesDialog.svelte";
  import FindStrategiesDialog from "./FindStrategiesDialog.svelte";
  import OwnStrategy from "./StrategyRow.svelte";

  import { ChevronRight } from "../../../components/ui/icons";
  import type { StrategyFile, StrategyRow } from "../../../types";
  import { HttpError } from "../../../utils/fetcher";
  import { strategyLabel } from "../desync";
  import { describe, shortDate, statusOf, strategyGroups, withKeys } from "../strategies";
  import { searchEnded, searchLine } from "../strategy-check-text";

  const SAID_MS = 5000;

  let { active }: { active: boolean } = $props();

  let section = $state<HTMLElement>();
  let dialog = $state.raw<{ saved: StrategyRow | null } | null>(null);
  let finding = $state(false);
  let busy = $state(false);
  const none = { key: "", text: "", cause: "" };
  let failure = $state(none);
  let said = $state("");
  let refused = $state("");
  let unfolded = $state({ sites: false, quic: false });
  let showFiles = $state(false);

  $effect(() => {
    if (!active) {
      dialog = null;
      finding = false;
      return;
    }
    untrack(() => {
      failure = none;
      said = "";
      void loadStrategies(true, true);
    });
  });

  $effect(() => {
    const front = !active || dialog ? "off" : finding ? "dialog" : "block";
    untrack(() => search.watch(front));
    return () => search.watch("off");
  });

  const hunt = $derived.by(() => {
    if (search.running) return searchLine(search.check!, search.check!.found ?? 0, t);
    return search.news ? searchEnded(search.check!, search.check!.found ?? 0, t) : "";
  });

  const findButton = () => section?.querySelector<HTMLElement>("[data-strategies-find]");

  function openFind() {
    refused = "";
    search.problem = null;
    finding = true;
  }

  async function closeFind() {
    finding = false;
    search.problem = null;
    await tick();
    setTimeout(() => {
      if (document.activeElement === document.body) findButton()?.focus({ preventScroll: true });
    });
  }

  async function stopSearch() {
    await search.stop();
    await tick();
    if (document.activeElement !== document.body) return;
    section?.querySelector<HTMLElement>("[data-search-open]")?.focus({ preventScroll: true });
  }

  $effect(() => {
    if (!said) return;
    const timer = setTimeout(() => (said = ""), SAID_MS);
    return () => clearTimeout(timer);
  });

  $effect(() => {
    strategyFiles.watched = active && showFiles;
    return () => {
      strategyFiles.watched = false;
    };
  });

  const groups = $derived(strategyGroups(strategies.rows));

  const own = $derived(withKeys(groups.own, (row) => row.id || `file:${row.name}`));
  const files = $derived(withKeys(strategyFiles.list, (file) => `blob:${file.name}`));

  function causeOf(key: string): string {
    const row = own.find((r) => r.key === key)?.item;
    if (row) return JSON.stringify([row.code, row.arg, row.groups]);
    const file = files.find((f) => f.key === key)?.item;
    return file ? JSON.stringify(file.usedBy) : "gone";
  }

  $effect(() => {
    if (failure.key && failure.cause !== causeOf(failure.key)) failure = none;
  });

  async function run(
    key: string,
    act: () => Promise<void>,
    reason: (error: unknown) => string,
  ): Promise<boolean> {
    if (busy) return false;
    busy = true;
    failure = none;
    said = "";
    try {
      await act();
      return true;
    } catch (error) {
      failure = { key, text: reason(error), cause: causeOf(key) };
      return false;
    } finally {
      busy = false;
    }
  }

  const unfound = (error: unknown) => error instanceof HttpError && error.status === 404;

  const unlessGone = (stays: () => boolean) => (error: unknown) => {
    if (!unfound(error) || stays()) throw error;
  };

  const orByHand =
    (reason: (error: unknown) => string, folder: string) =>
    (error: unknown): string =>
      unfound(error)
        ? t(
            "The router did not find a file by this name. Remove it on the router by hand, from the folder {folder}",
          ).replace("{folder}", () => folder)
        : reason(error);

  const held = () =>
    section?.contains(document.activeElement) ? (document.activeElement as HTMLElement) : null;

  type Focus = { was: HTMLElement; find: () => HTMLElement | null | undefined };
  let owed: Focus | null = null;

  async function refocus(was: HTMLElement | null, find: Focus["find"]) {
    owed = was && { was, find };
    await tick();
    passFocus();
  }

  function passFocus() {
    if (!owed || owed.was.isConnected) return;
    const { find } = owed;
    owed = null;
    if (document.activeElement === document.body) find()?.focus({ preventScroll: true });
  }

  $effect(() => {
    void [strategies.rows, strategies.failed, strategyFiles.list, strategyFiles.failed];
    passFocus();
  });

  async function retry() {
    const was = held();
    await loadStrategies(true, true);
    await refocus(was, () => section?.querySelector<HTMLElement>(".toggle") ?? addButton());
  }

  const addButton = () => section?.querySelector<HTMLElement>("[data-strategies-add]");

  function deleteButton(list: string, index: number) {
    const buttons = section?.querySelectorAll<HTMLElement>(`${list} [data-strategy-delete]`);
    if (!buttons?.length) return addButton();
    return buttons[Math.min(index, buttons.length - 1)];
  }

  async function added(names: string[], open: boolean) {
    said = t("Added: {names}").replace("{names}", () => names.join(", "));
    if (!open) return;
    dialog = null;
    finding = false;
    await tick();
    const first = `[data-strategy-row="${CSS.escape(`user:${names[0]}`)}"] .toggle`;
    (section?.querySelector<HTMLElement>(first) ?? addButton())?.focus();
  }

  function notAdded(error: unknown) {
    refused = t("Strategies were not added. {reason}").replace("{reason}", () =>
      strategyFailure(error),
    );
  }

  async function remove(key: string, row: StrategyRow) {
    const was = held();
    const index = own.findIndex((r) => r.key === key);
    const ok = await ask({
      tone: "danger",
      title: t("Delete strategy {name}?").replace("{name}", () => row.name),
      message: t("The file is removed from the router and running desync tunnels restart."),
      confirm: t("Delete"),
    });
    if (!ok) return;
    const done = await run(
      key,
      () =>
        removeStrategy(row.name).catch(
          unlessGone(() => !strategies.failed && own.some((r) => r.key === key)),
        ),
      orByHand(strategyFailure, "/opt/etc/firc/strategies"),
    );
    if (done) said = t("Deleted: {name}").replace("{name}", () => row.name);
    await refocus(was, () => deleteButton("[data-strategies-own]", index));
  }

  async function removeFile(key: string, file: StrategyFile) {
    const was = held();
    const index = files.findIndex((f) => f.key === key);
    const ok = await ask({
      tone: "danger",
      title: t("Delete the file {name}?").replace("{name}", () => file.name),
      message: t("The file is removed from the router."),
      confirm: t("Delete"),
    });
    if (!ok) return;
    const done = await run(
      key,
      () =>
        removeStrategyFile(file.name).catch(
          unlessGone(() => !strategyFiles.failed && files.some((f) => f.key === key)),
        ),
      orByHand(fileFailure, "/opt/etc/firc/blobs"),
    );
    if (done) said = t("Deleted: {name}").replace("{name}", () => file.name);
    await refocus(was, () => deleteButton("[data-strategies-files]", index));
  }

  async function upload(key: string, row: StrategyRow, wanted: string, file: File) {
    const was = held();
    if (!(await run(key, () => uploadStrategyFile(wanted, file), fileFailure))) return;
    const now = own.find((r) => r.key === key)?.item;
    if (now && !strategies.failed) {
      const { text } = statusOf(now, strategies.running, t, locale.current);
      said = `${row.name}: ${text}`;
    }
    await refocus(was, () =>
      section?.querySelector<HTMLElement>(`[data-strategy-row="${CSS.escape(key)}"] .toggle`),
    );
  }

  const uploaded = (file: StrategyFile) =>
    t("{n} B, uploaded {date}")
      .replace("{n}", String(file.size))
      .replace("{date}", () => shortDate(file.at, locale.current));
</script>

{#snippet fold(label: string, open: boolean, controls: string, toggle: () => void)}
  <button
    type="button"
    class="fold"
    aria-expanded={open}
    aria-controls={open ? controls : undefined}
    onclick={toggle}
  >
    <span class="chev" class:open><ChevronRight size={16} /></span>
    {label}
  </button>
{/snippet}

{#snippet told(row: StrategyRow)}
  <span class="label">{strategyLabel(row.id, t)}</span>
  <span class="about">{describe(row.parts, t, locale.current)}</span>
{/snippet}

{#snippet builtin(which: "sites" | "quic", label: string)}
  {@const rows = groups[which]}
  {@render fold(
    label.replace("{n}", String(rows.length)),
    unfolded[which],
    `strategies-${which}`,
    () => (unfolded[which] = !unfolded[which]),
  )}
  {#if unfolded[which]}
    <div class="builtin" id="strategies-{which}" data-strategies-builtin>
      {#each rows as row (row.id)}
        {#if row.text}
          <details data-strategy-row={row.id}>
            <summary class="line">
              <span class="chev"><ChevronRight size={14} /></span>
              {@render told(row)}
            </summary>
            <pre>{row.text}</pre>
          </details>
        {:else}
          <div class="line" data-strategy-row={row.id}>{@render told(row)}</div>
        {/if}
      {/each}
    </div>
  {/if}
{/snippet}

{#snippet unloaded(text: string)}
  <div class="refusal" role="alert">
    {text}
    <Button small class="quiet-btn" onclick={() => void retry()}>{t("Try again")}</Button>
  </div>
{/snippet}

<svelte:document
  onfocusin={(event) => {
    if (event.target !== owed?.was) owed = null;
  }}
  onvisibilitychange={() => void search.look()}
/>

<section class="sec" bind:this={section} aria-labelledby="strategies-title" data-strategies>
  <div class="top">
    <div class="title">
      <h3 id="strategies-title">{t("Bypass strategies")}</h3>
      <p>{t("The tunnel tries your new strategies first and remembers what worked")}</p>
    </div>
    <div class="top-acts">
      <Button
        small
        class="add-btn find-btn"
        aria-haspopup="dialog"
        onclick={openFind}
        data-strategies-find>{t("Find")}</Button
      >
      <Button
        small
        class="primary add-btn"
        aria-haspopup="dialog"
        onclick={() => {
          refused = "";
          dialog = { saved: null };
        }}
        data-strategies-add>{t("Add")}</Button
      >
    </div>
  </div>

  <div class="said" role="status">{said}</div>
  <div class="said" aria-live="polite">{search.news ? hunt : ""}</div>

  {#if hunt}
    <div class="hunt" data-search-line>
      <span>{hunt}</span>
      <div class="hunt-acts">
        <Button small class="hunt-btn" aria-haspopup="dialog" onclick={openFind} data-search-open
          >{t("Open")}</Button
        >
        {#if search.running}
          <Button
            small
            class="hunt-btn"
            inactive={search.busy}
            aria-disabled={search.busy}
            onclick={() => void stopSearch()}
            data-search-stop>{t("Stop")}</Button
          >
        {/if}
      </div>
    </div>
  {/if}
  {#if search.problem && !finding}
    <div class="refusal" role="alert">{strategyFailure(search.problem)}</div>
  {/if}

  {#if refused}
    <div class="refusal" role="alert" data-add-refused>{refused}</div>
  {/if}

  {#if strategies.loaded}
    {#if groups.own.length > 0}
      <ul data-strategies-own>
        {#each own as { key, item: row } (key)}
          <OwnStrategy
            {row}
            running={strategies.running}
            {busy}
            failure={failure.key === key ? failure.text : ""}
            oncheck={() => (dialog = { saved: row })}
            onremove={() => void remove(key, row)}
            onupload={(wanted, file) => void upload(key, row, wanted, file)}
          />
        {/each}
      </ul>
    {:else}
      <p class="empty" data-strategies-empty>
        {t(
          "Found a strategy in a chat, on a forum or in an old nfqws2 config? Add it here and the tunnel will try it first.",
        )}
      </p>
    {/if}
  {/if}
  {#if strategies.failed}
    {@render unloaded(t("Could not load strategies"))}
  {/if}
  {#if strategies.loaded}
    {@render builtin("sites", t("Built-in for sites: {n}"))}
    {@render builtin("quic", t("Built-in for QUIC: {n}"))}
  {/if}

  {#if strategyFiles.list.length > 0}
    {@render fold(
      t("Files: {n}").replace("{n}", String(strategyFiles.list.length)),
      showFiles,
      "strategies-files",
      () => {
        showFiles = !showFiles;
        if (showFiles) void loadStrategies(true, true);
      },
    )}
    {#if showFiles}
      <ul class="files" id="strategies-files" data-strategies-files>
        {#each files as { key, item: file } (key)}
          <li data-strategy-file={file.name}>
            <div class="file">
              <div class="file-name">{file.name}</div>
              <div class="file-about">{uploaded(file)}</div>
              <div class="file-about">
                {file.usedBy.length
                  ? t("Needed by: {names}").replace("{names}", () => file.usedBy.join(", "))
                  : t("Not used")}
              </div>
              {#if failure.key === key}
                <div class="failure" role="alert">{failure.text}</div>
              {/if}
            </div>
            <Button
              small
              class="quiet-btn"
              inactive={busy}
              aria-label={t("Delete the file {name}").replace("{name}", () => file.name)}
              onclick={() => void removeFile(key, file)}
              data-strategy-delete>{t("Delete")}</Button
            >
          </li>
        {/each}
      </ul>
    {/if}
  {/if}
  {#if strategyFiles.failed && !strategies.failed}
    {@render unloaded(t("Could not load files"))}
  {/if}
</section>

{#if dialog}
  <AddStrategiesDialog
    saved={dialog.saved}
    onclose={() => (dialog = null)}
    onadded={(names, open) => void added(names, open)}
    onrefused={notAdded}
  />
{/if}

{#if finding}
  <FindStrategiesDialog
    onclose={() => void closeFind()}
    onadded={(names, open) => void added(names, open)}
    onrefused={notAdded}
  />
{/if}

<style>
  .sec {
    margin-top: 1rem;
    border-radius: 10px;
    background: var(--bg-light);
    overflow: hidden;
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .top {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 12px;
    padding: 12px 14px;
  }
  .title {
    flex: 1 1 12rem;
    min-width: 0;
  }
  h3 {
    margin: 0;
    font-size: 1.05rem;
    font-weight: 600;
  }
  .title p {
    margin: 2px 0 0;
    color: var(--text-2);
    font-size: 0.85rem;
    line-height: 1.35;
  }
  .sec :global(.add-btn) {
    flex: none;
    padding: 0.4rem 0.9rem;
    font-size: 0.9rem;
  }
  .sec :global(.quiet-btn) {
    flex: none;
    padding: 0.3rem 0.7rem;
    font-size: 0.85rem;
  }
  .empty {
    margin: 0;
    padding: 12px 14px;
    border-top: 1px solid var(--border-light);
    color: var(--text-2);
    font-size: 0.9rem;
    line-height: 1.4;
  }
  .said {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
  }
  .hunt {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 6px 12px;
    padding: 8px 14px;
    border-top: 1px solid var(--border-light);
    font-size: 0.9rem;
    line-height: 1.35;
    overflow-wrap: anywhere;
  }
  .top-acts,
  .hunt-acts {
    display: flex;
    gap: 8px;
  }
  .sec :global(.find-btn),
  .sec :global(.hunt-btn) {
    border-color: var(--bg-light-extra);
    background: var(--bg-light-extra);
    color: var(--text);
  }
  .sec :global(.hunt-btn) {
    padding: 0.3rem 0.7rem;
    font-size: 0.85rem;
  }
  .refusal {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 14px;
    border-top: 1px solid var(--border-light);
    color: var(--red);
    font-size: 0.9rem;
  }
  .failure {
    color: var(--red);
    font-size: 0.85rem;
    overflow-wrap: anywhere;
  }
  .fold {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    padding: 10px 14px;
    border: 0;
    border-top: 1px solid var(--border-light);
    background: none;
    color: var(--text-2);
    font: inherit;
    font-size: 0.9rem;
    text-align: left;
    cursor: pointer;
  }
  .fold:hover {
    color: var(--text);
  }
  .fold:focus-visible,
  summary:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  .chev {
    display: inline-flex;
    flex: none;
    color: var(--text-2);
    transition: transform 0.15s;
  }
  .chev.open,
  details[open] .chev {
    transform: rotate(90deg);
  }
  .fold .chev {
    justify-content: center;
    width: 20px;
  }
  .builtin {
    padding: 0 14px 10px;
  }
  .files {
    padding: 0 14px 10px 42px;
  }
  .line {
    display: grid;
    grid-template-columns: 20px 6.5rem minmax(0, 1fr);
    align-items: baseline;
    gap: 0 8px;
    padding: 5px 0;
    font-size: 0.9rem;
    line-height: 1.35;
  }
  summary {
    list-style: none;
    cursor: pointer;
  }
  summary::-webkit-details-marker {
    display: none;
  }
  .line .chev {
    align-self: start;
    align-items: center;
    justify-self: center;
    height: 1.35em;
  }
  .label {
    grid-column: 2;
  }
  .about,
  .file-about {
    color: var(--text-2);
    font-size: 0.85rem;
    line-height: 1.35;
    overflow-wrap: anywhere;
    text-wrap: pretty;
  }
  pre {
    margin: 2px 0 8px 28px;
    padding: 8px 10px;
    border-radius: 8px;
    background: var(--bg-medium);
    font-family: var(--font-mono);
    font-size: 0.8rem;
    line-height: 1.5;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .files li {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 6px 0;
  }
  .file {
    flex: 1;
    min-width: 0;
  }
  .file-name {
    font-size: 0.9rem;
    overflow-wrap: anywhere;
  }
  @media (max-width: 700px) {
    .top-acts {
      flex: 1 1 100%;
    }
    .line {
      grid-template-columns: 20px minmax(0, 1fr);
    }
    .about {
      grid-column: 2;
    }
  }
</style>
