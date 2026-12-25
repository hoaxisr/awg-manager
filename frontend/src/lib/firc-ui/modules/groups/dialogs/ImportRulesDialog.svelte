<script lang="ts">
  import LoaderCircle from "@lucide/svelte/icons/loader-circle";
  import { createEventDispatcher, tick } from "svelte";
  import { slide } from "svelte/transition";

  import Button from "../../../components/ui/Button.svelte";
  import GenericDialog from "../../../components/ui/GenericDialog.svelte";
  import Select from "../../../components/ui/Select.svelte";
  import Tooltip from "../../../components/ui/Tooltip.svelte";
  import { t } from "../../../data/locale.svelte";

  import type { AnswerMode } from "../../../data/iface-choices";
  import { RULE_TYPES, ruleTakesPorts, type Rule } from "../../../types";
  import { defaultRule } from "../../../utils/defaults";
  import { parseImportLine, reasonLabel, type ParsedLine } from "../../../utils/import-lines";
  import { MOD } from "../../../utils/keys";

  let {
    open = $bindable(false),
    group_index = null,
    mode = "none",
  }: { open?: boolean; group_index?: number | null; mode?: AnswerMode } = $props();
  const hosts = $derived(mode === "hosts");

  const dispatch = createEventDispatcher();

  let import_rules_text = $state("");
  let triedSubmit = $state(false);
  let isParsing = $state(false);
  let isEditing = $state(true);
  let textAreaRef = $state<HTMLTextAreaElement | null>(null);
  let editorHeight = $state(200);
  let editorMinHeight = $state(200);
  let editorMaxHeight = $state(500);

  const MIN_EDITOR_HEIGHT = 200;
  const ABSOLUTE_MIN_EDITOR_HEIGHT = 120;
  const DESKTOP_MAX_EDITOR_HEIGHT = 500;
  const ROWS_LIMIT = 500;

  function getEditorHeightBounds() {
    if (typeof window === "undefined") {
      return { minHeight: MIN_EDITOR_HEIGHT, maxHeight: DESKTOP_MAX_EDITOR_HEIGHT };
    }
    const rootFontSize = parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
    const isMobile = window.matchMedia("(max-width: 600px)").matches;
    const viewportHeight = window.visualViewport?.height || window.innerHeight;
    const reservedHeight = (isMobile ? 10 : 14) * rootFontSize;
    const viewportLimitedMax = viewportHeight - reservedHeight;
    const maxHeight = Math.min(
      DESKTOP_MAX_EDITOR_HEIGHT,
      Math.max(ABSOLUTE_MIN_EDITOR_HEIGHT, viewportLimitedMax),
    );
    const minHeight = Math.min(MIN_EDITOR_HEIGHT, maxHeight);
    return { minHeight, maxHeight };
  }

  function getTextMetrics() {
    if (!textAreaRef || typeof window === "undefined") {
      return { lineHeight: 22, paddingY: 24 };
    }
    const styles = getComputedStyle(textAreaRef);
    const fontSize = parseFloat(styles.fontSize) || 16;
    let lineHeight = parseFloat(styles.lineHeight);
    if (Number.isNaN(lineHeight)) {
      lineHeight = fontSize * 1.5;
    }
    const paddingY = (parseFloat(styles.paddingTop) || 0) + (parseFloat(styles.paddingBottom) || 0);
    return { lineHeight, paddingY };
  }

  function scheduleEditorResize() {
    if (!textAreaRef) return;
    requestAnimationFrame(() => {
      if (!textAreaRef) return;
      const { minHeight, maxHeight } = getEditorHeightBounds();
      editorMinHeight = minHeight;
      editorMaxHeight = maxHeight;
      const tokens = import_rules_text.split(/[\n,]+/).filter((t) => t.trim().length > 0);
      const lineCount = Math.max(1, tokens.length);
      const { lineHeight, paddingY } = getTextMetrics();
      const baseLines = Math.max(1, Math.floor((minHeight - paddingY) / lineHeight));
      const extraLines = Math.max(0, lineCount - baseLines);
      const targetHeight = minHeight + extraLines * lineHeight;
      editorHeight = Math.max(minHeight, Math.min(targetHeight, maxHeight));
    });
  }

  let previewLines = $state<ParsedLine[]>([]);
  // svelte-ignore non_reactive_update
  let allParsedLines: ParsedLine[] = [];
  let stats = $state<Record<string, number>>({});

  const RULE_TYPE_SELECT = $derived([
    { value: "auto", label: t("Auto") },
    ...(hosts ? RULE_TYPES.filter((o) => !ruleTakesPorts(o.value)) : RULE_TYPES),
  ]);
  type RuleTypeValue = (typeof RULE_TYPE_SELECT)[number]["value"];
  let selectedRuleType = $state<RuleTypeValue>("auto");

  let isEmpty = $derived(!import_rules_text.trim());

  $effect(() => {
    const type = selectedRuleType;
    if (!isEditing && import_rules_text.trim()) {
      parseRules(true);
    }
  });

  $effect(() => {
    import_rules_text;
    scheduleEditorResize();
  });

  const TYPE_COLORS: Record<string, string> = {
    namespace: "#3182ce",
    wildcard: "#d69e2e",
    regex: "#d53f8c",
    domain: "#805ad5",
    subnet: "#38a169",
    subnet6: "#088484",
    INVALID: "#e53e3e",
  };

  const TYPE_LABELS: Record<string, string> = {
    namespace: "namespace",
    wildcard: "wildcard",
    regex: "regex",
    domain: "domain",
    subnet: "IPv4",
    subnet6: "IPv6",
    INVALID: "INVALID",
  };

  function handleKeydown(e: KeyboardEvent) {
    if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
      e.preventDefault();
      submit();
    }
  }

  function getParsedData(text: string, ruleType: RuleTypeValue): ParsedLine[] {
    return text.split(/[\n,]+/).flatMap((line) => parseImportLine(line, ruleType, mode));
  }

  async function selectFirstInvalid() {
    for (const match of import_rules_text.matchAll(/[^\n,]+/g)) {
      const line = parseImportLine(match[0], selectedRuleType, mode).find(
        (l) => !l.isValid && l.rule && !l.rule.startsWith("#"),
      );
      if (!line) continue;
      const start = match.index + match[0].indexOf(line.rule);
      await switchToEdit();
      textAreaRef?.setSelectionRange(start, start + line.rule.length);
      return;
    }
  }

  async function parseRules(force = false) {
    if (!force && (!import_rules_text.trim() || isParsing)) return;

    isParsing = true;
    isEditing = false;

    await new Promise((r) => setTimeout(r, 400));
    const lines = getParsedData(import_rules_text, selectedRuleType);
    allParsedLines = lines;
    previewLines = lines.slice(0, ROWS_LIMIT);

    const c: Record<string, number> = {};
    lines.forEach((l) => {
      if (l.type !== null) {
        const type = l.type || "INVALID";
        c[type] = (c[type] || 0) + 1;
      }
    });
    stats = c;

    isParsing = false;
  }

  function submit() {
    triedSubmit = true;
    if (group_index === null) return;

    const currentParsed = isEditing
      ? getParsedData(import_rules_text, selectedRuleType)
      : allParsedLines;

    const rules: Rule[] = [];
    const seen = new Set<string>();

    currentParsed.forEach((l) => {
      if (l.isValid && l.type && l.type !== "INVALID") {
        const key = `${l.type}|${l.rule}|${l.answer ?? ""}`;
        if (!seen.has(key)) {
          seen.add(key);
          rules.push({
            ...defaultRule(),
            rule: l.rule,
            type: l.type as any,
            ...(l.answer ? { answer: l.answer } : {}),
          });
        }
      }
    });

    if (rules.length === 0) return;
    finishImport(rules);
  }

  function finishImport(rules: Rule[]) {
    dispatch("import", { group_index, rules });
    close();
  }

  function close() {
    import_rules_text = "";
    previewLines = [];
    allParsedLines = [];
    stats = {};
    triedSubmit = false;
    isEditing = true;
    selectedRuleType = "auto";
    dispatch("close");
  }

  function onPaste() {
    setTimeout(() => parseRules(), 50);
  }

  function onBlur() {
    if (import_rules_text.trim()) {
      parseRules();
    }
  }

  async function switchToEdit() {
    isEditing = true;
    await tick();
    textAreaRef?.focus();
  }
</script>

<svelte:window onkeydown={handleKeydown} onresize={scheduleEditorResize} />

<GenericDialog
  {open}
  title={t("Import Rule List")}
  maxWidth={550}
  contentClass="import-rules-dialog"
  on:close={close}
  on:submit={submit}
>
  <div slot="body" class="dialog-body">
    <div
      class="editor-container"
      class:parsing={isParsing}
      style={`--editor-height: ${editorHeight}px; --editor-min-height: ${editorMinHeight}px; --editor-max-height: ${editorMaxHeight}px`}
    >
      {#if isEditing || isParsing}
        <textarea
          bind:this={textAreaRef}
          bind:value={import_rules_text}
          placeholder={hosts
            ? t("Lines like 192.168.1.10 nas.lan, one per line")
            : t("Insert a list of IPs or domains, one per line")}
          class:invalid={triedSubmit && isEmpty}
          disabled={isParsing}
          onpaste={onPaste}
          onblur={onBlur}
        ></textarea>
        {#if isParsing}
          <div class="parsing-overlay">
            <span class="spin"><LoaderCircle size={30} /></span>
          </div>
        {/if}
      {:else}
        <div
          class="results-view"
          onclick={switchToEdit}
          onkeydown={(e) => e.key === "Enter" && switchToEdit()}
          role="button"
          tabindex="0"
        >
          {#if previewLines.length === 0}
            <div class="empty-state">{t("No rules found")}</div>
          {/if}
          {#each previewLines as line}
            <div class="line-row" class:invalid={!line.isValid && line.text.trim().length > 0}>
              <span class="line-text">{line.text}</span>
              {#if line.isValid && line.rule !== line.text.trim()}
                <span class="line-rewritten">&rarr; {line.rule}</span>
              {/if}
              {#if line.answer}
                <span class="line-rewritten line-answer">&rarr; {line.answer}</span>
              {/if}
              {#if line.reason}
                <span class="line-reason">{reasonLabel(line.reason, t)}</span>
              {/if}
              {#if line.type !== null}
                <span
                  class="badge"
                  style="--badge-color: {TYPE_COLORS[line.type || 'INVALID'] || 'var(--text-2)'}"
                >
                  {TYPE_LABELS[line.type || "INVALID"] || line.type}
                </span>
              {/if}
            </div>
          {/each}
          {#if allParsedLines.length > ROWS_LIMIT}
            <div class="line-row ellipsis-row">
              <span class="line-text">...</span>
            </div>
          {/if}
        </div>
      {/if}
    </div>

    {#if !isEditing && !isParsing && Object.keys(stats).length > 0}
      <div class="counts" transition:slide={{ duration: 160 }}>
        {#each Object.entries(stats) as [type, count]}
          {#if type === "INVALID"}
            <button
              type="button"
              class="badge count-badge jump"
              style="--badge-color: {TYPE_COLORS[type]}"
              onclick={selectFirstInvalid}
            >
              {TYPE_LABELS[type]} <span class="count-val">{count}</span>
            </button>
          {:else}
            <span
              class="badge count-badge"
              style="--badge-color: {TYPE_COLORS[type] || 'var(--text-2)'}"
            >
              {TYPE_LABELS[type] || type} <span class="count-val">{count}</span>
            </span>
          {/if}
        {/each}
      </div>
    {/if}
  </div>

  <div slot="actions" class="rule-type-select">
    <Select options={RULE_TYPE_SELECT} bind:selected={selectedRuleType} />
    <Tooltip value={t("Import")} keys={[MOD, "Enter"]}>
      <Button type="submit" onclick={submit} class="primary">{t("Import")}</Button>
    </Tooltip>
  </div>
</GenericDialog>

<style>
  .dialog-body {
    width: 100%;
    display: flex;
    flex-direction: column;
    gap: 0.5rem;
  }

  .editor-container {
    position: relative;
    width: 100%;
    min-height: var(--editor-min-height, 200px);
    height: var(--editor-height, 200px);
    max-height: var(--editor-max-height, 500px);
    display: flex;
    flex-direction: column;
    transition: height 0.2s ease-in-out;
  }

  .results-view {
    width: 100%;
    height: 100%;
    box-sizing: border-box;
    font: inherit;
    font-size: 0.95rem;
    line-height: 1.5;
    border-radius: 0.5rem;
    border: 1.5px solid var(--bg-light-extra);
    background: var(--bg-light);
    color: var(--text);
  }

  textarea {
    height: 100%;
    font-size: 0.95rem;
    line-height: 1.5;
    resize: none;
    white-space: pre;
  }

  .results-view {
    overflow-y: auto;
    padding: 0.75rem 0;
    cursor: text;
    display: flex;
    flex-direction: column;
  }

  .line-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 0 1rem;
    min-height: 1.5em;
    line-height: 1.5;
    gap: 0.75rem;
  }

  .line-row:hover {
    background: var(--bg-light-extra);
  }

  .line-rewritten {
    color: var(--text-2);
    font-family: monospace;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .line-text {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    flex: 1;
  }

  .line-row:has(.line-answer) .line-text {
    flex: 0 1 auto;
    min-width: 0;
    max-width: 65%;
  }

  .line-answer {
    flex: 1 1 0;
    min-width: min(7rem, 30%);
  }

  .line-row:has(.line-reason) .line-text {
    flex: 0 1 auto;
    min-width: 0;
    max-width: 45%;
  }

  .line-reason {
    flex: 1 1 0;
    min-width: 5rem;
    text-align: right;
    font-size: 0.8rem;
    line-height: 1.2;
    color: var(--red);
    white-space: normal;
  }

  .line-row.invalid .line-text {
    color: var(--text-2);
    text-decoration: line-through;
    opacity: 0.7;
  }

  .ellipsis-row {
    text-align: center;
    color: var(--text-2);
    opacity: 0.5;
    font-size: 1.5rem;
    line-height: 1;
    user-select: none;
  }

  .parsing-overlay {
    position: absolute;
    inset: 0;
    background: rgba(0, 0, 0, 0.8);
    backdrop-filter: blur(3px);
    display: flex;
    align-items: center;
    justify-content: center;
    border-radius: 0.5rem;
    color: var(--text);
    font-weight: 600;
    animation: pulse 1.5s infinite;
  }

  .spin {
    color: var(--accent);
    display: inline-flex;
    transform-origin: 50% 50%;
    animation: spin 1s linear infinite;
  }

  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }

  @keyframes placeholder-fade {
    to {
      opacity: 1;
    }
  }

  @keyframes pulse {
    0%,
    100% {
      opacity: 0.6;
    }
    50% {
      opacity: 1;
    }
  }

  .badge {
    font-size: 0.7rem;
    padding: 0.1rem 0.3rem;
    border-radius: 0.3rem;
    background: var(--badge-color);
    color: #fff;
    font-weight: 600;
    flex-shrink: 0;
    text-transform: uppercase;
  }

  .counts {
    display: flex;
    flex-wrap: wrap;
    gap: 0.4rem;
    padding: 0 0.5rem;
  }

  .count-badge {
    display: inline-flex;
    align-items: center;
    gap: 0.35rem;
  }

  .jump {
    border: 0;
    font-family: inherit;
    cursor: pointer;
  }

  .count-val {
    background: rgba(0, 0, 0, 0.25);
    padding: 0.05rem 0.3rem;
    border-radius: 0.2rem;
    font-weight: 700;
    line-height: 1.1;
  }

  .rule-type-select {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 0.5rem;
    width: 100%;
  }

  .rule-type-select :global(.select-root),
  .rule-type-select :global(button) {
    height: 2.5rem;
    font-size: 0.95rem;
    border: 1px solid var(--bg-light-extra);
    border-radius: 0.5rem;
    background-color: var(--bg-light);
    width: auto !important;
  }

  .rule-type-select :global(.select-root) {
    flex: 1 1 auto;
    min-width: 0;
  }

  .rule-type-select :global(button) {
    flex: 0 0 auto;
  }

  @media (max-width: 600px) {
    :global(.import-rules-dialog[data-dialog-content]) {
      margin: 0;
      left: 50%;
      top: 50%;
      transform: translate(-50%, -50%);
    }

    .editor-container {
      --editor-max-height: calc(100vh - 10rem);
    }

    textarea,
    .line-row {
      padding-left: 0.75rem;
      padding-right: 0.75rem;
    }

    .rule-type-select {
      display: flex;
      align-items: center;
      justify-content: space-between;
    }
  }
</style>
