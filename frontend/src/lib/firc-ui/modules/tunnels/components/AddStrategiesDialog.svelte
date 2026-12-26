<script lang="ts">
  import { onDestroy, onMount, tick, untrack } from "svelte";

  import Button from "../../../components/ui/Button.svelte";
  import Checkbox from "../../../components/ui/Checkbox.svelte";
  import GenericDialog from "../../../components/ui/GenericDialog.svelte";
  import { locale, t } from "../../../data/locale.svelte";
  import { addPicked, keepFocus, pressGuard } from "../dialog-guards.svelte";
  import { fileFailure, ownRows, strategies, strategyFailure } from "../strategies.svelte";
  import { estimateS, StrategyImport } from "../strategy-check.svelte";
  import OtherCheck from "./OtherCheck.svelte";
  import QuicBadge from "./QuicBadge.svelte";
  import StrategyCandidate from "./StrategyCandidate.svelte";
  import StrategyFootNotes from "./StrategyFootNotes.svelte";

  import "./strategies-dialog.css";

  import type { StrategyFound, StrategyRow } from "../../../types";
  import { HttpError } from "../../../utils/fetcher";
  import { fileToUpload, missingFileNote, noteText, reasonText, shortDate } from "../strategies";
  import {
    basesOf,
    cellView,
    estimateText,
    foundText,
    leftText,
    progressText,
    resultText,
    siteView,
    unsentText,
    type CellView,
  } from "../strategy-check-text";

  type Props = {
    saved?: StrategyRow | null;
    onclose: () => void;
    onadded?: (names: string[], open: boolean) => void;
    onrefused?: (error: unknown) => void;
  };

  let { saved = null, onclose, onadded, onrefused }: Props = $props();

  const TICK_ALL_FROM = 6;
  const uid = $props.id();
  const imp = new StrategyImport(untrack(() => saved));

  let field = $state<HTMLTextAreaElement>();
  let siteField = $state<HTMLInputElement>();
  let picker = $state<HTMLInputElement>();
  let list = $state<HTMLElement>();
  let buttons = $state<HTMLElement>();
  let site = $state("");
  let siteProblem = $state("");
  let width = $state(0);
  let uploadFor = 0;
  let shown = true;

  const rows = $derived(imp.ordered);
  const ticked = $derived(new Set(imp.chosen.map((c) => c.n)));
  const problems = $derived(imp.nameProblems());
  const results = $derived(new Map((imp.check?.rows ?? []).map((row) => [row.n, row])));
  const hosts = $derived(imp.check?.sites ?? []);
  const bases = $derived(basesOf(hosts));
  const column = $derived(hosts.length > 3 ? 88 : 112);
  const stacked = $derived(width > 0 && width < 300 + (hosts.length || imp.sites.length) * column);
  const usable = $derived(imp.usable.length);
  const canStart = $derived(
    imp.idle && !imp.other && imp.pick.length > 0 && (imp.sites.length > 0 || site.trim() !== ""),
  );

  const summary = $derived.by(() => {
    const { check } = imp;
    if (check && imp.running) {
      return progressText(imp.ready, check.pick.length, t, locale.current);
    }
    if (check) {
      return resultText(
        {
          state: check.state,
          sites: check.sites,
          works: imp.works,
          judged: check.state === "done" ? imp.judged : imp.tried,
          total: check.pick.length,
        },
        t,
        locale.current,
      );
    }
    return !saved && imp.found.length > 0
      ? foundText(imp.found.length, usable, t, locale.current)
      : "";
  });

  const said = $derived.by(() => {
    const { check } = imp;
    if (imp.silent) return t("The router does not answer, still asking");
    if (check && imp.running) {
      const tenths = Math.floor(10 * imp.progress.part);
      return t("Checked: {n}%").replace("{n}", String(tenths * 10));
    }
    return imp.parsing ? "" : summary;
  });

  const notes = $derived.by(() => {
    if (imp.running) {
      const left = imp.silent ? "" : leftText(imp.check?.leftS ?? 0, t);
      return [left, t("The running tunnel is not touched")];
    }
    if (imp.found.length === 0) return [];
    const estimate =
      !imp.ended && imp.pick.length > 0 && imp.sites.length > 0
        ? estimateText(estimateS(imp.kinds.tcp, imp.kinds.quic, imp.sites.length), t)
        : "";
    const restart =
      !saved && strategies.running && ticked.size > 0 && imp.fits
        ? t("After the add the tunnel restarts, connections open through it will drop")
        : "";
    return [unsentText(imp.check, t), estimate, restart];
  });

  onMount(() => {
    void imp.open();
    void tick().then(() => (saved ? mainButton() : field)?.focus());
  });
  onDestroy(() => {
    shown = false;
    imp.close();
  });

  const otherId = $derived(imp.other?.id);
  const checkState = $derived(imp.check?.state);
  $effect(() => {
    void [otherId, imp.found, checkState];
    if (document.activeElement === document.body) mainButton()?.focus({ preventScroll: true });
  });

  const everyOpen = $derived(imp.everyOpen);
  $effect(() => {
    if (everyOpen && buttons?.contains(document.activeElement)) siteField?.focus();
  });

  const owned = $derived(ownRows());
  $effect(() => {
    void owned;
    untrack(() => void imp.refresh());
  });

  const { hold, forgetKey, meant } = pressGuard(() => imp.running);
  keepFocus(
    () => rows,
    () => list,
  );

  const isLive = (c: StrategyFound) => c.state === "ok" || c.state === "file";
  const titleOf = (c: StrategyFound) => t("Strategy #{n}").replace("{n}", String(c.n));

  function hintOf(c: StrategyFound): string {
    if (isLive(c)) return "";
    const same = c.state === "known" ? c.same : c.code === "same" ? c.arg : undefined;
    if (same === undefined) return reasonText(c.code, c.arg, c.error, t);
    const first = imp.found.find((f) => String(f.n) === same);
    if (!first) return reasonText("same", same, c.error, t);
    const name = (isLive(first) && imp.nameOf(first)) || titleOf(first);
    return t("The same one is in this list: {name}").replace("{name}", () => name);
  }

  function markOf(c: StrategyFound): string {
    const { failure } = imp;
    if (failure?.n === c.n && failure.file) return fileFailure(failure.error);
    if (!isLive(c)) return "";
    return imp.markOf(c, problems);
  }

  const mainButton = () => buttons?.querySelector<HTMLElement>("[data-check-button]");

  function fileLine(c: StrategyFound): string {
    if (c.state === "file") return reasonText("file", c.arg, "", t);
    if (c.file?.name !== fileToUpload(c)) return noteText(missingFileNote(c.notes)!, t);
    return t("The file {name}: uploaded by you on {date}")
      .replace("{name}", () => c.file!.name)
      .replace("{date}", () => shortDate(c.file!.at, locale.current));
  }

  function takeSite(): boolean {
    if (!site.trim()) return true;
    const problem = imp.addSite(site);
    siteProblem = !problem
      ? ""
      : problem === "many"
        ? t("At most 5 sites can be checked at once")
        : t("This is not a site name. Type it like youtube.com");
    if (!problem) site = "";
    return !problem;
  }

  async function dropSite(host: string, button: EventTarget | null) {
    const chips = (button as HTMLElement).closest(".sites");
    const at = imp.sites.indexOf(host);
    imp.removeSite(host);
    siteProblem = "";
    await tick();
    const left = chips?.querySelectorAll<HTMLElement>(".drop") ?? [];
    (left[Math.min(at, left.length - 1)] ?? siteField)?.focus({ preventScroll: true });
  }

  function press(event: MouseEvent) {
    if (!meant(event)) return;
    if (imp.running) void imp.stop();
    else if (takeSite()) void imp.start();
    else siteField?.focus();
  }

  function pickFile(n: number) {
    uploadFor = n;
    picker?.click();
  }

  function picked() {
    const file = picker?.files?.[0];
    if (picker) picker.value = "";
    if (file) void imp.upload(uploadFor, file);
  }

  async function add(event: MouseEvent) {
    if (!meant(event)) return;
    await addPicked(imp, {
      shown: () => shown,
      list: () => list,
      onadded,
      onrefused,
    });
  }
</script>

<svelte:window onkeyupcapture={forgetKey} />

<svelte:document
  onvisibilitychange={() => {
    if (document.visibilityState === "visible") void imp.poll();
  }}
/>

{#snippet verdict(view: CellView, host: string)}
  <td class="c {view.tone}">
    {#if stacked}<span class="host">{host}</span>{/if}
    {#if view.tone === "wait" || (view.tone === "run" && !/\d/.test(view.text))}
      <span class="ring" class:spin={view.tone === "run"}></span><span class="unseen"
        >{view.text}</span
      >
    {:else}
      <span>{view.text}</span>
    {/if}
  </td>
{/snippet}

<GenericDialog
  open={true}
  title={saved
    ? t("Check of the strategy {name}").replace("{name}", () => saved.name)
    : t("Add strategies")}
  maxWidth={820}
  contentClass="strategies-dialog"
  on:close={onclose}
>
  <div slot="body" class="fields" data-add-strategies>
    {#if !saved}
      <div>
        <label class="cap" for="{uid}-text"
          >{t("Paste all you found: one strategy or a whole nfqws2 config")}</label
        >
        <textarea
          id="{uid}-text"
          rows="5"
          spellcheck="false"
          autocomplete="off"
          autocapitalize="off"
          aria-describedby={imp.parseError ? `${uid}-refused` : undefined}
          bind:this={field}
          oninput={(event) => imp.setText(event.currentTarget.value)}
        ></textarea>
        {#if imp.parseError}
          <div class="bad line" id="{uid}-refused" role="alert">
            {strategyFailure(imp.parseError)}
            {#if !(imp.parseError instanceof HttpError)}
              <Button small type="button" class="small-btn" onclick={() => void imp.parse()}
                >{t("Try again")}</Button
              >
            {/if}
          </div>
        {/if}
      </div>
    {/if}

    <div role="group" aria-labelledby="{uid}-sites">
      <span class="cap" id="{uid}-sites">{t("Which sites to check on")}</span>
      <div class="sites">
        {#each imp.sites as host (host)}
          <span class="chip" data-check-site={host}>
            {host}
            <button
              type="button"
              class="drop"
              aria-label={t("Do not check on {site}").replace("{site}", () => host)}
              onclick={(event) => void dropSite(host, event.currentTarget)}>×</button
            >
          </span>
        {/each}
        <input
          class="add-site"
          class:wanted={everyOpen}
          type="text"
          inputmode="url"
          enterkeyhint="done"
          autocomplete="off"
          autocapitalize="off"
          spellcheck="false"
          placeholder={t("one more site")}
          aria-label={t("One more site")}
          aria-invalid={siteProblem ? true : undefined}
          aria-describedby={siteProblem ? `${uid}-site` : undefined}
          bind:this={siteField}
          bind:value={site}
          oninput={() => (siteProblem = "")}
          onkeydown={(event) => {
            if (event.key !== "Enter" || event.isComposing) return;
            event.preventDefault();
            takeSite();
          }}
        />
      </div>
      {#if siteProblem}
        <div class="bad line" id="{uid}-site" role="alert">{siteProblem}</div>
      {/if}
    </div>

    <OtherCheck check={imp.other} busy={imp.busy} onstop={() => void imp.stop()} />
    <div class="unseen" role="status" data-said>{said}</div>

    {#if imp.found.length > 0}
      <div bind:clientWidth={width} bind:this={list}>
        {#if summary || (!saved && usable >= TICK_ALL_FROM)}
          <div class="sum">
            <span data-check-summary>
              {#if imp.running}<span class="ring spin" aria-hidden="true"></span>{/if}
              {summary}
            </span>
            {#if !saved && usable >= TICK_ALL_FROM}
              <Button small type="button" class="small-btn" onclick={() => imp.toggleAll()}
                >{ticked.size > 0 ? t("Untick all") : t("Tick all")}</Button
              >
            {/if}
          </div>
        {/if}
        <table
          class:stacked
          class:plain={!!saved}
          class:bare={hosts.length === 0}
          class:old={imp.parsing}
        >
          <thead>
            <tr>
              {#if !saved}<th class="k" scope="col"><span class="unseen">{t("Take it")}</span></th
                >{/if}
              <th scope="col"><span class="unseen">{t("Strategy")}</span></th>
              {#each hosts as { host } (host)}
                <th class="c" scope="col" style:width="{column}px">{host}</th>
              {/each}
            </tr>
          </thead>
          <tbody>
            {#each bases as proto (proto)}
              <tr data-check-baseline={proto}>
                {#if !saved}<td class="k"></td>{/if}
                <td class="muted">
                  {t("Without a strategy")}
                  {#if proto === "quic"}<QuicBadge />{/if}
                </td>
                {#each hosts as host (host.host)}
                  {@render verdict(siteView(host, proto, imp.running, t), host.host)}
                {/each}
              </tr>
            {/each}
            {#each rows as c (c.n)}
              {@const live = isLive(c)}
              {@const mark = markOf(c)}
              {@const hint = hintOf(c)}
              {@const wanted = saved ? "" : fileToUpload(c)}
              {@const replaces = c.state !== "file" && c.file?.name === wanted}
              {@const own = results.get(c.n)}
              {@const title = titleOf(c)}
              <tr class:off={!live && !saved} data-candidate={c.n} data-state={c.state}>
                {#if !saved}
                  <td class="k">
                    <label class="tick">
                      <Checkbox
                        checked={ticked.has(c.n)}
                        disabled={c.state !== "ok"}
                        ariaLabel={live ? imp.nameOf(c) : title}
                        on:change={() => imp.toggle(c.n)}
                      />
                    </label>
                  </td>
                {/if}
                <td class="who">
                  <StrategyCandidate
                    picks={imp}
                    {c}
                    named={live}
                    title={saved ? "" : title}
                    {mark}
                    invalid={problems.has(c.n) || imp.failure?.n === c.n}
                  />
                  {#if hint}
                    <div class="line" class:bad={c.state === "refused" && c.code !== "same"}>
                      {hint}
                    </div>
                  {/if}
                  {#if wanted}
                    <div class="line file" class:warn={c.state === "file"}>
                      <span>{fileLine(c)}</span>
                      <Button
                        small
                        type="button"
                        class="small-btn"
                        inactive={imp.uploading || imp.adding}
                        aria-label={(replaces
                          ? t("Replace the file {name}")
                          : t("Upload the file {name}")
                        ).replace("{name}", () => wanted)}
                        onclick={() => pickFile(c.n)}
                        >{replaces ? t("Replace") : t("Upload")}</Button
                      >
                    </div>
                  {/if}
                </td>
                {#each hosts as host, i (host.host)}
                  {#if own}
                    {@render verdict(
                      cellView(own.cells[i], host[own.proto], imp.running, t),
                      host.host,
                    )}
                  {:else if !stacked}
                    <td class="c idle">–</td>
                  {/if}
                {/each}
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
    <input type="file" hidden bind:this={picker} onchange={picked} />
  </div>

  <div slot="actions" class="foot">
    <StrategyFootNotes
      id="{uid}-notes"
      picks={imp}
      problem={imp.problem}
      running={imp.running}
      silent={imp.silent}
      {notes}
    />
    <div class="buttons" bind:this={buttons}>
      {#if !saved}
        <Button
          type="button"
          class={imp.ended && !everyOpen ? "primary" : ""}
          inactive={!imp.canAdd}
          aria-disabled={!imp.canAdd}
          aria-describedby="{uid}-notes"
          onclick={(event) => void add(event)}
          {...hold}
          data-add-button
          >{imp.running || (imp.ended && ticked.size === 0)
            ? t("Add")
            : imp.ended
              ? t("Add {n}").replace("{n}", String(ticked.size))
              : t("Add without a check")}</Button
        >
      {/if}
      <Button
        type="button"
        class={!imp.check || (saved && imp.ended && !everyOpen) ? "primary" : ""}
        inactive={imp.running ? imp.busy : !canStart}
        aria-disabled={imp.running ? imp.busy : !canStart}
        aria-describedby="{uid}-notes"
        onclick={press}
        {...hold}
        data-check-button
        >{imp.running ? t("Stop") : imp.ended ? t("Check again") : t("Check")}</Button
      >
    </div>
  </div>
</GenericDialog>

<style>
  .fields textarea {
    display: block;
    height: 6.5rem;
    min-height: 4rem;
    padding: 9px 11px;
    background: var(--bg-light-extra);
    font-family: var(--font-mono);
    font-size: 0.8rem;
    line-height: 1.5;
    resize: vertical;
  }
  .sites {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .chip {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    max-width: 100%;
    box-sizing: border-box;
    padding: 3px 4px 3px 11px;
    border-radius: 99px;
    background: var(--bg-light-extra);
    font-size: 0.9rem;
    overflow-wrap: anywhere;
  }
  .drop {
    flex: none;
    width: 26px;
    height: 26px;
    padding: 0;
    border: 0;
    border-radius: 50%;
    background: none;
    color: var(--text-2);
    font: inherit;
    font-size: 1.1rem;
    line-height: 1;
    cursor: pointer;
  }
  .drop:hover {
    color: var(--text);
  }
  .drop:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }
  .add-site.wanted {
    outline: none;
    border-color: var(--accent);
    border-style: solid;
  }
  table.old {
    opacity: 0.6;
  }
  .bare th {
    padding-block: 0;
  }
  .stacked thead {
    display: none;
  }
  .stacked,
  .stacked tbody {
    display: block;
  }
  .stacked tr {
    display: grid;
    grid-template-columns: 30px minmax(0, 1fr);
    padding: 8px 0;
    border-top: 1px solid var(--border-light);
  }
  .stacked td {
    grid-column: 2;
    padding: 2px 0;
    border: 0;
  }
  .stacked.plain tr {
    grid-template-columns: minmax(0, 1fr);
  }
  .stacked.plain td {
    grid-column: 1;
  }
  .stacked .k {
    grid-column: 1;
    width: auto;
  }
  .stacked .c {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 12px;
    text-align: right;
  }
  .stacked .ring {
    margin-right: 3px;
  }
  .stacked .host {
    color: var(--text-2);
    text-align: left;
  }
  .file {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 12px;
  }
  @media (max-width: 700px) {
    .fields textarea {
      font-size: 1rem;
    }
  }
</style>
