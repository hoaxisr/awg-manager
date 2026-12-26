<script lang="ts">
  import { onDestroy, onMount, tick, untrack } from "svelte";

  import Button from "../../../components/ui/Button.svelte";
  import Checkbox from "../../../components/ui/Checkbox.svelte";
  import GenericDialog from "../../../components/ui/GenericDialog.svelte";
  import { locale, t } from "../../../data/locale.svelte";
  import { addPicked, keepFocus, pressGuard } from "../dialog-guards.svelte";
  import { ownRows, strategies } from "../strategies.svelte";
  import { hostOf } from "../strategy-check.svelte";
  import { search, type Find } from "../strategy-search.svelte";
  import OtherCheck from "./OtherCheck.svelte";
  import StrategyCandidate from "./StrategyCandidate.svelte";
  import StrategyFootNotes from "./StrategyFootNotes.svelte";

  import "./strategies-dialog.css";

  import { ChevronRight } from "../../../components/ui/icons";
  import type { StrategySet } from "../../../types";
  import { reasonText } from "../strategies";
  import { alikeText, cellView, leftText, searchLine, searchResult } from "../strategy-check-text";

  type Props = {
    onclose: () => void;
    onadded: (names: string[], open: boolean) => void;
    onrefused: (error: unknown) => void;
  };

  let { onclose, onadded, onrefused }: Props = $props();

  const uid = $props.id();
  let siteField = $state<HTMLInputElement>();
  let list = $state<HTMLElement>();
  let buttons = $state<HTMLElement>();
  let badSite = $state(false);
  let shown = true;

  const sets = $derived<{ value: StrategySet; label: string; about: string }[]>([
    {
      value: "quick",
      label: t("Quick"),
      about: t("the well-known strategies, about 1 to 12 min"),
    },
    {
      value: "full",
      label: t("Full"),
      about: t("thousands of variants, about 11 min to 2 hours"),
    },
  ]);

  const families = $derived(search.families);
  const count = $derived(search.found.length);
  const ticked = $derived(new Set(search.chosen.map((c) => c.n)));
  const problems = $derived(search.nameProblems());
  const locked = $derived(search.running || search.busy);
  const emptyQuick = $derived(
    search.ended &&
      count === 0 &&
      search.finds.set === "quick" &&
      search.check?.end === "none" &&
      search.check.sites[0].tcp?.state === "closed",
  );

  const summary = $derived.by(() => {
    const { check } = search;
    if (check && search.running) return searchLine(check, count, t);
    if (check && search.ended) return searchResult(check, count, t);
    if (count === 0) return "";
    return t("The last search for {site}: {n} found")
      .replace("{site}", () => search.finds.site)
      .replace("{n}", String(count));
  });

  const said = $derived.by(() => {
    const { check } = search;
    if (search.silent) return t("The router does not answer, still asking");
    if (!check || !search.running || check.total === 0) return summary;
    const tenths = Math.floor(10 * search.progress.part);
    const checked = t("Checked: {n}%").replace("{n}", String(tenths * 10));
    return count > 0 ? `${checked}, ${t("{n} found").replace("{n}", String(count))}` : checked;
  });

  const notes = $derived.by(() => {
    if (search.running) {
      const left = search.silent ? "" : leftText(search.check?.leftS ?? 0, t);
      return [
        left,
        t("The running tunnel is not touched"),
        t("This window can be closed, the search goes on"),
        count > 0 ? t("To add what was found, stop the search") : "",
      ];
    }
    if (count === 0) return [t("The running tunnel is not touched")];
    return strategies.running && ticked.size > 0 && search.fits
      ? [t("After the add the tunnel restarts, connections open through it will drop")]
      : [];
  });

  const owned = $derived(ownRows());
  let read = untrack(() => owned);
  $effect(() => {
    if (owned === read) return;
    read = owned;
    void search.refresh();
  });

  const { hold, forgetKey, meant } = pressGuard(() => search.running);
  keepFocus(
    () => families,
    () => list,
  );

  const mainButton = () => buttons?.querySelector<HTMLElement>("[data-find-button]");

  onMount(() => {
    void tick().then(() => (search.running ? mainButton() : siteField)?.focus());
  });
  onDestroy(() => (shown = false));

  const looks = $derived([search.running, search.other?.id]);
  $effect(() => {
    void looks;
    if (document.activeElement === document.body) mainButton()?.focus({ preventScroll: true });
  });

  function begin() {
    if (!search.canStart) return;
    badSite = hostOf(search.site) === "";
    if (badSite) return siteField?.focus();
    mainButton()?.focus({ preventScroll: true });
    void search.start();
  }

  function press(event: MouseEvent) {
    if (!meant(event)) return;
    if (search.running) void search.stop();
    else begin();
  }

  function inFull(event: MouseEvent) {
    if (!meant(event)) return;
    search.site = search.finds.site;
    search.set = "full";
    begin();
  }

  async function add(event: MouseEvent) {
    if (!meant(event)) return;
    await addPicked(search, { shown: () => shown, list: () => list, onadded, onrefused });
  }

  const titleOf = (c: Find) => t("Strategy #{n}").replace("{n}", String(c.n));
  const scoreOf = (c: Find) =>
    cellView(
      { state: "end", opened: c.opened, tried: c.tried },
      { state: "closed", opened: 0, tried: 0 },
      false,
      t,
    );
</script>

<svelte:window onkeyupcapture={forgetKey} />

<GenericDialog
  open={true}
  title={t("Find strategies")}
  maxWidth={720}
  contentClass="strategies-dialog"
  on:close={onclose}
>
  <div slot="body" class="fields" data-find-strategies>
    <fieldset disabled={locked}>
      <div>
        <label class="cap" for="{uid}-site">{t("Which site to open")}</label>
        <input
          id="{uid}-site"
          class="add-site site"
          type="text"
          inputmode="url"
          enterkeyhint="go"
          autocomplete="off"
          autocapitalize="off"
          spellcheck="false"
          placeholder="youtube.com"
          aria-invalid={badSite || undefined}
          aria-describedby={badSite ? `${uid}-bad` : undefined}
          bind:this={siteField}
          value={search.site}
          oninput={(event) => {
            search.site = event.currentTarget.value;
            badSite = false;
          }}
          onkeydown={(event) => {
            if (event.key !== "Enter" || event.isComposing) return;
            event.preventDefault();
            if (!event.repeat) begin();
          }}
        />
        {#if badSite}
          <div class="bad line" id="{uid}-bad" role="alert">
            {t("This is not a site name. Type it like youtube.com")}
          </div>
        {/if}
      </div>
      <div role="radiogroup" aria-labelledby="{uid}-set">
        <span class="cap" id="{uid}-set">{t("How to search")}</span>
        {#each sets as { value, label, about } (value)}
          <label class="set">
            <input
              type="radio"
              name="{uid}-set"
              {value}
              checked={search.set === value}
              onchange={() => (search.set = value)}
            />
            <span>{label}<span class="muted set-about">{about}</span></span>
          </label>
        {/each}
      </div>
    </fieldset>

    <OtherCheck check={search.other} busy={search.busy} onstop={() => void search.stop()} />
    <div class="unseen" role="status" data-said>{said}</div>

    {#if summary}
      <div bind:this={list}>
        <div class="sum">
          <span data-search-summary>
            {#if search.running}<span class="ring spin" aria-hidden="true"></span>{/if}
            {summary}
          </span>
        </div>
        {#if search.running}
          <progress aria-hidden="true" max="1" value={search.progress.part}></progress>
        {/if}
        {#if emptyQuick}
          <div class="offer" data-in-full>
            <span class="muted">{t("A full search tries more, about 11 min to 2 hours")}</span>
            <Button
              small
              type="button"
              class="small-btn"
              inactive={!search.idle || !!search.other}
              aria-disabled={!search.idle || !!search.other}
              onclick={inFull}
              {...hold}>{t("Run a full search")}</Button
            >
          </div>
        {/if}
        {#if count > 0}
          <table>
            <thead>
              <tr>
                <th class="k" scope="col"><span class="unseen">{t("Take it")}</span></th>
                <th scope="col"><span class="unseen">{t("Strategy")}</span></th>
                <th class="c score" scope="col">{t("Opened")}</th>
              </tr>
            </thead>
            <tbody>
              {#each families as { family, rows, hidden, open } (family)}
                {#each rows as c, i (c.n)}
                  {@const fresh = c.state === "ok"}
                  {@const score = scoreOf(c)}
                  <tr
                    class:off={!fresh}
                    class:alike={i > 0}
                    data-candidate={c.n}
                    data-state={c.state}
                    data-family={family}
                  >
                    <td class="k">
                      <label class="tick">
                        <Checkbox
                          checked={ticked.has(c.n)}
                          disabled={!fresh}
                          ariaLabel={fresh ? search.nameOf(c) : titleOf(c)}
                          on:change={() => search.toggle(c.n)}
                        />
                      </label>
                    </td>
                    <td>
                      <StrategyCandidate
                        picks={search}
                        {c}
                        named={fresh}
                        title={titleOf(c)}
                        mark={fresh ? search.markOf(c, problems) : ""}
                        invalid={problems.has(c.n) || search.failure?.n === c.n}
                      />
                      {#if !fresh}
                        <div class="line">{reasonText("same", c.same, "", t)}</div>
                      {/if}
                      {#if i === 0 && hidden > 0}
                        <button
                          type="button"
                          class="fold"
                          aria-expanded={open}
                          onclick={() => search.unfold(family)}
                        >
                          <span class="chev" class:open><ChevronRight size={13} /></span>
                          {alikeText(hidden, t, locale.current)}
                        </button>
                      {/if}
                    </td>
                    <td class="c">
                      <span class={score.tone}>{score.text}</span>
                      <div class="muted">{c.ms} {t("ms")}</div>
                    </td>
                  </tr>
                {/each}
              {/each}
            </tbody>
          </table>
        {/if}
      </div>
    {/if}
  </div>

  <div slot="actions" class="foot">
    <StrategyFootNotes
      id="{uid}-notes"
      picks={search}
      problem={search.problem}
      running={search.running}
      silent={search.silent}
      {notes}
    />
    <div class="buttons" bind:this={buttons}>
      {#if count > 0 || search.running}
        <Button
          type="button"
          class={ticked.size > 0 && !search.running ? "primary" : ""}
          inactive={!search.canAdd}
          aria-disabled={!search.canAdd}
          aria-describedby="{uid}-notes"
          onclick={(event) => void add(event)}
          {...hold}
          data-add-button
          >{search.running || ticked.size === 0
            ? t("Add")
            : t("Add {n}").replace("{n}", String(ticked.size))}</Button
        >
      {/if}
      <Button
        type="button"
        class={count === 0 && !search.running ? "primary" : ""}
        inactive={search.running ? search.busy : !search.canStart}
        aria-disabled={search.running ? search.busy : !search.canStart}
        aria-describedby="{uid}-notes"
        onclick={press}
        {...hold}
        data-find-button
        >{search.running ? t("Stop") : summary ? t("Find again") : t("Find")}</Button
      >
    </div>
  </div>
</GenericDialog>

<style>
  fieldset {
    display: flex;
    flex-direction: column;
    gap: 1rem;
    min-width: 0;
    margin: 0;
    padding: 0;
    border: 0;
  }
  fieldset:disabled {
    opacity: 0.6;
  }
  .site {
    width: min(100%, 20rem);
  }
  .set {
    display: flex;
    align-items: baseline;
    gap: 8px;
    padding: 4px 0;
    cursor: pointer;
  }
  fieldset:disabled .set {
    cursor: default;
  }
  .set input {
    flex: none;
    margin: 0;
    accent-color: var(--accent);
  }
  .set-about {
    display: block;
  }
  progress {
    display: block;
    width: 100%;
    height: 4px;
    margin-bottom: 8px;
    border: 0;
    border-radius: 2px;
    background: var(--bg-light-extra);
    appearance: none;
    overflow: hidden;
  }
  progress::-webkit-progress-bar {
    background: var(--bg-light-extra);
  }
  progress::-webkit-progress-value {
    background: var(--accent);
  }
  progress::-moz-progress-bar {
    background: var(--accent);
  }
  .offer {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 12px;
  }
  .score {
    width: 76px;
  }
  .alike td {
    border-top-style: dashed;
  }
  .alike td:first-child {
    border-top-color: transparent;
  }
  .fold {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    margin-top: 2px;
    padding: 3px 0;
    border: 0;
    background: none;
    color: var(--text-2);
    font: inherit;
    font-size: 0.85rem;
    cursor: pointer;
  }
  .fold:hover {
    color: var(--text);
  }
  .fold:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }
  .chev {
    display: inline-flex;
    transition: transform 0.15s;
  }
  .chev.open {
    transform: rotate(90deg);
  }
</style>
